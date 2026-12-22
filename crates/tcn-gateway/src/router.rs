//! 路由流水线:每段原文走这里。任何一步拦下就返回「没译」+ 原因。
//!
//! ```text
//! 限长 → 脚本译前 → 策略 → 缓存 → 去重(single-flight) → 背压 → 引擎链 → 脚本译后 → 记录
//! ```
//!
//! 设计约束:
//! - 最坏结果是「这一段没译文」,不是进程崩、不是宿主卡住。
//! - 缓存是同步的 SQLite(rusqlite):命中是微秒级,认这个阻塞;未命中才进引擎。
//! - 去重:相同缓存键的在途请求共享同一个 future。`single_flight=false` 时各打各的。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::Semaphore;

use crate::cache::Cache;
use crate::config::Config;
use crate::manifest::name_is_valid;
use crate::policy::{SkipReason, should_translate};
use crate::scripts::{ResponseMeta, Scripts};

/// 路由层查 / 写缓存用的键。`translate_code` 开 / 关是两条遮罩流水线(围栏按行 vs 整块),译文不能互相
/// 命中,所以开关进键;记录层(http.rs)用同一个函数,界面才能拿记录里的键取到原文 / 译文。
pub fn text_cache_key(translate_code: bool, text: &str) -> String {
    crate::cache::cache_key_for_mode(
        crate::cache::PIPELINE_VERSION,
        translate_code,
        "v1",
        text.trim(),
    )
}

/// 一次引擎尝试的记录。「谁译的、多久、结果」。
#[derive(Debug, Clone, Serialize)]
pub struct Attempt {
    pub engine: String,
    pub ms: u64,
    pub result: String,
}

impl Attempt {
    pub fn ok(engine: &str, ms: u64) -> Self {
        Self {
            engine: engine.into(),
            ms,
            result: "ok".into(),
        }
    }
    pub fn rejected(engine: &str, ms: u64, reason: &str) -> Self {
        Self {
            engine: engine.into(),
            ms,
            result: format!("rejected:{reason}"),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Outcome {
    pub zh: Option<String>,
    pub attempts: Vec<Attempt>,
    /// 胜出的那一档。`zh` 为 None 时是 None。
    pub engine: Option<String>,
    /// 引擎链总耗时。
    pub ms: u64,
}

/// 翻译引擎。生产用 [`crate::engine::Engines`],测试用可遥控的假引擎。
/// 要做成 trait object(`Arc<dyn Engine>`),所以 future 得手动装箱 —— 原生 `async fn` 在 trait 里
/// 返回的 `impl Future` 不是 dyn 兼容的。
pub trait Engine: Send + Sync + 'static {
    /// `translate_code` = `display.translate_code`:围栏代码块按行遮罩(译注释)还是整块遮罩。
    fn translate(
        &self,
        src: &str,
        translate_code: bool,
    ) -> Pin<Box<dyn Future<Output = Outcome> + Send + '_>>;
}

impl Engine for crate::engine::Engines {
    fn translate(
        &self,
        src: &str,
        translate_code: bool,
    ) -> Pin<Box<dyn Future<Output = Outcome> + Send + '_>> {
        // 拷一份原文:future 只借 `&self` 一个生命周期。一段文本的拷贝可以忽略。
        let src = src.to_owned();
        Box::pin(async move {
            // 引擎链自己不预筛 —— 策略在路由层已经过了
            let out = crate::engine::Engines::translate(self, &src, translate_code).await;
            let engine = out
                .zh
                .as_ref()
                .and_then(|_| out.attempts.last())
                .map(|a| a.engine.clone());
            let ms: u64 = out.attempts.iter().map(|a| a.ms).sum();
            Outcome {
                zh: out.zh,
                attempts: out
                    .attempts
                    .into_iter()
                    .map(|a| Attempt {
                        engine: a.engine,
                        ms: a.ms,
                        result: match a.result {
                            crate::engine::AttemptResult::Ok => "ok".into(),
                            crate::engine::AttemptResult::Timeout => "timeout".into(),
                            crate::engine::AttemptResult::Error(e) => format!("error:{e}"),
                            crate::engine::AttemptResult::Rejected(r) => format!("rejected:{r}"),
                        },
                    })
                    .collect(),
                engine,
                ms,
            }
        })
    }
}

/// 缓存 + 在途表。`ephemeral()` 给测试:不落盘。
pub struct Store {
    /// `rusqlite::Connection` 不是 `Sync` 的(内部 `RefCell`),跨线程必须锁起来串行。
    /// 命中是微秒级,锁竞争可以忽略。
    cache: Option<Mutex<Cache>>,
    inflight: Mutex<HashMap<String, tokio::sync::broadcast::Sender<Result<Verdict, ()>>>>,
}

impl Store {
    /// 不落盘的存储。测试用:每次都是未命中,不互相污染。
    pub fn ephemeral() -> Arc<Self> {
        Arc::new(Self {
            cache: None,
            inflight: Mutex::new(HashMap::new()),
        })
    }

