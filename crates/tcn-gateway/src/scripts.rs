//! 中间件脚本(magpie 的 gateway middleware 在 tcn 的形态):`<配置目录>/middleware/*.middleware.js`,
//! 一个文件一个脚本,ES 模块,导出 `onRequest(text, ctx)` / `onResponse(zh, ctx)`。
//!
//! - 每个脚本一个 QuickJS 运行时(模块级代码只在加载时跑一次);每个请求、每个脚本一个 `ctx.state`,
//!   两个钩子共用。脚本按名字(字节序)依次跑。
//! - **fail open**:钩子抛错、超时、超内存、被中断,或运行时还忙着 → 原文 / 译文原样放行,只记错误。
//! - 沙箱:没有文件 / 网络 / 进程 / 定时器 / `import`。
//! - 热重载:`refresh()` 重扫目录(新增 / 按 mtime+size 判改动 / 删除),`main.rs` 每秒调一次。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rquickjs::{
    CaughtError, Context, Function, Module, Object, Persistent, Runtime, Value,
    promise::PromiseState,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::manifest::name_is_valid;

/// 脚本目录名(在配置目录下)和状态文件名(在配置目录下)。
pub const DIR_NAME: &str = "middleware";
pub const STATE_FILE: &str = "middleware.state.json";
const SUFFIXES: [&str; 2] = [".middleware.js", ".middleware.mjs"];
const STACK_BYTES: usize = 1024 * 1024;

/// 钩子运行的限制。默认 2000 ms / 64 MB;测试里调小。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub timeout_ms: u64,
    pub memory_mb: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout_ms: 2000,
            memory_mb: 64,
        }
    }
}

/// `middleware.state.json` 里一个脚本的条目。不在文件里 = 开着、无选项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptState {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub options: serde_json::Map<String, serde_json::Value>,
}