    pub fn persistent(cache: Cache) -> Arc<Self> {
        Arc::new(Self {
            cache: Some(Mutex::new(cache)),
            inflight: Mutex::new(HashMap::new()),
        })
    }

    fn cache_get(&self, key: &str) -> Option<String> {
        self.cache.as_ref().and_then(|c| {
            c.lock()
                .expect("cache lock poisoned")
                .get(key)
                .ok()
                .flatten()
        })
    }

    /// 在原文 / 译文里搜,返回缓存键。没有持久缓存时是空的。
    pub fn search_keys(&self, q: &str, limit: usize) -> Vec<String> {
        let Some(cache) = &self.cache else {
            return Vec::new();
        };
        let cache = cache.lock().expect("cache lock poisoned");
        cache.search_keys(q, limit).unwrap_or_default()
    }

    /// 按缓存键取原文和译文。记录里只有哈希键,内容在这里。
    pub fn text(&self, key: &str) -> Option<(String, String)> {
        self.cache.as_ref().and_then(|c| {
            c.lock()
                .expect("cache lock poisoned")
                .get_both(key)
                .ok()
                .flatten()
        })
    }

    fn cache_put(&self, key: &str, model: &str, zh: &str, src: &str) {
        if let Some(c) = &self.cache {
            // 写失败只影响下次的命中率,不影响这次返回译文
            let _ = c
                .lock()
                .expect("cache lock poisoned")
                .put(key, model, zh, src);
        }
    }
}

/// 路由层的最终结论。HTTP 层照它拼响应。
#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub zh: Option<String>,
    pub cached: bool,
    /// 不需要译的原因(策略拦下)。`zh` 为 None 且 `miss` 也为 None 时才有。
    pub skip: Option<SkipReason>,
    /// 译不出来的原因(引擎全败)。
    pub miss: Option<String>,
    pub engine: Option<String>,
    pub attempts: Vec<Attempt>,
    pub ms: u64,
    /// 脚本译前改写后真正送进策略 / 缓存 / 引擎的文本。没改写为 None。记录层用它算缓存键。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_used: Option<String>,
    /// 改写过原文 / 译文,或跳过了这一段的脚本名(名字序)。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<String>,
}