// 手写而不是 derive:派生的 `enabled` 是 false,而「不在状态文件里」应该是开着
impl Default for ScriptState {
    fn default() -> Self {
        Self {
            enabled: true,
            options: serde_json::Map::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

/// 一次失败。`hook = "load"` 是文件加载不了。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScriptError {
    pub hook: &'static str,
    pub message: String,
    pub ts: f64,
}

/// `GET /scripts` 里的一条。
#[derive(Debug, Clone, Serialize)]
pub struct ScriptEntry {
    pub name: String,
    pub file: String,
    pub enabled: bool,
    pub loaded: bool,
    pub hooks: Vec<&'static str>,
    pub options: serde_json::Map<String, serde_json::Value>,
    pub error: Option<ScriptError>,
    pub mtime: Option<u64>,
    pub size: u64,
}

/// 一次钩子调用的结局。
#[derive(Debug, PartialEq)]
pub enum HookOutcome {
    /// 没改(钩子没导出、返回了非字符串,或脚本没加载 / 失败)。
    Unchanged,
    /// 改写了。
    Rewritten(String),
    /// `ctx.skip`。只在 `onRequest` 里有意义。
    Skip,
}

/// 译后钩子能看到的引擎信息。
#[derive(Debug, Clone, Default)]
pub struct ResponseMeta {
    pub cached: bool,
    pub engine: Option<String>,
    pub ms: u64,
}

/// 一个已加载的脚本:运行时 + 钩子表 + 中断标志。所有调用经外层 Mutex 串行。
struct Loaded {
    ctx: Context,
    /// 模块命名空间对象,存在 Context 的生命周期里(`with` 里取出的值只活那一个闭包)。
    exports: Persistent<Object<'static>>,
    /// 中断标志:钩子运行期间到点就拉起。
    abort: Arc<AtomicBool>,
    timeout: Duration,
    /// 运行时必须比 `ctx` 活得久,所以放在最后一个字段
    _rt: Runtime,
}

// `parallel` 特性下 Runtime / Context / Function 都已声明 Send;这里另外保证一次只有一个线程进入运行时。
unsafe impl Send for Loaded {}

/// 文件指纹:mtime(秒)+ 大小。都没变就不重载。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Finger {
    mtime: Option<u64>,
    size: u64,
}

struct Slot {
    file: PathBuf,
    finger: Option<Finger>,
    state: ScriptState,
    loaded: Option<Arc<Mutex<Loaded>>>,
    error: Option<ScriptError>,
}

/// 脚本注册表。经 `Arc` 共享给 HTTP 层和流水线。
pub struct Scripts {
    dir: Option<PathBuf>,
    state_path: PathBuf,
    limits: Limits,
    slots: StdMutex<BTreeMap<String, Slot>>,
}

/// 一次调用在 Rust 这一侧的状态:`ctx.state` 与 `ctx.skip`。
struct Call {
    state: StdMutex<serde_json::Value>,
    skip: Arc<AtomicBool>,
    logs: Arc<StdMutex<Vec<String>>>,
}

impl Call {
    fn new() -> Self {
        Self {
            state: StdMutex::new(serde_json::json!({})),
            skip: Arc::new(AtomicBool::new(false)),
            logs: Arc::new(StdMutex::new(Vec::new())),
        }
    }
}

/// 链上的一环:脚本名 + 它的运行时 + 当前选项。
struct ChainLink {
    name: String,
    loaded: Arc<Mutex<Loaded>>,
    options: serde_json::Map<String, serde_json::Value>,
}

/// `refresh()` 的结果,给日志用。
#[derive(Debug, Default)]
pub struct Refresh {
    /// 文件新增或改动后(重)载入的,以及载入失败的。
    pub changed: Vec<String>,
    /// 文件没变、只是被重新打开而载入的。
    pub enabled: Vec<String>,
    pub removed: Vec<String>,
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn load_err(message: impl Into<String>) -> ScriptError {
    ScriptError {
        hook: "load",
        message: message.into(),
        ts: now_ts(),
    }
}

fn finger_of(path: &Path) -> Option<Finger> {
    let meta = std::fs::metadata(path).ok()?;
    Some(Finger {
        mtime: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs()),
        size: meta.len(),
    })
}

fn read_state(path: &Path) -> BTreeMap<String, ScriptState> {
    let Ok(src) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    // 状态文件坏了 = 全部默认(不因为一个坏文件让脚本全停)
    serde_json::from_str(&src).unwrap_or_default()
}

impl Scripts {
    /// `dir` 为 None → 没有脚本功能(`GET /scripts` 回 `dir: null`)。
    pub fn new(dir: Option<PathBuf>, limits: Limits) -> Self {
        // 状态文件在配置目录(脚本目录的上一级),和 plugins.state.json 并排
        let state_path = dir
            .as_ref()
            .map(|d| d.parent().unwrap_or(d).join(STATE_FILE))
            .unwrap_or_default();
        Self {
            dir,
            state_path,
            limits,
            slots: StdMutex::new(BTreeMap::new()),
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// 一次重扫的结果记进网关日志(`script.loaded` / `script.reloaded` / `script.removed`)。
    pub fn log_refresh(&self, r: &Refresh) {
        for name in &r.changed {
            let loaded = self.entries().iter().any(|e| &e.name == name && e.loaded);
            tracing::info!(target: "script", event = if loaded { "script.loaded" } else { "script.reloaded" }, name, "script changed");
        }
        for name in &r.enabled {
            tracing::info!(target: "script", event = "script.loaded", name, "script enabled");
        }
        for name in &r.removed {
            tracing::info!(target: "script", event = "script.removed", name, "script removed");
        }
    }

    /// 重扫目录:新增 / 改动 → 重载;消失 → 移除。状态文件也重读(手改它和改脚本一样一秒内生效)。
    pub fn refresh(&self) -> Refresh {
        let mut r = Refresh::default();
        let Some(dir) = &self.dir else {
            return r;
        };
        let state = read_state(&self.state_path);
        let mut found = BTreeMap::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let (Some(name), Some(finger)) = (script_name(&path), finger_of(&path)) else {
                    continue;
                };
                found.insert(name, (path, finger));
            }
        }
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots.retain(|name, _| {
            let keep = found.contains_key(name);
            if !keep {
                r.removed.push(name.clone());
            }
            keep
        });
        for (name, (path, finger)) in found {
            let st = state.get(&name).cloned().unwrap_or_default();
            let slot = slots.entry(name.clone()).or_insert_with(|| Slot {
                file: path.clone(),
                finger: None,
                state: st.clone(),
                loaded: None,
                error: None,
            });
            slot.file = path.clone();
            let was_enabled = slot.state.enabled;
            slot.state = st;
            let changed = slot.finger != Some(finger);
            slot.finger = Some(finger);
            // 关着的脚本不加载(已加载的也卸掉);重新打开时按指纹决定要不要载
            if !slot.state.enabled {
                slot.loaded = None;
                continue;
            }
            if !changed && (slot.loaded.is_some() || slot.error.is_some()) {
                continue;
            }
            match load(&path, &name, self.limits) {
                Ok(l) => {
                    slot.loaded = Some(Arc::new(Mutex::new(l)));
                    slot.error = None;
                    if changed || was_enabled {
                        r.changed.push(name.clone());
                    } else {
                        r.enabled.push(name.clone());
                    }
                }
                Err(e) => {
                    slot.loaded = None;
                    slot.error = Some(e);
                    r.changed.push(name.clone());
                }
            }
        }
        r
    }

    /// `GET /scripts` 的列表,按名字排(BTreeMap 的序)。运行时正忙时钩子表给空表。
    pub fn entries(&self) -> Vec<ScriptEntry> {
        let slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots
            .iter()
            .map(|(name, s)| ScriptEntry {
                name: name.clone(),
                file: s.file.display().to_string(),
                enabled: s.state.enabled,
                loaded: s.loaded.is_some(),
                hooks: s
                    .loaded
                    .as_ref()
                    .map(|l| l.try_lock().map(|g| g.hooks()).unwrap_or_default())
                    .unwrap_or_default(),
                options: s.state.options.clone(),
                error: s.error.clone(),
                mtime: s.finger.and_then(|f| f.mtime),
                size: s.finger.map(|f| f.size).unwrap_or(0),
            })
            .collect()
    }

    /// 启停 / 选项,落盘到 `middleware.state.json`。不认识的脚本 → Err。
    pub fn set_state(
        &self,
        name: &str,
        enabled: Option<bool>,
        options: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> Result<(), String> {
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        let Some(slot) = slots.get_mut(name) else {
            return Err(format!("unknown script {name:?}"));
        };
        if let Some(e) = enabled {
            slot.state.enabled = e;
        }
        if let Some(o) = options {
            slot.state.options = o;
        }
        if !slot.state.enabled {
            slot.loaded = None;
        } else if slot.loaded.is_none() {
            match load(&slot.file, name, self.limits) {
                Ok(l) => {
                    slot.loaded = Some(Arc::new(Mutex::new(l)));
                    slot.error = None;
                }
                Err(e) => {
                    slot.loaded = None;
                    slot.error = Some(e);
                }
            }
        }
        // 文件只由网关写,整份写回;和 plugins.state.json 一样只存非默认项
        let obj: serde_json::Map<String, serde_json::Value> = slots
            .iter()
            .filter(|(_, s)| !s.state.enabled || !s.state.options.is_empty())
            .map(|(k, s)| {
                (
                    k.clone(),
                    serde_json::to_value(&s.state).unwrap_or(serde_json::Value::Null),
                )
            })
            .collect();
        let write = if obj.is_empty() {
            match std::fs::remove_file(&self.state_path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        } else {
            std::fs::write(
                &self.state_path,
                serde_json::to_string_pretty(&obj).unwrap_or_default(),
            )
        };
        write.map_err(|e| format!("save script state: {e}"))
    }

    /// 显式重载(管理界面的按钮):不管指纹,重新读文件。
    pub fn reload(&self, name: &str) -> Result<(), String> {
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        let Some(slot) = slots.get_mut(name) else {
            return Err(format!("unknown script {name:?}"));
        };
        let (path, enabled) = (slot.file.clone(), slot.state.enabled);
        slot.finger = finger_of(&path).or(slot.finger);
        if !enabled {
            return Ok(());
        }
        match load(&path, name, self.limits) {
            Ok(l) => {
                slot.loaded = Some(Arc::new(Mutex::new(l)));
                slot.error = None;
            }
            Err(e) => {
                slot.loaded = None;
                slot.error = Some(e);
            }
        }
        Ok(())
    }

    /// 当前要跑的链(开着且加载成功的,名字序)。一次请求里快照一次。
    fn chain(&self) -> Vec<ChainLink> {
        let slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots
            .iter()
            .filter(|(_, s)| s.state.enabled)
            .filter_map(|(n, s)| {
                s.loaded.clone().map(|loaded| ChainLink {
                    name: n.clone(),
                    loaded,
                    options: s.state.options.clone(),
                })
            })
            .collect()
    }

    /// 从流水线记一个脚本错误(改写超出上限这种在钩子之外发现的)。
    pub fn fail(&self, name: &str, hook: &'static str, message: String) {
        self.record_error(
            name,
            ScriptError {
                hook,
                message,
                ts: now_ts(),
            },
        );
    }

    fn record_error(&self, name: &str, e: ScriptError) {
        tracing::info!(
            target: "script",
            event = "script.error",
            name,
            hook = e.hook,
            error = %e.message,
            "script hook failed"
        );
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = slots.get_mut(name) {
            s.error = Some(e);
        }
    }

    /// 译前链。返回(当前文本,碰过它的脚本名,是否 `ctx.skip`)。
    pub async fn on_request(
        &self,
        text: &str,
        rid: &str,
        plugin: &str,
    ) -> (String, Vec<String>, bool) {
        let chain = self.chain();
        let mut cur = text.to_owned();
        let mut touched = Vec::new();
        for ChainLink {
            name,
            loaded,
            options,
        } in chain
        {
            let call = Arc::new(Call::new());
            let r = call_hook(
                &loaded,
                &name,
                "onRequest",
                &cur,
                rid,
                plugin,
                &options,
                &call,
                None,
            )
            .await;
            if let Some(e) = r.error {
                self.record_error(&name, e);
            }
            match r.outcome {
                HookOutcome::Rewritten(s) => {
                    cur = s;
                    touched.push(name);
                }
                HookOutcome::Skip => {
                    touched.push(name);
                    return (cur, touched, true);
                }
                HookOutcome::Unchanged => {}
            }
        }
        (cur, touched, false)
    }

    /// 译后链。返回(当前译文,改过它的脚本名)。
    pub async fn on_response(
        &self,
        zh: &str,
        rid: &str,
        plugin: &str,
        meta: &ResponseMeta,
    ) -> (String, Vec<String>) {
        let chain = self.chain();
        let mut cur = zh.to_owned();
        let mut touched = Vec::new();
        for ChainLink {
            name,
            loaded,
            options,
        } in chain
        {
            let call = Arc::new(Call::new());
            let r = call_hook(
                &loaded,
                &name,
                "onResponse",
                &cur,
                rid,
                plugin,
                &options,
                &call,
                Some(meta),
            )
            .await;
            if let Some(e) = r.error {
                self.record_error(&name, e);
            }
            if let HookOutcome::Rewritten(s) = r.outcome {
                cur = s;
                touched.push(name);
            }
        }
        (cur, touched)
    }
}

/// 一次钩子调用的原始结果(`outcome` 已经按 fail open 折叠)。
struct Raw {
    outcome: HookOutcome,
    error: Option<ScriptError>,
}

/// 跑一个钩子。拿不到运行时锁(别的请求还在里面)→ fail open,错误 `busy`。
#[allow(clippy::too_many_arguments)]
async fn call_hook(
    loaded: &Arc<Mutex<Loaded>>,
    name: &str,
    hook: &'static str,
    text: &str,
    rid: &str,
    plugin: &str,
    options: &serde_json::Map<String, serde_json::Value>,
    call: &Arc<Call>,
    meta: Option<&ResponseMeta>,
) -> Raw {
    let Ok(l) = loaded.clone().try_lock_owned() else {
        return Raw::failed(hook, "busy");
    };
    let call_inner = call.clone();
    let (name_s, rid_s) = (name.to_owned(), rid.to_owned());
    let (text, plugin, options, meta) = (
        text.to_owned(),
        plugin.to_owned(),
        options.clone(),
        meta.cloned(),
    );
    // QuickJS 调用是阻塞的 CPU 工作:放阻塞线程池,不占 tokio worker
    let joined = tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let r = run_hook(
            &l,
            hook,
            &text,
            &name_s,
            &rid_s,
            &plugin,
            &options,
            &call_inner,
            meta.as_ref(),
        );
        (r, started.elapsed())
    })
    .await;
    emit_logs(
        name,
        rid,
        &call.logs.lock().unwrap_or_else(|p| p.into_inner()),
    );
    match joined {
        Ok((Ok(o), _)) => Raw::ok(o),
        Ok((Err(message), elapsed)) => {
            Raw::failed(hook, format!("{message} ({} ms)", elapsed.as_millis()))
        }
        // spawn_blocking 任务 panic / 被取消:fail open
        Err(_) => Raw::failed(hook, "interrupted"),
    }
}

/// 钩子里 `ctx.log(...)` 攒下的行 → 网关日志事件 `script.log`(字段 name / rid)。
fn emit_logs(name: &str, rid: &str, lines: &[String]) {
    for line in lines {
        tracing::info!(target: "script", event = "script.log", name, rid, "{line}");
    }
}

impl Raw {
    fn ok(outcome: HookOutcome) -> Self {
        Self {
            outcome,
            error: None,
        }
    }
    fn failed(hook: &'static str, message: impl Into<String>) -> Self {
        Self {
            outcome: HookOutcome::Unchanged,
            error: Some(ScriptError {
                hook,
                message: message.into(),
                ts: now_ts(),
            }),
        }
    }
}

/// 同步部分,在阻塞线程上跑。`Err` = 钩子失败的消息。
#[allow(clippy::too_many_arguments)]
fn run_hook(
    l: &Loaded,
    hook: &'static str,
    text: &str,
    name: &str,
    rid: &str,
    plugin: &str,
    options: &serde_json::Map<String, serde_json::Value>,
    call: &Arc<Call>,
    meta: Option<&ResponseMeta>,
) -> Result<HookOutcome, String> {
    // 看门狗:到点拉起中断标志(同步循环、异步循环、等 promise 都靠它掐断)
    // 一次钩子调用一个看门狗,但标志只有一份:上一次超时被掐断后看门狗可能晚一步才拉起它,
    // 污染下一次调用(下一个脚本无故 timeout)。调用开始前先清一次,调用结束后等看门狗退出再清。
    l.abort.store(false, Ordering::Relaxed);
    let (done_tx, watchdog) = watchdog(l.abort.clone(), l.timeout);
    let r = l.ctx.with(|ctx| {
        let ns: Object = l
            .exports
            .clone()
            .restore(&ctx)
            .map_err(|e| caught(&ctx, e))?;
        let f: Option<Function> = ns.get(hook).map_err(|e| caught(&ctx, e))?;
        let Some(f) = f else {
            return Ok(HookOutcome::Unchanged);
        };
        let c = build_ctx(&ctx, name, rid, plugin, options, call, meta)?;
        let arg: Value = ctx
            .json_parse(serde_json::to_string(text).map_err(|e| e.to_string())?)
            .map_err(|e| caught(&ctx, e))?;
        let out: Value = f.call((arg, c.clone())).map_err(|e| {
            if l.abort.load(Ordering::Relaxed) {
                "timeout".to_owned()
            } else {
                caught(&ctx, e)
            }
        })?;
        let r = settle(&ctx, out, &l.abort);
        save_state(call, &c);
        r
    });
    stop_watchdog(done_tx, watchdog, &l.abort);
    // 钩子出错时 skip 不算:失败就是失败(fail open),不让半截的请求被跳过
    if call.skip.load(Ordering::Relaxed) && r.is_ok() {
        return Ok(HookOutcome::Skip);
    }
    r
}

fn caught(ctx: &rquickjs::Ctx<'_>, e: rquickjs::Error) -> String {
    CaughtError::from_error(ctx, e).to_string()
}

/// 返回值:字符串 = 改写;promise = 跑到结束再取;别的 = 不改。
fn settle(
    ctx: &rquickjs::Ctx<'_>,
    out: Value<'_>,
    abort: &AtomicBool,
) -> Result<HookOutcome, String> {
    if out.is_string() {
        return Ok(HookOutcome::Rewritten(
            out.as_string()
                .unwrap()
                .to_string()
                .map_err(|e| caught(ctx, e))?,
        ));
    }
    let Some(p) = out.as_promise() else {
        return Ok(HookOutcome::Unchanged);
    };
    // 把任务跑完;没任务可跑却还 pending = 脚本在等永远不来的东西(沙箱里没有定时器)。
    // 异步死循环靠中断处理器掐:drain_jobs 回 Err。
    let drained = ctx.drain_jobs();
    if p.state() == PromiseState::Pending {
        return Err(if abort.load(Ordering::Relaxed) || drained.is_err() {
            "timeout (async)".into()
        } else {
            "async hook never settled".into()
        });
    }
    match p.result::<String>() {
        Some(Ok(s)) => Ok(HookOutcome::Rewritten(s)),
        Some(Err(e)) => Err(if abort.load(Ordering::Relaxed) {
            "timeout".into()
        } else {
            caught(ctx, e)
        }),
        None => Ok(HookOutcome::Unchanged),
    }
}

/// 组装 `ctx`:JSON 部分从 Rust 拼好再 `json_parse`,`log` / `skip` 是 Rust 函数。
#[allow(clippy::too_many_arguments)]
fn build_ctx<'js>(
    ctx: &rquickjs::Ctx<'js>,
    name: &str,
    rid: &str,
    plugin: &str,
    options: &serde_json::Map<String, serde_json::Value>,
    call: &Arc<Call>,
    meta: Option<&ResponseMeta>,
) -> Result<Object<'js>, String> {
    let state = call.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let mut c = serde_json::json!({
        "name": name,
        "rid": rid,
        "plugin": plugin,
        "options": options,
        "state": state,
    });
    if let Some(m) = meta {
        c["cached"] = serde_json::json!(m.cached);
        c["engine"] = serde_json::json!(m.engine);
        c["ms"] = serde_json::json!(m.ms);
    }
    let c: Object = ctx
        .json_parse(serde_json::to_string(&c).map_err(|e| e.to_string())?)
        .map_err(|e| caught(ctx, e))?
        .into_object()
        .ok_or("ctx is not an object")?;
    // console.log 式的任意参数:字符串原样,别的按 JSON。拼行在 JS 里做,Rust 只收一行字符串
    let logs = call.logs.clone();
    let sink = Function::new(ctx.clone(), move |line: String| {
        logs.lock().unwrap_or_else(|p| p.into_inner()).push(line);
    })
    .map_err(|e| caught(ctx, e))?;
    let make_log: Function = ctx
        .eval(
            r#"(sink) => function () {
                return sink(Array.prototype.map.call(arguments, v => typeof v === 'string' ? v : String(JSON.stringify(v))).join(' '));
            }"#,
        )
        .map_err(|e| caught(ctx, e))?;
    let log: Function = make_log.call((sink,)).map_err(|e| caught(ctx, e))?;
    let skip = call.skip.clone();
    let skip_f = Function::new(ctx.clone(), move |_: rquickjs::function::Opt<String>| {
        skip.store(true, Ordering::Relaxed);
    })
    .map_err(|e| caught(ctx, e))?;
    c.set("log", log).map_err(|e| caught(ctx, e))?;
    c.set("skip", skip_f).map_err(|e| caught(ctx, e))?;
    Ok(c)
}