static RID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 网关自己生成的请求 ID。插件没带 rid 时用。
pub fn next_rid() -> u64 {
    RID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Verdict {
    /// 任务 panic 时的兜底。最坏结果仍然是「没译文」,不是 500。
    pub fn internal_error() -> Self {
        Self {
            zh: None,
            cached: false,
            skip: None,
            miss: Some("internal_error".into()),
            engine: None,
            attempts: vec![],
            ms: 0,
            text_used: None,
            scripts: vec![],
        }
    }
    fn skip(reason: SkipReason, scripts: Vec<String>) -> Self {
        Self {
            zh: None,
            cached: false,
            skip: Some(reason),
            miss: None,
            engine: None,
            attempts: vec![],
            ms: 0,
            text_used: None,
            scripts,
        }
    }
    fn miss(outcome: &Outcome) -> Self {
        let reason = outcome
            .attempts
            .last()
            .map(|a| a.result.clone())
            .unwrap_or_else(|| "no_engine".into());
        Self {
            zh: None,
            cached: false,
            skip: None,
            miss: Some(reason),
            engine: None,
            attempts: outcome.attempts.clone(),
            ms: outcome.ms,
            text_used: None,
            scripts: vec![],
        }
    }
}

/// 路由器:持有配置、引擎、存储、并发许可。
pub struct Router {
    pub cfg: Arc<Config>,
    pub engine: Arc<dyn Engine>,
    pub store: Arc<Store>,
    /// 中间件脚本。没有目录时链是空的,流水线和以前一样。
    pub scripts: Arc<Scripts>,
    concurrency: Arc<Semaphore>,
}

impl Router {
    pub fn new(cfg: Arc<Config>, engine: Arc<dyn Engine>, store: Arc<Store>) -> Self {
        let n = cfg.scheduler.max_concurrency.max(1) as usize;
        Self {
            cfg,
            engine,
            store,
            scripts: Arc::new(Scripts::new(None, Default::default())),
            concurrency: Arc::new(Semaphore::new(n)),
        }
    }

    pub fn with_scripts(mut self, scripts: Arc<Scripts>) -> Self {
        self.scripts = scripts;
        self
    }

    /// 翻一段。这里是全部路由规则的落点。`rid` / `plugin` 给脚本的 `ctx`。
    pub async fn translate(&self, text: &str, rid: &str, plugin: &str) -> Verdict {
        let max_chars = self.cfg.policy.max_chars;
        // ① 限长 —— 在脚本之前:超长的东西不该再跑脚本
        if text.chars().count() > max_chars {
            return Verdict::skip(SkipReason::TooLong, vec![]);
        }
        // ② 脚本译前:改写后的文本才是策略 / 缓存 / 引擎看到的
        let (mut cur, mut scripts, skipped) = self.scripts.on_request(text, rid, plugin).await;
        if skipped {
            return Verdict::skip(SkipReason::Script, scripts);
        }
        // 改写把文本撑过了上限:这次改写作废,记到改写它的脚本头上(原文在 ① 已经过了限长)
        if cur.chars().count() > max_chars {
            if let Some(name) = scripts.last() {
                self.scripts.fail(
                    name,
                    "onRequest",
                    format!("rewrite exceeds policy.max_chars ({max_chars}); discarded"),
                );
            }
            cur = text.to_owned();
            scripts.clear();
        }
        let text_used = (cur != text).then_some(cur.clone());
        // ③ 策略
        if let Some(reason) = should_translate(&cur, &self.cfg.policy) {
            let mut v = Verdict::skip(reason, vec![]);
            v.scripts = std::mem::take(&mut scripts);
            v.text_used = text_used;
            return v;
        }
        let key = text_cache_key(self.cfg.display.translate_code, &cur);
        // ④ 缓存
        let mut v = if let Some(zh) = self.store.cache_get(&key) {
            Verdict {
                zh: Some(zh),
                cached: true,
                skip: None,
                miss: None,
                engine: None,
                attempts: vec![],
                ms: 0,
                text_used: None,
                scripts: vec![],
            }
        // ⑤ 去重 + ⑥ 背压
        } else if self.cfg.scheduler.single_flight {
            self.single_flight(&key, &cur).await
        } else {
            self.run_engine(&key, &cur).await
        };
        // ⑦ 脚本译后:缓存命中、single-flight 的跟随者也都各跑一遍(每个请求一次)
        if let Some(zh) = v.zh.take() {
            let meta = ResponseMeta {
                cached: v.cached,
                engine: v.engine.clone(),
                ms: v.ms,
            };
            let (zh, touched) = self.scripts.on_response(&zh, rid, plugin, &meta).await;
            v.zh = Some(zh);
            for n in touched {
                if !scripts.contains(&n) {
                    scripts.push(n);
                }
            }
        }
        v.text_used = text_used;
        v.scripts = scripts;
        v
    }

    /// 相同 key 的在途请求共享一次引擎调用。
    async fn single_flight(&self, key: &str, text: &str) -> Verdict {
        // 拿到「发起者」身份,或者订阅已有的
        enum Role {
            Leader(tokio::sync::broadcast::Sender<Result<Verdict, ()>>),
            Follower(tokio::sync::broadcast::Receiver<Result<Verdict, ()>>),
        }
        let role = {
            let mut map = self.store.inflight.lock().expect("inflight lock poisoned");
            match map.get(key) {
                Some(tx) => Role::Follower(tx.subscribe()),
                None => {
                    let (tx, _rx) = tokio::sync::broadcast::channel(1);
                    map.insert(key.to_owned(), tx.clone());
                    Role::Leader(tx)
                }
            }
        };
        match role {
            Role::Follower(mut rx) => match rx.recv().await {
                Ok(Ok(v)) => v,
                // leader 半路崩了(不该发生):自己再跑一次,不让 follower 空手而归
                _ => self.run_engine(key, text).await,
            },
            Role::Leader(tx) => {
                let v = self.run_engine(key, text).await;
                self.store
                    .inflight
                    .lock()
                    .expect("inflight lock poisoned")
                    .remove(key);
                let _ = tx.send(Ok(v.clone()));
                v
            }
        }
    }

    async fn run_engine(&self, key: &str, text: &str) -> Verdict {
        // 并发许可由 HTTP 层持有(admit),这里直接进引擎
        let outcome = self
            .engine
            .translate(text, self.cfg.display.translate_code)
            .await;
        match outcome.zh.as_deref() {
            Some(zh) if !zh.trim().is_empty() => {
                self.store.cache_put(key, "v1", zh, text);
                Verdict {
                    zh: Some(zh.to_owned()),
                    cached: false,
                    skip: None,
                    miss: None,
                    engine: outcome.engine.clone(),
                    attempts: outcome.attempts.clone(),
                    ms: outcome.ms,
                    text_used: None,
                    scripts: vec![],
                }
            }
            _ => Verdict::miss(&outcome),
        }
    }

    /// 并发有位置吗。有 → 立刻进引擎;没有 → 调用方排队。
    pub fn try_acquire(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.concurrency.clone().try_acquire_owned().ok()
    }

    /// 排队等一个并发许可。
    pub async fn acquire(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.concurrency
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore closed")
    }
}

/// 插件名校验。不合法 → 400,**不清洗**(清洗会把攻击载荷拼成假名字)。
pub fn check_plugin(name: &str) -> Result<(), String> {
    if name_is_valid(name) {
        Ok(())
    } else {
        Err(format!(
            "bad plugin name {name:?}: must match [a-z0-9][a-z0-9_-]{{0,31}}"
        ))
    }
}

/// 请求的插件归因。`plugin` 是可选的:协议 1 的七个宿主插件都不发它,只发 `rid`,
/// 而 `rid` 的前缀就是自己的名字(`omp-text-3`、`hermes-text-1.2`)。
///
/// 显式给了就用它(不合法整个拒掉,不清洗);没给就从 `rid` 推断,但只认 `is_known`
/// 认可的名字 —— 否则网关自己生成的 `gw-8` 会被归给一个不存在的插件 `gw`;
/// 都推不出来留空 ——
/// 归因缺了是「未知」,不该让翻译请求失败。
pub fn resolve_plugin(
    explicit: Option<String>,
    rid: &str,
    is_known: impl Fn(&str) -> bool,
) -> Result<String, String> {
    match explicit {
        Some(p) if !p.is_empty() => {
            check_plugin(&p)?;
            Ok(p)
        }
        _ => {
            let head = rid.split('-').next().unwrap_or("");
            Ok(if name_is_valid(head) && is_known(head) {
                head.to_owned()
            } else {
                String::new()
            })
        }
    }
}