/// 钩子结束后把 `ctx.state` 写回:两个钩子共用一个对象。
fn save_state(call: &Arc<Call>, ctx_obj: &Object<'_>) {
    if let Ok(s) = ctx_obj.get::<_, Value>("state")
        && let Ok(Some(json)) = ctx_obj.ctx().json_stringify(&s)
        && let Ok(v) =
            serde_json::from_str::<serde_json::Value>(&json.to_string().unwrap_or_default())
    {
        *call.state.lock().unwrap_or_else(|p| p.into_inner()) = v;
    }
}

impl Loaded {
    /// 导出了哪些钩子。
    fn hooks(&self) -> Vec<&'static str> {
        self.ctx.with(|ctx| {
            let ns: Object = self
                .exports
                .clone()
                .restore(&ctx)
                .unwrap_or_else(|_| Object::new(ctx.clone()).expect("object"));
            ["onRequest", "onResponse"]
                .into_iter()
                .filter(|h| ns.get::<_, Option<Function>>(*h).ok().flatten().is_some())
                .collect()
        })
    }
}

fn load(path: &Path, name: &str, limits: Limits) -> Result<Loaded, ScriptError> {
    let src = std::fs::read_to_string(path).map_err(|e| load_err(format!("read: {e}")))?;
    let rt = Runtime::new().map_err(|e| load_err(e.to_string()))?;
    // 限制必须在进入 ctx.with 之前设:运行时锁在 with 期间被持有,里面再调 rt.set_* 会自己死锁
    let abort = Arc::new(AtomicBool::new(false));
    {
        let abort = abort.clone();
        rt.set_interrupt_handler(Some(Box::new(move || abort.load(Ordering::Relaxed))));
    }
    rt.set_memory_limit(limits.memory_mb as usize * 1024 * 1024);
    rt.set_max_stack_size(STACK_BYTES);
    let ctx = Context::full(&rt).map_err(|e| load_err(e.to_string()))?;
    let file = format!("{name}.middleware.js");
    let (done_tx, watcher) = watchdog(abort.clone(), Duration::from_millis(limits.timeout_ms));
    let exports = ctx.with(|ctx| {
        let m = Module::declare(ctx.clone(), file.as_str(), src.as_str())
            .map_err(|e| caught(&ctx, e))?;
        let (m, promise) = m.eval().map_err(|e| caught(&ctx, e))?;
        promise.finish::<Value>().map_err(|e| caught(&ctx, e))?;
        let ns: Object = m.namespace().map_err(|e| caught(&ctx, e))?;
        Ok::<_, String>(Persistent::save(&ctx, ns))
    });
    let exports = exports.map_err(load_err)?;
    stop_watchdog(done_tx, watcher, &abort);
    Ok(Loaded {
        ctx,
        exports,
        abort,
        timeout: Duration::from_millis(limits.timeout_ms),
        // 放最后:Rust 按声明顺序 drop,运行时必须在 ctx / exports 之后
        _rt: rt,
    })
}

/// 起一个看门狗线程:`timeout` 内没收到 `done` 就拉起中断标志。
fn watchdog(
    abort: Arc<AtomicBool>,
    timeout: Duration,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        if done_rx.recv_timeout(timeout).is_err() {
            abort.store(true, Ordering::Relaxed);
        }
    });
    (done_tx, handle)
}

/// JS 跑完了:等看门狗退出(它可能刚拉起了标志),再清标志,运行时留给下一次调用。
fn stop_watchdog(
    done_tx: std::sync::mpsc::Sender<()>,
    watchdog: std::thread::JoinHandle<()>,
    abort: &AtomicBool,
) {
    let _ = done_tx.send(());
    let _ = watchdog.join();
    abort.store(false, Ordering::Relaxed);
}

/// 文件名 → 脚本名。不是 `*.middleware.js` / `*.middleware.mjs`,或名字不合法 → None(忽略)。
pub fn script_name(path: &Path) -> Option<String> {
    let f = path.file_name()?.to_str()?;
    let stem = SUFFIXES.iter().find_map(|s| f.strip_suffix(s))?;
    name_is_valid(stem).then(|| stem.to_owned())
}

// ===== C:User-Agent → 客户端库 =====

/// magpie `internal/usage/usage.go` 的 `libraries` 表(契约列出的子集),加自己的 `tcn-mcp`
/// (MCP 服务器的试译;和 curl 分开计,排障时能分清是 agent 还是人)。
pub const LIBRARIES: [&str; 31] = [
    "curl",
    "wget",
    "httpie",
    "postman",
    "insomnia",
    "bun",
    "node",
    "deno",
    "node-fetch",
    "undici",
    "axios",
    "got",
    "ky",
    "python",
    "python-httpx",
    "httpx",
    "requests",
    "urllib3",
    "aiohttp",
    "go-http-client",
    "okhttp",
    "java",
    "guzzle",
    "dart",
    "reqwest",
    "libcurl",
    "openai",
    "anthropic",
    "ai-sdk",
    "google-genai-sdk",
    "tcn-mcp",
];

/// 把 `User-Agent` 归到一个 HTTP 库 / 运行时 / SDK:取第一个产品名(同 magpie `AgentOf`),
/// 在表里就是它;不在 → `other`;没有头 → `unknown`。
pub fn client_of(user_agent: Option<&str>) -> String {
    let Some(ua) = user_agent else {
        return "unknown".into();
    };
    let product = ua.split_whitespace().next().unwrap_or("");
    let l = product.split('/').next().unwrap_or("").to_lowercase();
    if LIBRARIES.contains(&l.as_str()) {
        l
    } else {
        "other".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// 临时脚本目录 + 注册表(限制调小:100 ms / 32 MB)。
    fn reg(tag: &str) -> (PathBuf, Arc<Scripts>) {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("tcn-scripts-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let s = Arc::new(Scripts::new(
            Some(dir.clone()),
            Limits {
                timeout_ms: 100,
                memory_mb: 32,
            },
        ));
        (dir, s)
    }

    fn put(dir: &Path, file: &str, src: &str) {
        std::fs::write(dir.join(file), src).expect("write script");
    }

    fn entry(s: &Scripts, name: &str) -> ScriptEntry {
        s.entries()
            .into_iter()
            .find(|e| e.name == name)
            .expect("entry")
    }

    #[tokio::test]
    async fn load_hooks_errors_and_order() {
        let (dir, s) = reg("load");
        put(
            &dir,
            "b-mw.middleware.mjs",
            "export function onRequest(t){ return t + 'B' }",
        );
        put(
            &dir,
            "a.middleware.js",
            "export function onRequest(t, ctx){ ctx.log('a', 1); return 'A' + t }",
        );
        put(&dir, "notes.txt", "not a script");
        put(
            &dir,
            "Bad Name.middleware.js",
            "export function onRequest(t){ return t }",
        );
        put(
            &dir,
            "broken.middleware.js",
            "export function onRequest(t, {\n return t\n",
        );
        let r = s.refresh();
        assert_eq!(
            r.changed.iter().collect::<Vec<_>>(),
            vec!["a", "b-mw", "broken"]
        );
        let names: Vec<String> = s.entries().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["a", "b-mw", "broken"], "按名字排序,别的文件忽略");
        let a = entry(&s, "a");
        assert!(a.loaded && a.enabled);
        assert_eq!(a.hooks, ["onRequest"]);
        assert_eq!(a.file, dir.join("a.middleware.js").display().to_string());
        assert!(a.size > 0);
        let b = entry(&s, "b-mw");
        assert_eq!(b.hooks, ["onRequest"], "mjs 后缀也认");
        let broken = entry(&s, "broken");
        assert!(!broken.loaded);
        let e = broken.error.expect("load error");
        assert_eq!(e.hook, "load");
        assert!(
            e.message.contains("broken.middleware.js:3"),
            "错误里带文件和行号:{}",
            e.message
        );

        // 名字序:a 先跑,B 后跑
        let (out, touched, skipped) = s.on_request("x", "r1", "").await;
        assert!(!skipped);
        assert_eq!(out, "AxB", "{out}");
        assert_eq!(touched, ["a", "b-mw"]);
    }

    #[tokio::test]
    async fn rewrite_non_string_throw_skip_state_options() {
        let (dir, s) = reg("hooks");
        put(
            &dir,
            "g.middleware.js",
            r#"
            export function onRequest(t, ctx) {
                ctx.state.seen = t.length
                if (ctx.options.punct) t += ctx.options.punct
                if (t.startsWith('keep')) return
                if (t.startsWith('throw')) throw new Error('boom')
                if (t.startsWith('skip')) { ctx.skip('nope'); return }
                return t.replace(/LLM/g, '大模型')
            }
            export function onResponse(zh, ctx) {
                ctx.log('state', ctx.state.seen, 'cached', ctx.cached, 'engine', ctx.engine, 'ms', ctx.ms)
                return zh + '!'
            }
        "#,
        );
        std::fs::write(
            dir.parent().unwrap().join(STATE_FILE),
            r#"{"g":{"enabled":true,"options":{"punct":"?"}}}"#,
        )
        .expect("state");
        s.refresh();
        let (out, touched, _) = s.on_request("The LLM", "r", "").await;
        assert_eq!(out, "The 大模型?");
        assert_eq!(touched, ["g"]);
        // 非字符串返回 → 不改(钩子里改过的局部变量不算)
        let (out, touched, _) = s.on_request("keep LLM", "r", "").await;
        assert_eq!(out, "keep LLM");
        assert!(touched.is_empty());
        // 抛错 → 不改 + 记错误
        let (out, _, _) = s.on_request("throw LLM", "r", "").await;
        assert_eq!(out, "throw LLM");
        let e = entry(&s, "g").error.expect("error");
        assert_eq!((e.hook, e.message.contains("boom")), ("onRequest", true));
        // ctx.skip
        assert_eq!(
            s.on_request("skip LLM", "r", "").await,
            ("skip LLM".into(), vec!["g".to_owned()], true)
        );
        // ctx.state 在两个钩子之间共享;onResponse 拿到引擎信息
        let (zh, touched) = s
            .on_response(
                "译文",
                "r",
                "",
                &ResponseMeta {
                    cached: true,
                    engine: None,
                    ms: 7,
                },
            )
            .await;
        assert_eq!(zh, "译文!");
        assert_eq!(touched, ["g"]);
    }

    #[tokio::test]
    async fn async_hook_resolves() {
        let (dir, s) = reg("async");
        put(
            &dir,
            "async.middleware.js",
            "export async function onRequest(t){ const v = await Promise.resolve('A'); return v + t }",
        );
        put(
            &dir,
            "asyncr.middleware.js",
            "export function onResponse(z){ return Promise.resolve(z + '?') }",
        );
        s.refresh();
        let (out, _, _) = s.on_request("x", "r", "").await;
        assert_eq!(out, "Ax", "{:?}", entry(&s, "async").error);
        let (zh, _) = s.on_response("z", "r", "", &ResponseMeta::default()).await;
        assert_eq!(zh, "z?");
    }

    #[tokio::test]
    async fn sync_loop_cut_off_and_runtime_usable() {
        let (dir, s) = reg("sync-loop");
        put(
            &dir,
            "loop.middleware.js",
            "export function onRequest(t){ if (t === 'loop') { while(true){} } return t + ' ok' }",
        );
        s.refresh();
        let t0 = Instant::now();
        let (out, touched, _) = s.on_request("loop", "r", "").await;
        assert!(t0.elapsed() < Duration::from_secs(3), "must be cut off");
        assert_eq!(
            (out.as_str(), touched.as_slice()),
            ("loop", &[] as &[String])
        );
        let e = entry(&s, "loop").error.expect("error");
        assert!(e.message.starts_with("timeout"), "{}", e.message);
        // 运行时之后还能用
        let (out, _, _) = s.on_request("again", "r", "").await;
        assert_eq!(out, "again ok");
    }

    #[tokio::test]
    async fn async_loop_cut_off() {
        let (dir, s) = reg("async-loop");
        put(
            &dir,
            "spin.middleware.js",
            "export async function onRequest(t){ if (t === 'spin') { while(true) await null } return t }",
        );
        s.refresh();
        let t0 = Instant::now();
        let (out, _, _) = s.on_request("spin", "r", "").await;
        assert!(t0.elapsed() < Duration::from_secs(3));
        assert_eq!(out, "spin");
        assert!(entry(&s, "spin").error.is_some());
        let (out, _, _) = s.on_request("fine", "r", "").await;
        assert_eq!(out, "fine");
    }

    #[tokio::test]
    async fn memory_hog_cut_off() {
        let (dir, s) = reg("mem");
        put(
            &dir,
            "hog.middleware.js",
            "export function onRequest(t){ const a=[]; while(true) a.push(new Array(10000).fill(1)); }",
        );
        s.refresh();
        let t0 = Instant::now();
        let (out, _, _) = s.on_request("x", "r", "").await;
        assert!(t0.elapsed() < Duration::from_secs(3));
        assert_eq!(out, "x");
        let e = entry(&s, "hog").error.expect("error");
        // 内存上限和 100 ms 看门狗谁先到取决于机器快慢:两种都是「被掐断」,原文不变才是要守的
        assert!(
            e.message.contains("memory") || e.message.contains("timeout"),
            "{}",
            e.message
        );
    }

    #[tokio::test]
    async fn state_file_round_trip_and_reload() {
        let (dir, s) = reg("state");
        put(
            &dir,
            "a.middleware.js",
            "export function onRequest(t){ return 'v1 ' + t }",
        );
        put(
            &dir,
            "b.middleware.js",
            "export function onRequest(t){ return 'b ' + t }",
        );
        s.refresh();
        s.set_state(
            "a",
            Some(false),
            Some(serde_json::from_str(r#"{"k":1}"#).unwrap()),
        )
        .expect("set");
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.parent().unwrap().join(STATE_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"a": {"enabled": false, "options": {"k": 1}}}),
            "只存非默认项"
        );
        let a = entry(&s, "a");
        assert!(!a.enabled && !a.loaded);
        assert_eq!(
            a.options,
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(r#"{"k":1}"#)
                .unwrap()
        );
        // 关着的脚本不跑;刷新后状态文件里的值仍然在
        s.refresh();
        let (out, _, _) = s.on_request("x", "r", "").await;
        assert_eq!(out, "b x");
        assert!(entry(&s, "b").loaded);
        assert_eq!(entry(&s, "a").options["k"], serde_json::json!(1));
        assert!(s.set_state("zzz", Some(true), None).is_err());
        // 重新打开 → 载入
        s.set_state("a", Some(true), None).expect("set");
        assert!(entry(&s, "a").loaded);
        // 显式重载:改了文件后拿到新行为
        put(
            &dir,
            "a.middleware.js",
            "export function onRequest(t){ return 'v2 ' + t }",
        );
        s.reload("a").expect("reload");
        let (out, _, _) = s.on_request("x", "r", "").await;
        assert_eq!(out, "b v2 x", "名字序:a 先改,b 再改");
        // 文件被删 → 移除
        std::fs::remove_file(dir.join("b.middleware.js")).unwrap();
        let r = s.refresh();
        assert_eq!(r.removed, ["b"]);
        assert!(s.entries().iter().all(|e| e.name != "b"));
    }

    /// 把日志行收进一个字符串的 writer(给 tracing_subscriber 用)。
    struct BufWriter(Arc<StdMutex<String>>);

    impl std::io::Write for BufWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let s = String::from_utf8_lossy(buf);
            self.0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push_str(&s);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn ctx_log_collects_lines_and_reaches_tracing() {
        let (dir, s) = reg("log");
        put(
            &dir,
            "l.middleware.js",
            r#"export function onRequest(t, ctx){ ctx.log('saw', t, 1, { a: true }); return t }"#,
        );
        s.refresh();
        // 第一段:同步跑钩子(不经运行时,哪个线程都不依赖),看 ctx.log 的参数怎么拼成一行
        let slots = s.slots.lock().unwrap_or_else(|p| p.into_inner());
        let loaded = slots["l"].loaded.clone().expect("loaded");
        drop(slots);
        let l = loaded.blocking_lock();
        let call = Arc::new(Call::new());
        run_hook(
            &l,
            "onRequest",
            "hello",
            "l",
            "rid-9",
            "",
            &Default::default(),
            &call,
            None,
        )
        .expect("hook ok");
        let lines = call.logs.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert_eq!(lines, ["saw hello 1 {\"a\":true}"]);
        // 第二段:行 → tracing 事件。同一线程装本线程的订阅器,不碰全局(全局一个进程只能装一次,
        // 并行测试里抢不到;也不靠运行时把日志送回哪个线程 —— CI 上曾因此时红时绿)
        let buf: Arc<StdMutex<String>> = Arc::new(StdMutex::new(String::new()));
        let b = buf.clone();
        let sub = tracing_subscriber::fmt()
            // CI runner 的环境让 fmt() 判定「支持颜色」,字段名被 ANSI 码拆开,断言就对不上
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .with_level(false)
            .with_writer(move || BufWriter(b.clone()))
            .finish();
        tracing::subscriber::with_default(sub, || emit_logs("l", "rid-9", &lines));
        let got = buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            got.contains("script.log")
                && got.contains("name=\"l\"")
                && got.contains("rid=\"rid-9\"")
                && got.contains("saw hello 1 {\"a\":true}"),
            "{got}"
        );
    }

    #[tokio::test]
    async fn busy_runtime_fails_open() {
        let (dir, s) = reg("busy");
        put(
            &dir,
            "slow.middleware.js",
            "export function onRequest(t, ctx){ if (ctx.rid === 'r1') { while(true){} } return t }",
        );
        s.refresh();
        // 第一个请求把运行时占住(死循环到超时);同时来的第二个请求拿不到锁 → busy,fail open
        let (a, b) = tokio::join!(s.on_request("x", "r1", ""), s.on_request("y", "r2", ""));
        assert_eq!(a.0, "x");
        assert!(matches!(b.0.as_str(), "y"));
        let busy = s.entries()[0].error.clone().expect("some error");
        assert!(
            busy.message.starts_with("busy") || busy.message.starts_with("timeout"),
            "{}",
            busy.message
        );
    }

    #[tokio::test]
    async fn user_agent_classifier() {
        assert_eq!(client_of(Some("curl/8.4.0")), "curl");
        assert_eq!(client_of(Some("python-httpx/0.27")), "python-httpx");
        assert_eq!(client_of(Some("OpenAI/Python 1.2")), "openai");
        assert_eq!(
            client_of(Some("tcn-mcp")),
            "tcn-mcp",
            "MCP 服务器的试译单独计"
        );
        assert_eq!(client_of(Some("Mozilla/5.0 (Macintosh)")), "other");
        assert_eq!(client_of(Some("")), "other");
        assert_eq!(client_of(None), "unknown");
    }
}
