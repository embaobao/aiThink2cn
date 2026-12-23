//! HTTP 层:薄。解析请求 → 调路由 → 序列化。不含业务逻辑。
//!
//! 端点契约见 `docs/core-architecture.md` §1.1。返回语义:
//! - 译出 → 200 `{ zh, cached, rid, engine, ms, attempts }`
//! - 不需要译 → 200 `{ zh: null, skip }`      插件不显示、不重试
//! - 译不出 → 200 `{ zh: null, miss }`        插件不显示、不重试(引擎链全试过了)
//! - 请求不合法 → 400;超长 → 413;过载 → 429 + Retry-After
//!
//! 管理端点(`/config`、`/plugins`、`/scripts`、`/records`、`/status`)给管理界面用。
//! 没归到任何插件的请求(`curl` / SDK 直调)按 `User-Agent` 记成客户端库,`?plugin=scripts` 查它们。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::{
    Json, Router,
    extract::{Path as AxumPath, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, get, patch, post},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::cache::Cache;
use crate::config::Config;
use crate::plugins::{Doctor, Plugin as PluginEntry, PluginState, Registry as PluginRegistry};
use crate::records::{
    Attempt as RecordAttempt, Outcome, Quality, Record, Recorder, head_of, wants_head,
};
use crate::registry::{self, Entry, Kind};
use crate::router::{Router as Pipeline, Store, Verdict};
use crate::scripts::{Limits, Scripts};
use crate::semver::Version;

/// 协议版本。**只在破坏性变更时**升:删字段、改语义。加字段、加端点不升。
pub const PROTOCOL: u32 = 1;

/// 启动时的额外上下文:管理端点需要配置文件路径、插件目录、记录器。
#[derive(Clone, Default)]
pub struct AppOptions {
    pub config_path: Option<PathBuf>,
    pub plugins_dir: Option<PathBuf>,
    pub records: Option<Arc<Recorder>>,
    pub records_unavailable: Option<String>,
    /// 持久缓存库路径。只有启动时缓存打开成功才给;`/status` 用它数条目。
    pub cache_path: Option<PathBuf>,
    /// 没给 → PATCH 改了引擎配置也不重建(只用旧引擎)。
    pub engine_factory: Option<EngineFactory>,
    /// 中间件脚本注册表。没给 = 没有脚本功能。
    pub scripts: Option<Arc<Scripts>>,
}

impl Default for Scripts {
    fn default() -> Self {
        Self::new(None, Limits::default())
    }
}

/// 配置 → 引擎链。配置热重载时用它重建引擎,改了 `translator.*` 才真的生效。
pub type EngineFactory = Arc<dyn Fn(&Config) -> Arc<dyn crate::router::Engine> + Send + Sync>;

#[derive(Clone)]
pub struct AppState {
    pub pipeline: Arc<RwLock<Arc<Pipeline>>>,
    /// 正在排队的请求数,上限 = `scheduler.queue_max`。
    pub waiters: Arc<Waiters>,
    pub config_path: Option<PathBuf>,
    pub plugins_dir: Option<PathBuf>,
    pub records: Option<Arc<Recorder>>,
    pub records_unavailable: Option<String>,
    pub cache_path: Option<PathBuf>,
    pub engine_factory: Option<EngineFactory>,
    pub scripts: Arc<Scripts>,
    /// 挂在 `/mcp` 的 MCP 服务(Streamable HTTP);工具经 `base_url` 回环调本进程的管理端点。
    pub(crate) mcp: crate::mcp::HttpMcp,
    pub mcp_url: String,
    started_at: Instant,
}

impl AppState {
    /// 归因 + 启停,只扫一次插件目录。
    /// 没给 `plugin` 就从 `rid` 前缀推断,且只认插件目录里真有清单的名字;推不出留空。
    /// 已登记又被关掉的插件 → `Err`(403 响应):它的请求不翻译。没登记的照旧放行 —— 清单是可选的。
    fn resolve_plugin(&self, explicit: Option<String>, rid: &str) -> Result<String, Response> {
        let registry = self
            .plugins_dir
            .as_deref()
            .and_then(|dir| crate::plugins::Registry::scan(dir).ok());
        let name = crate::router::resolve_plugin(explicit, rid, |n| {
            registry.as_ref().is_some_and(|reg| reg.is_known(n))
        })
        .map_err(bad)?;
        let switched_off = registry
            .as_ref()
            .is_some_and(|reg| reg.is_known(&name) && !reg.is_enabled(&name));
        if switched_off {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "plugin disabled", "plugin": name })),
            )
                .into_response());
        }
        Ok(name)
    }
}

pub fn app_with(
    cfg: Arc<Config>,
    engine: Arc<dyn crate::router::Engine>,
    store: Arc<Store>,
) -> Router {
    app_with_options(cfg, engine, store, AppOptions::default())
}

pub fn app_with_options(
    cfg: Arc<Config>,
    engine: Arc<dyn crate::router::Engine>,
    store: Arc<Store>,
    opts: AppOptions,
) -> Router {
    let queue_max = cfg.scheduler.queue_max.max(0) as usize;
    let scripts = opts.scripts.unwrap_or_default();
    // 网关自己的地址:监听在 0.0.0.0 / :: 这类「任意」地址时,自己连自己也要走回环
    let host = loopback_if_unspecified(&cfg.gateway.host).to_owned();
    let port = cfg.gateway.port;
    let mcp_url = format!("http://{host}:{port}/mcp");
    let mcp = crate::mcp::http_service(format!("http://{host}:{port}"));
    let r = scripts.refresh();
    scripts.log_refresh(&r);
    let state = AppState {
        pipeline: Arc::new(RwLock::new(Arc::new(
            Pipeline::new(cfg, engine, store).with_scripts(scripts.clone()),
        ))),
        waiters: Arc::new(Waiters {
            n: AtomicUsize::new(0),
            max: AtomicUsize::new(queue_max),
        }),
        config_path: opts.config_path,
        plugins_dir: opts.plugins_dir,
        records: opts.records,
        records_unavailable: opts.records_unavailable,
        cache_path: opts.cache_path,
        engine_factory: opts.engine_factory,
        mcp,
        mcp_url,
        scripts,
        started_at: Instant::now(),
    };
    // 路由先装进一个内层 Router。axum 的 MethodRouter 会替多方法路由(如 /config 的
    // GET + PATCH)自动应答 OPTIONS,那样预检到不了外层的 CorsLayer(状态码变成 200)。
    // 把内层 merge 进一个空的外层再挂 CorsLayer,预检就统一由 CorsLayer 应答 204。
    let routes = Router::new()
        .route("/healthz", get(healthz))
        .route("/records/text/{key}", get(records_text))
        .route("/ui", get(ui_html))
        .route("/ui/", get(ui_html))
        .route("/ui.css", get(ui_css))
        .route("/ui.js", get(ui_js))
        .route("/ui.nav.js", get(ui_nav_js))
        .route("/status", get(status))
        .route("/config", get(config_get).patch(config_patch))
        .route("/plugins", get(plugins_get))
        .route("/plugins/{name}", patch(plugins_patch))
        .route("/scripts", get(scripts_get))
        .route("/scripts/{name}", patch(scripts_patch))
        .route("/scripts/{name}/reload", post(scripts_reload))
        .route("/records", get(records_get))
        .route("/records/search", get(records_search))
        .route("/translate", post(translate))
        .route("/translate/batch", post(translate_batch))
        .route("/mcp", any(mcp_handler))
        .route("/engines/discover", get(engines_discover))
        .route("/engines/models", get(engines_models))
        .route("/app", patch(app_patch))
        .with_state(state)
        .fallback(not_found);
    Router::new()
        .merge(routes)
        // 最外层:预检 OPTIONS 由 CorsLayer 自己应答,所有路由都被覆盖。
        // 挂在单条路由的 handler 上是不够的 —— 预检进不了 handler。
        .layer(cors_layer())
}

/// 什么都不做的引擎链:没配模型、关掉免登录。给「还没配好」的空壳用。
fn noop_engines() -> crate::engine::Engines {
    crate::engine::Engines {
        openai: None,
        fallback: None,
        free: None,
    }
}

/// 在浏览器里跑的插件(dsh、Orca / WorkBuddy 的页面脚本)与网关不同源。
///
/// 来源放开到 any:网关只监听本机回环,本来就不对外;而宿主页面的源五花八门
/// (`http://127.0.0.1:<随机端口>`、`file://`、`app://`),逐个枚举迟早漏。
fn cors_layer() -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin(tower_http::cors::Any)
        // 不要把 OPTIONS 列进来:列了,CorsLayer 就把预检当成普通请求放行给路由
        // (状态码变成路由的 200),而不是自己应答 204。
        .allow_methods([
            axum::http::Method::POST,
            axum::http::Method::GET,
            axum::http::Method::PATCH,
        ])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            axum::http::header::IF_NONE_MATCH,
        ])
        // 跨源脚本默认只能读几个基础响应头;ETag 要显式暴露,插件靠它做配置热更新(304)
        .expose_headers([axum::http::header::ETAG])
}

/// 只有 `/healthz` 的空壳:给「还没配好」和契约测试的基线用。
pub fn app() -> Router {
    app_with(
        Arc::new(Config::default()),
        Arc::new(noop_engines()),
        Store::ephemeral(),
    )
}

/// 相对路径的 `cache_path` / `records.dir` / `inject.log.dir` 相对配置文件所在目录解析。
/// `inject.log.dir` 原样经 `/config` 下发给页面注入 daemon,而 daemon 不知道配置文件在哪、只知道自己的工作目录 ——
/// 所以这一项一律变成绝对路径(配置文件本身是相对路径时,按网关的当前目录补全)。
pub fn resolve_relative_paths(cfg: &mut Config, config_path: &Path) {
    let base = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    cfg.translator.cache_path = resolve_against(base, &cfg.translator.cache_path);
    cfg.records.dir = resolve_against(base, &cfg.records.dir);
    let base_abs = match (base.is_absolute(), std::env::current_dir()) {
        (true, _) | (_, Err(_)) => base.to_path_buf(),
        (false, Ok(cwd)) => {
            if base == Path::new(".") {
                cwd
            } else {
                cwd.join(base)
            }
        }
    };
    cfg.inject.log.dir = resolve_against(&base_abs, &cfg.inject.log.dir);
}

fn resolve_against(base: &Path, value: &str) -> String {
    let p = Path::new(value);
    if p.is_absolute() {
        value.to_string()
    } else {
        base.join(p).to_string_lossy().into_owned()
    }
}

// 管理界面编进二进制:发布物就是一个可执行文件,不依赖工作目录。
const UI_HTML: &str = include_str!("../ui/index.html");
const UI_CSS: &str = include_str!("../ui/ui.css");
const UI_JS: &str = include_str!("../ui/ui.js");
const UI_NAV_JS: &str = include_str!("../ui/nav.js");

fn no_store(
    body: &'static str,
    ct: &'static str,
) -> ([(header::HeaderName, &'static str); 2], &'static str) {
    // 升级网关 = 换了界面,不能让浏览器拿着旧版本
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, ct),
        ],
        body,
    )
}
async fn ui_html() -> ([(header::HeaderName, &'static str); 2], &'static str) {
    no_store(UI_HTML, "text/html; charset=utf-8")
}
async fn ui_css() -> ([(header::HeaderName, &'static str); 2], &'static str) {
    no_store(UI_CSS, "text/css; charset=utf-8")
}
async fn ui_js() -> ([(header::HeaderName, &'static str); 2], &'static str) {
    no_store(UI_JS, "text/javascript; charset=utf-8")
}
async fn ui_nav_js() -> ([(header::HeaderName, &'static str); 2], &'static str) {
    no_store(UI_NAV_JS, "text/javascript; charset=utf-8")
}

/// 按缓存键取「原文 → 译文」。记录页和读数卡靠它;记录本身不存内容。
async fn records_text(
    State(state): State<AppState>,
    axum::extract::Path(key): axum::extract::Path<String>,
) -> Response {
    let store = match state.pipeline.try_read() {
        Ok(p) => p.store.clone(),
        Err(_) => return internal("pipeline busy"),
    };
    match store.text(&key) {
        Some((src, zh)) => Json(json!({ "src": src, "zh": zh })).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "not in cache" })),
        )
            .into_response(),
    }
}

async fn healthz() -> (
    [(header::HeaderName, &'static str); 1],
    Json<serde_json::Value>,
) {
    // 插件靠这个端点判断网关在不在、版本对不对 —— 绝不能被中间层缓存
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true, "protocol": PROTOCOL, "version": env!("CARGO_PKG_VERSION") })),
    )
}

async fn not_found() -> (StatusCode, Json<serde_json::Value>) {
    // 插件解析错误靠 JSON —— 默认的空 body 404 让插件只能靠状态码猜
    (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" })))
}

#[derive(Deserialize)]
struct TranslateBody {
    /// 可选。不给就从 `rid` 前缀推断(见 [`crate::router::resolve_plugin`])。
    #[serde(default)]
    plugin: Option<String>,
    text: String,
    #[serde(default)]
    rid: Option<String>,
}

#[derive(Deserialize)]
struct BatchBody {
    #[serde(default)]
    plugin: Option<String>,
    texts: Vec<String>,
    #[serde(default)]
    rids: Option<Vec<String>>,
}

fn bad(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg.into() })),
    )
        .into_response()
}

fn internal(msg: impl Into<String>) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": msg.into() })),
    )
        .into_response()
}

fn verdict_json(v: &Verdict, rid: &str) -> serde_json::Value {
    let mut o = json!({ "rid": rid, "zh": v.zh, "cached": v.cached });
    if let Some(s) = &v.skip {
        o["skip"] = json!(s.as_str());
    }
    if let Some(m) = &v.miss {
        o["miss"] = json!(m);
    }
    if let Some(e) = &v.engine {
        o["engine"] = json!(e);
        o["ms"] = json!(v.ms);
        o["attempts"] = json!(v.attempts);
    }
    o
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 请求归到的客户端库:没归到任何插件的请求才归(curl / Python / SDK 直调 HTTP API)。
fn client_of(plugin: &str, headers: &HeaderMap) -> Option<String> {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok());
    plugin.is_empty().then(|| crate::scripts::client_of(ua))
}

/// 每次翻译(成功 / 跳过 / 失败)写一条记录。写失败只记日志。
/// `translate_code`:这次请求路由层用的遮罩模式,决定记录里缓存键的算法(见 `router::text_cache_key`)。
/// `text` 是适配器发来的原文(`src_head` 用它);缓存键按脚本改写后真正译的文本算(`v.text_used`)。
fn record_translation(
    state: &AppState,
    plugin: &str,
    rid: &str,
    text: &str,
    v: &Verdict,
    translate_code: bool,
    client: Option<String>,
) {
    let Some(recorder) = &state.records else {
        return;
    };
    let translated = v.text_used.as_deref().unwrap_or(text);
    let engine = v.engine.clone().unwrap_or_else(|| {
        if v.cached {
            "cache".into()
        } else {
            "none".into()
        }
    });
    let mut record = Record {
        ts: now_ts(),
        rid: rid.to_owned(),
        plugin: plugin.to_owned(),
        engine,
        ms: v.ms,
        cached: v.cached,
        chars: translated.chars().count(),
        quality: Quality {
            placeholders_ok: true,
            refusal: false,
            changed: v
                .zh
                .as_deref()
                .map(|zh| zh.trim() != text.trim())
                .unwrap_or(false),
        },
        attempts: v
            .attempts
            .iter()
            .map(|a| RecordAttempt {
                engine: a.engine.clone(),
                ms: a.ms,
                result: a.result.clone(),
            })
            .collect(),
        // 和路由层同一个算法(router.rs 里缓存查的就是这个键),界面拿它去缓存库取原文 / 译文
        cache_key: v
            .zh
            .as_ref()
            .map(|_| crate::router::text_cache_key(translate_code, translated)),
        outcome: if let Some(r) = &v.skip {
            Outcome::Skip(r.as_str().to_owned())
        } else if let Some(m) = &v.miss {
            Outcome::Miss(m.clone())
        } else {
            Outcome::Ok
        },
        src_head: None,
        scripts: v.scripts.clone(),
        client,
    };
    let outcome = record.outcome.clone();
    record.src_head = wants_head(&outcome).then(|| head_of(text).to_owned());
    if let Err(e) = recorder.write(&record) {
        tracing::warn!("failed to write translation record: {e}");
    }
}

/// 背压:并发有位置就直接进;满了看队列 —— 队列也满就 429,否则排队等。
/// 「队列长度」= 正在等并发许可的请求数,由 [`Waiters`] 数。
async fn admit(
    state: &AppState,
) -> Result<(tokio::sync::OwnedSemaphorePermit, Arc<Pipeline>), Response> {
    let pipeline = state.pipeline.read().await.clone();
    // 快路径:并发许可直接有
    if let Some(p) = pipeline.try_acquire() {
        return Ok((p, pipeline));
    }
    // 慢路径:排队。队列满了拒绝。guard 在拿到许可后立刻释放(不跨 await 持有)。
    let Some(guard) = state.waiters.enter() else {
        return Err(too_many());
    };
    let permit = pipeline.acquire().await;
    drop(guard);
    Ok((permit, pipeline))
}

/// 等待者计数:进队列 +1,出队列 -1。超过上限就拒绝。
pub struct Waiters {
    n: AtomicUsize,
    max: AtomicUsize,
}

pub struct WaiterGuard<'a>(&'a Waiters);

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.0.n.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Waiters {
    pub fn enter(&self) -> Option<WaiterGuard<'_>> {
        let max = self.max.load(Ordering::SeqCst);
        let prev = self.n.fetch_add(1, Ordering::SeqCst);
        (prev < max).then(|| WaiterGuard(self))
    }
}

fn too_many() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, "1")],
        Json(json!({ "error": "overloaded" })),
    )
        .into_response()
}

async fn translate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<TranslateBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return bad("invalid JSON body");
    };
    if body.text.trim().is_empty() {
        return bad("text is required");
    };
    let (_permit, pipeline) = match admit(&state).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let rid = body.rid.filter(|r| !r.is_empty()).map(|mut r| {
        r.truncate(64);
        r
    });
    let rid = rid.unwrap_or_else(|| format!("gw-{}", crate::router::next_rid()));
    let plugin = match state.resolve_plugin(body.plugin, &rid) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let client = client_of(&plugin, &headers);
    let v = pipeline.translate(&body.text, &rid, &plugin).await;
    let translate_code = pipeline.cfg.display.translate_code;
    record_translation(
        &state,
        &plugin,
        &rid,
        &body.text,
        &v,
        translate_code,
        client,
    );
    if v.skip.as_ref() == Some(&crate::policy::SkipReason::TooLong) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "text too long" })),
        )
            .into_response();
    }
    Json(verdict_json(&v, &rid)).into_response()
}

async fn translate_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<BatchBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return bad("invalid JSON body");
    };
    if let Some(rids) = &body.rids
        && rids.len() != body.texts.len()
    {
        return bad("rids must match texts in length");
    }
    let texts = body.texts;
    let rids: Vec<String> = body.rids.unwrap_or_else(|| {
        (0..texts.len())
            .map(|_| format!("gw-{}", crate::router::next_rid()))
            .collect()
    });
    // 归因按第一条的 rid 解析:一次批量请求来自同一个插件
    let first_rid = rids.first().map(String::as_str).unwrap_or("");
    let plugin = match state.resolve_plugin(body.plugin, first_rid) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let pipeline = state.pipeline.read().await.clone();
    // 并发处理,保持顺序
    let client = client_of(&plugin, &headers);
    let mut handles = Vec::with_capacity(texts.len());
    for (text, rid) in texts.into_iter().zip(rids.iter().cloned()) {
        let p = pipeline.clone();
        let plugin = plugin.clone();
        handles.push(tokio::spawn(async move {
            let v = p.translate(&text, &rid, &plugin).await;
            (v, text)
        }));
    }
    let mut items = Vec::with_capacity(handles.len());
    for (h, rid) in handles.into_iter().zip(rids) {
        let (v, text) = h
            .await
            .unwrap_or_else(|_| (Verdict::internal_error(), String::new()));
        let translate_code = pipeline.cfg.display.translate_code;
        record_translation(
            &state,
            &plugin,
            &rid,
            &text,
            &v,
            translate_code,
            client.clone(),
        );
        items.push(verdict_json(&v, &rid));
    }
    Json(json!({ "items": items })).into_response()
}

// ===== 管理端点:/config =====

fn config_version(cfg: &Config) -> Result<String, Response> {
    let bytes = serde_json::to_vec(cfg).map_err(|e| internal(format!("serialize config: {e}")))?;
    let digest = Sha256::digest(&bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out.truncate(16);
    Ok(out)
}

fn masked_config(cfg: &Config) -> Result<Value, Response> {
    let mut v =
        serde_json::to_value(cfg).map_err(|e| internal(format!("serialize config: {e}")))?;
    for e in registry::entries() {
        if e.secret
            && let Some(slot) = v.pointer_mut(&e.pointer)
        {
            *slot = json!("***");
        }
    }
    Ok(v)
}

/// 注册表转 JSON。`Kind::Choice(Vec<_>)` 是 serde 内部标签新类型变体,serde_json 拒绝序列化,
/// 所以在这里逐字段拼;形状与其它变体一致,选项放在 `options`。
fn registry_json() -> Value {
    let reg = registry::registry();
    let entries: Vec<Value> = reg
        .entries
        .iter()
        .map(|ev| {
            let e = &ev.entry;
            let kind = match &e.kind {
                Kind::Bool => json!({ "kind": "bool" }),
                Kind::Number { min, max, step } => json!({ "kind": "number", "min": min, "max": max, "step": step }),
                Kind::Choice(opts) => json!({
                    "kind": "choice",
                    "options": opts.iter().map(|o| json!({ "value": o.value, "label": o.label })).collect::<Vec<_>>(),
                }),
                Kind::Text => json!({ "kind": "text" }),
                Kind::List => json!({ "kind": "list" }),
                Kind::FileOnly => json!({ "kind": "file-only" }),
            };
            json!({
                "key": e.key,
                "pointer": e.pointer,
                "group": e.group,
                "label": e.label,
                "help": e.help,
                "secret": e.secret,
                "control": ev.control,
                "kind": kind,
            })
        })
        .collect();
    json!({ "entries": entries, "groups": reg.groups })
}

fn config_payload(cfg: &Config) -> Result<(String, Value), Response> {
    let version = config_version(cfg)?;
    let masked = masked_config(cfg)?;
    Ok((
        version.clone(),
        json!({
            "config": masked,
            "registry": registry_json(),
            "version": version,
            // 插件契约:八个宿主插件只读下面三个块(snake_case),不读 registry。
            "policy": cfg.policy,
            "display": cfg.display,
            "links": cfg.links,
            "inject": cfg.inject,
        }),
    ))
}

fn etag_header(version: &str) -> (header::HeaderName, String) {
    (header::ETAG, format!("\"{version}\""))
}

async fn config_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let cfg = { state.pipeline.read().await.cfg.clone() };
    let (version, body) = match config_payload(&cfg) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = inm.trim();
        let candidate = trimmed
            .strip_prefix("W/")
            .unwrap_or(trimmed)
            .trim_matches('"');
        if candidate == version || trimmed == "*" {
            return (StatusCode::NOT_MODIFIED, [etag_header(&version)]).into_response();
        }
    }
    ([etag_header(&version)], Json(body)).into_response()
}

#[derive(Deserialize)]
struct ConfigPatchBody {
    set: Map<String, Value>,
}

fn validate_value(entry: &Entry, value: &Value) -> Result<String, String> {
    let key = &entry.key;
    match &entry.kind {
        Kind::Bool => match value.as_bool() {
            Some(b) => Ok(b.to_string()),
            None => Err(format!("{key}: expected boolean")),
        },
        Kind::Number { min, max, .. } => {
            let Some(n) = value.as_f64() else {
                return Err(format!("{key}: expected number"));
            };
            if !n.is_finite() || n < *min || n > *max {
                return Err(format!("{key}: expected number in [{min}, {max}], got {n}"));
            }
            if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
                Ok(format!("{}", n as i64))
            } else {
                Ok(format!("{n}"))
            }
        }
        Kind::Choice(opts) => {
            let expected = opts
                .iter()
                .map(|o| o.value.as_str())
                .collect::<Vec<_>>()
                .join(" | ");
            let Some(s) = value.as_str() else {
                return Err(format!("{key}: expected one of {expected}"));
            };
            if !opts.iter().any(|o| o.value == s) {
                return Err(format!("{key}: expected one of {expected}, got {s:?}"));
            }
            serde_json::to_string(s).map_err(|e| format!("{key}: {e}"))
        }
        Kind::Text => match value.as_str() {
            Some(s) => serde_json::to_string(s).map_err(|e| format!("{key}: {e}")),
            None => Err(format!("{key}: expected string")),
        },
        Kind::List => {
            // 界面上是逗号分隔的输入框;也接受数组。去空白、去空项、去重,保持顺序。
            let raw: Vec<String> = match value {
                Value::String(s) => s.split(',').map(str::to_owned).collect(),
                Value::Array(items) => items
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| format!("{key}: expected a list of names"))
                    })
                    .collect::<Result<_, _>>()?,
                _ => return Err(format!("{key}: expected a comma-separated list")),
            };
            let mut names: Vec<String> = Vec::new();
            for name in raw {
                let name = name.trim();
                if !name.is_empty() && !names.iter().any(|n| n == name) {
                    names.push(name.to_owned());
                }
            }
            serde_json::to_string(&names).map_err(|e| format!("{key}: {e}"))
        }
        Kind::FileOnly => Err(format!(
            "{key}: edit this one in the config file ({})",
            entry.help
        )),
    }
}

/// 按行改写:只替换目标键的值,保留缩进、行尾逗号、行尾注释和其他所有行。
fn rewrite_config_lines(text: &str, updates: &[(String, String)]) -> Result<String, String> {
    let mut out = String::with_capacity(text.len() + 64);
    let mut stack: Vec<String> = Vec::new();
    let mut written: BTreeSet<String> = BTreeSet::new();
    for raw in text.split_inclusive('\n') {
        let (line, newline) = match raw.strip_suffix('\n') {
            Some(l) => {
                if let Some(l) = l.strip_suffix('\r') {
                    (l, "\r\n")
                } else {
                    (l, "\n")
                }
            }
            None => (raw, ""),
        };
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            out.push_str(raw);
            continue;
        }
        if trimmed.starts_with('}') {
            stack.pop();
            out.push_str(raw);
            continue;
        }
        let Some(colon) = find_key_colon(trimmed) else {
            out.push_str(raw);
            continue;
        };
        let key = parse_key(&trimmed[..colon]);
        let rest = &trimmed[colon + 1..];
        let rest_trim = rest.trim_start();
        if rest_trim.starts_with('{') {
            stack.push(key);
            out.push_str(raw);
            continue;
        }
        let pointer = format!("/{}/{}", stack.join("/"), key);
        if let Some((_, new_value)) = updates.iter().find(|(p, _)| *p == pointer) {
            let indent_len = line.len() - trimmed.len();
            let ws = rest.len() - rest_trim.len();
            let value_start = indent_len + colon + 1 + ws;
            let value_end = find_value_end(line, value_start);
            out.push_str(&line[..value_start]);
            out.push_str(new_value);
            out.push_str(&line[value_end..]);
            out.push_str(newline);
            written.insert(pointer.clone());
        } else {
            out.push_str(raw);
        }
    }
    let missing: Vec<(String, String)> = updates
        .iter()
        .filter(|(p, _)| !written.contains(p))
        .cloned()
        .collect();
    if missing.is_empty() {
        return Ok(out);
    }
    // 文件里没有的键:加进对应的段(段不存在就建)。用户手写最小配置时,界面上别的开关不能是摆设。
    insert_missing(&out, &missing)
}

/// 把文件里没有的键加进配置文本。同一个段的键放一起;嵌套段逐层建。
fn insert_missing(text: &str, missing: &[(String, String)]) -> Result<String, String> {
    let mut by_section: BTreeMap<Vec<String>, Vec<(String, String)>> = BTreeMap::new();
    for (ptr, val) in missing {
        let parts: Vec<String> = ptr
            .trim_start_matches('/')
            .split('/')
            .map(str::to_owned)
            .collect();
        if parts.len() < 2 {
            return Err(format!("bad pointer {ptr:?}"));
        }
        let key = parts[parts.len() - 1].clone();
        by_section
            .entry(parts[..parts.len() - 1].to_vec())
            .or_default()
            .push((key, val.clone()));
    }
    let mut out = text.to_owned();
    for (section, kvs) in by_section {
        // 段(以及它的每一层父段)不存在就建。缩进 = 深度 × 2;根对象的子段深度是 1。
        for depth in 1..=section.len() {
            if !section_exists(&out, &section[..depth]) {
                let ind = "  ".repeat(depth);
                // 新建的段后面要带逗号:它和后面的键之间需要分隔
                let block = format!("\n{ind}{}: {{\n{ind}}},\n", section[depth - 1]);
                out = insert_before_close(&out, &section[..depth - 1], &block)?;
            }
        }
        let ind = "  ".repeat(section.len() + 1);
        let block: String = kvs
            .iter()
            .map(|(k, v)| format!("{ind}{k}: {v},\n"))
            .collect();
        out = insert_before_close(&out, &section, &block)?;
    }
    Ok(out)
}

/// 把 `block` 插在 `path` 段的闭合 `}` 之前。`path` 为空 = 根对象。
///
/// 一行一行数花括号的收支:`key: {` 开一段,`}` 关一段,`key: { … },` 这种单行写法开又关。
/// 只认结构,跳过注释和字符串里的花括号。
fn insert_before_close(text: &str, path: &[String], block: &str) -> Result<String, String> {
    let mut stack: Vec<String> = Vec::new();
    let mut off = 0usize;
    for raw in text.split_inclusive('\n') {
        if close_offset_for(raw, &mut stack, path).is_some() {
            // 插在这一整行之前(不是 `}` 字符之前):`}` 可能和别的键在同一行,接在后面会挤成一行
            let mut out = String::with_capacity(text.len() + block.len());
            out.push_str(&text[..off]);
            out.push_str(block);
            out.push_str(&text[off..]);
            return Ok(out);
        }
        off += raw.len();
    }
    // 多数是紧凑写法( 全在一行):没法可靠地往段里插行。不假装支持 —— 给出出路。
    Err("config file has no line for this key and is written too compactly to add one; run `tcn-gateway --write-defaults <new-file>`, copy your values over, and restart".into())
}

/// 扫一行,更新 `stack`。如果这一行里有「关闭 `path` 段的那个 `}`」,返回它在行内的字节偏移。
fn close_offset_for(line: &str, stack: &mut Vec<String>, path: &[String]) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut in_str: Option<u8> = None;
    let mut pending_key: Option<String> = None; // 刚看到 `key:`,等它后面的 `{`
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_str = None;
            }
        } else if b == b'"' || b == b'\'' {
            in_str = Some(b);
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            break; // 行注释,后面不算
        } else if b == b'{' {
            // 根对象是裸 `{`,没有键名 → 栈底永远是 ""。所以「开着的是 path 段」= stack[1..] == path
            stack.push(pending_key.take().unwrap_or_default());
        } else if b == b'}' {
            if stack.len() == path.len() + 1 && stack[1..] == *path {
                return Some(i);
            }
            stack.pop();
        } else if b == b':' && pending_key.is_none() && stack.len() <= path.len() {
            // 只在可能相关的层记键名;键名本身由上面的 `{` 消费
            let start = bytes[..i]
                .iter()
                .rposition(|c| {
                    !(c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-' || *c == b'$')
                })
                .map(|p| p + 1)
                .unwrap_or(0);
            pending_key = Some(line[start..i].trim().trim_matches('"').to_owned());
        }
        i += 1;
    }
    None
}

/// 段在不在。
fn section_exists(text: &str, path: &[String]) -> bool {
    let mut stack = Vec::new();
    text.split_inclusive('\n')
        .any(|l| close_offset_for(l, &mut stack, path).is_some())
}

fn find_key_colon(trimmed: &str) -> Option<usize> {
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(q) => {
                if c == b'\\' {
                    i += 2;
                    continue;
                }
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c == b'"' || c == b'\'' {
                    quote = Some(c);
                } else if c == b':' {
                    return Some(i);
                } else if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    return None;
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_key(raw: &str) -> String {
    let k = raw.trim();
    let k = k
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(k);
    let k = k
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(k);
    k.to_string()
}

fn find_value_end(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return i;
    }
    if bytes[i] == b'"' || bytes[i] == b'\'' {
        let quote = bytes[i];
        i += 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == quote {
                i += 1;
                break;
            }
            i += 1;
        }
        return i.min(line.len());
    }
    let mut end = i;
    while end < bytes.len() {
        if bytes[end] == b',' {
            break;
        }
        if bytes[end] == b'/' && end + 1 < bytes.len() && bytes[end + 1] == b'/' {
            break;
        }
        end += 1;
    }
    while end > i && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end
}

async fn config_patch(
    State(state): State<AppState>,
    body: Result<Json<ConfigPatchBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return bad("invalid JSON body");
    };
    let entries = registry::entries();
    let unknown: Vec<&str> = body
        .set
        .keys()
        .filter(|k| !entries.iter().any(|e| &e.key == *k))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return bad(format!("unknown config keys: {}", unknown.join(", ")));
    }
    let mut updates: Vec<(String, String)> = Vec::new();
    for (key, value) in &body.set {
        let Some(entry) = entries.iter().find(|e| &e.key == key) else {
            continue;
        };
        if entry.secret && value.as_str() == Some("***") {
            continue;
        }
        match validate_value(entry, value) {
            Ok(serialized) => updates.push((entry.pointer.clone(), serialized)),
            Err(msg) => return bad(msg),
        }
    }

    let Some(path) = state.config_path.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "config path not configured" })),
        )
            .into_response();
    };
    if !path.is_file() {
        return bad("config file not found");
    }
    if updates.is_empty() {
        let cfg = { state.pipeline.read().await.cfg.clone() };
        return match config_payload(&cfg) {
            Ok((version, body)) => ([etag_header(&version)], Json(body)).into_response(),
            Err(r) => r,
        };
    }

    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return internal(format!("read config file: {e}")),
    };
    let new_text = match rewrite_config_lines(&text, &updates) {
        Ok(t) => t,
        Err(e) => return bad(e),
    };
    // 写盘前先确认改完还能解析(类型不匹配之类)
    if let Err(e) = json5::from_str::<Config>(&new_text) {
        return bad(format!("invalid config value: {e}"));
    }
    if let Err(e) = std::fs::write(&path, &new_text) {
        return internal(format!("write config file: {e}"));
    }

    let mut new_cfg = match crate::config::load(&path) {
        Ok(c) => c,
        Err(e) => return internal(format!("reload config: {e}")),
    };
    resolve_relative_paths(&mut new_cfg, &path);
    let new_cfg = Arc::new(new_cfg);
    state.waiters.max.store(
        new_cfg.scheduler.queue_max.max(0) as usize,
        Ordering::SeqCst,
    );
    {
        let old = state.pipeline.read().await.clone();
        // 改了引擎配置(translator.*)才重建引擎;只改策略 / 显示不碰它
        let engine_changed = crate::engine::config_changes_engines(&old.cfg, &new_cfg);
        let engine = match (engine_changed, state.engine_factory.as_ref()) {
            (true, Some(factory)) => factory(&new_cfg),
            _ => old.engine.clone(),
        };
        let pipeline = Arc::new(
            Pipeline::new(new_cfg.clone(), engine, old.store.clone())
                .with_scripts(old.scripts.clone()),
        );
        *state.pipeline.write().await = pipeline;
    }
    match config_payload(&new_cfg) {
        Ok((version, body)) => ([etag_header(&version)], Json(body)).into_response(),
        Err(r) => r,
    }
}

// ===== 管理端点:/plugins =====

fn gateway_version() -> Result<Version, Response> {
    crate::semver::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|e| internal(format!("bad gateway version: {e}")))
}

fn plugin_json(p: &PluginEntry, reg: &PluginRegistry, gw: &Version) -> Value {
    let enabled = reg.is_enabled(p.name());
    let (state, problem) = match p.check(enabled, gw, PROTOCOL) {
        PluginState::Ready => ("ready", None),
        PluginState::Disabled => ("disabled", None),
        PluginState::Incompatible(m) => ("incompatible", Some(m)),
        PluginState::Invalid(m) => ("invalid", Some(m)),
    };
    let m = p.manifest();
    json!({
        "name": p.name(),
        "dir": p.dir_name(),
        "version": m.map(|m| m.version.to_string()),
        "host": m.map(|m| m.host.clone()),
        "engine": m.map(|m| m.engine.to_string()),
        "protocol": m.map(|m| m.protocol),
        "translate_mode": m.map(|m| m.translate.mode.as_str()),
        "state": state,
        "problem": problem,
        "enabled": enabled,
    })
}

fn plugins_json(reg: &PluginRegistry) -> Result<Value, Response> {
    let gw = gateway_version()?;
    let doctor = Doctor::of(reg, &gw, PROTOCOL);
    let plugins: Vec<Value> = reg
        .plugins()
        .iter()
        .map(|p| plugin_json(p, reg, &gw))
        .collect();
    Ok(json!({
        "gateway": { "version": env!("CARGO_PKG_VERSION"), "protocol": PROTOCOL },
        "plugins": plugins,
        "doctor": {
            "ready": doctor.ready,
            "incompatible": doctor.incompatible,
            "invalid": doctor.invalid,
            "disabled": doctor.disabled,
            "all_good": doctor.all_good(),
        },
    }))
}

async fn plugins_get(State(state): State<AppState>) -> Response {
    let Some(dir) = &state.plugins_dir else {
        return Json(json!({
            "gateway": { "version": env!("CARGO_PKG_VERSION"), "protocol": PROTOCOL },
            "plugins": [],
            "doctor": { "ready": 0, "incompatible": 0, "invalid": 0, "disabled": 0, "all_good": true },
        }))
        .into_response();
    };
    let reg = match PluginRegistry::scan(dir) {
        Ok(r) => r,
        Err(e) => return internal(format!("scan plugins: {e}")),
    };
    match plugins_json(&reg) {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct PluginPatchBody {
    enabled: bool,
}

async fn plugins_patch(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    body: Result<Json<PluginPatchBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return bad("invalid JSON body");
    };
    let Some(dir) = &state.plugins_dir else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "plugins dir not configured" })),
        )
            .into_response();
    };
    let mut reg = match PluginRegistry::scan(dir) {
        Ok(r) => r,
        Err(e) => return internal(format!("scan plugins: {e}")),
    };
    if !reg.plugins().iter().any(|p| p.name() == name) {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("unknown plugin {name:?}") })),
        )
            .into_response();
    }
    if let Err(e) = reg.set_enabled(&name, body.enabled) {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": e }))).into_response();
    }
    if let Err(e) = reg.save_state() {
        return internal(format!("save plugin state: {e}"));
    }
    let gw = match gateway_version() {
        Ok(v) => v,
        Err(r) => return r,
    };
    match reg.plugins().iter().find(|p| p.name() == name) {
        Some(p) => Json(plugin_json(p, &reg, &gw)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("unknown plugin {name:?}") })),
        )
            .into_response(),
    }
}

// ===== 管理端点:/scripts =====

/// 中间件脚本列表。每次先重扫一遍(轮询器之外再多一次机会:文件刚改、界面就来刷新)。
async fn scripts_get(State(state): State<AppState>) -> Response {
    let r = state.scripts.refresh();
    state.scripts.log_refresh(&r);
    Json(json!({
        "dir": state.scripts.dir().map(|d| d.display().to_string()),
        "limits": {
            "timeout_ms": state.scripts.limits().timeout_ms,
            "memory_mb": state.scripts.limits().memory_mb,
        },
        "scripts": state.scripts.entries(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ScriptPatchBody {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
}

fn script_json(state: &AppState, name: &str) -> Option<Value> {
    serde_json::to_value(
        state
            .scripts
            .entries()
            .into_iter()
            .find(|e| e.name == name)?,
    )
    .ok()
}

/// 改了启停 / 选项后:状态落盘 → 重扫(重新打开的脚本在这里载入)→ 日志。
fn scripts_after_change(state: &AppState) {
    let r = state.scripts.refresh();
    state.scripts.log_refresh(&r);
}

async fn scripts_patch(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    body: Result<Json<ScriptPatchBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return bad("invalid JSON body");
    };
    if body.enabled.is_none() && body.options.is_none() {
        return bad("expected \"enabled\" or \"options\"");
    }
    match state.scripts.set_state(&name, body.enabled, body.options) {
        Ok(()) => {}
        Err(_) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("unknown script {name:?}") })),
            )
                .into_response();
        }
    }
    scripts_after_change(&state);
    match script_json(&state, &name) {
        Some(v) => Json(json!({ "script": v })).into_response(),
        None => not_found().await.into_response(),
    }
}

async fn scripts_reload(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if state.scripts.reload(&name).is_err() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("unknown script {name:?}") })),
        )
            .into_response();
    }
    tracing::info!(target: "script", event = "script.reloaded", name = %name, "script reloaded");
    match script_json(&state, &name) {
        Some(v) => Json(json!({ "script": v })).into_response(),
        None => not_found().await.into_response(),
    }
}

// ===== 管理端点:/records =====

#[derive(Deserialize, Default)]
struct RecordsQuery {
    plugin: Option<String>,
    limit: Option<String>,
    /// `with_text=1`:每条附上原文和译文(从缓存库取)。记录本身不存内容。
    #[serde(default)]
    with_text: Option<String>,
}

#[derive(Deserialize, Default)]
struct SearchQuery {
    q: Option<String>,
    limit: Option<String>,
}

fn parse_limit(raw: Option<&str>, default: usize, max: usize) -> Result<usize, String> {
    match raw {
        None | Some("") => Ok(default),
        Some(s) => s
            .parse::<usize>()
            .map(|n| n.min(max))
            .map_err(|_| format!("invalid limit {s:?}")),
    }
}

/// 当前配置的引擎链(不含密钥):每档配了什么模型、在哪,没配的档 `configured: false`。
/// 概览页把它和 `engines` 的统计并排画;MCP 的 `tcn_status` 也原样给 agent 看。
fn chain_json(t: &crate::config::Translator) -> Value {
    let configured = |base_url: &str| !base_url.trim().is_empty();
    json!([
        { "engine": "openai",   "configured": configured(&t.base_url),         "model": t.model,         "base_url": t.base_url },
        { "engine": "fallback", "configured": configured(&t.fallback.base_url), "model": t.fallback.model, "base_url": t.fallback.base_url },
        { "engine": "free",     "configured": t.free,                           "model": "",               "base_url": "" },
    ])
}

/// 记录转 JSON。`client` / `scripts` 老记录没有,补上契约里的空值(`null` / `[]`),界面不用判字段在不在。
fn record_json(r: &Record) -> Value {
    let mut v = serde_json::to_value(r).unwrap_or(Value::Null);
    if v.get("client").is_none() {
        v["client"] = Value::Null;
    }
    if v.get("scripts").is_none() {
        v["scripts"] = json!([]);
    }
    v
}

fn records_unavailable_reason(state: &AppState) -> String {
    state
        .records_unavailable
        .clone()
        .unwrap_or_else(|| "records not available".to_string())
}

async fn records_get(State(state): State<AppState>, Query(q): Query<RecordsQuery>) -> Response {
    let Some(recorder) = &state.records else {
        return Json(json!({
            "records": [],
            "total": 0,
            "by_plugin": {},
            "by_client": [],
            "unavailable": records_unavailable_reason(&state),
        }))
        .into_response();
    };
    let limit = match parse_limit(q.limit.as_deref(), 50, 500) {
        Ok(n) => n,
        Err(e) => return bad(e),
    };
    // `plugin=scripts` 选的是没归到任何插件、按客户端库记的请求
    let plugin = q.plugin.as_deref().filter(|p| !p.is_empty());
    let scripts_only = plugin == Some("scripts");
    let by_plugin = match recorder.by_plugin() {
        Ok(m) => m,
        Err(e) => {
            return Json(json!({
                "records": [],
                "total": 0,
                "by_plugin": {},
                "by_client": [],
                "unavailable": format!("read records: {e}"),
            }))
            .into_response();
        }
    };
    let by_client: Vec<Value> = recorder
        .by_client()
        .unwrap_or_default()
        .into_iter()
        .map(|(name, requests)| json!({ "name": name, "requests": requests }))
        .collect();
    let total: u64 = if scripts_only {
        by_client
            .iter()
            .map(|c| c["requests"].as_u64().unwrap_or(0))
            .sum()
    } else {
        match plugin {
            Some(p) => by_plugin.get(p).copied().unwrap_or(0),
            None => by_plugin.values().sum(),
        }
    };
    let matches = |r: &Record| match plugin {
        Some("scripts") => r.client.is_some(),
        Some(p) => r.plugin == p,
        None => true,
    };
    let records: Vec<Record> = if total == 0 || limit == 0 {
        Vec::new()
    } else {
        match recorder.search("", usize::MAX) {
            Ok(all) => all.into_iter().filter(|r| matches(r)).take(limit).collect(),
            Err(e) => {
                return Json(json!({
                    "records": [],
                    "total": 0,
                    "by_plugin": {},
                    "by_client": [],
                    "unavailable": format!("read records: {e}"),
                }))
                .into_response();
            }
        }
    };
    let wants_text = matches!(q.with_text.as_deref(), Some("1") | Some("true"));
    let rows: Vec<Value> = if wants_text {
        let store = state.pipeline.try_read().map(|p| p.store.clone()).ok();
        records
            .into_iter()
            .map(|r| {
                let mut v = record_json(&r);
                let text = r
                    .cache_key
                    .as_deref()
                    .and_then(|k| store.as_ref().and_then(|s| s.text(k)));
                if let Some((src, zh)) = text {
                    v["src"] = json!(src);
                    v["zh"] = json!(zh);
                } else if let Some(h) = &r.src_head {
                    v["src"] = json!(h);
                }
                v
            })
            .collect()
    } else {
        records.iter().map(record_json).collect()
    };
    Json(json!({ "records": rows, "total": total, "by_plugin": by_plugin, "by_client": by_client }))
        .into_response()
}

async fn records_search(State(state): State<AppState>, Query(q): Query<SearchQuery>) -> Response {
    let query = q.q.as_deref().unwrap_or("").trim();
    if query.is_empty() {
        return bad("q is required");
    }
    let limit = match parse_limit(q.limit.as_deref(), 20, 500) {
        Ok(n) => n,
        Err(e) => return bad(e),
    };
    let Some(recorder) = &state.records else {
        return Json(json!({ "hits": [], "unavailable": records_unavailable_reason(&state) }))
            .into_response();
    };
    // 记录里不存原文和译文(契约),所以「按原文 / 译文搜」要先查缓存库,拿到键再反查记录。
    // 元数据(插件 / 引擎 / rid)照常在记录里搜。两条路取并集。
    let store = state.pipeline.try_read().map(|p| p.store.clone()).ok();
    let keys: std::collections::BTreeSet<String> = store
        .as_ref()
        .map(|s| s.search_keys(query, limit.max(64)).into_iter().collect())
        .unwrap_or_default();
    match recorder.search("", usize::MAX) {
        Ok(all) => {
            let needle = query.to_lowercase();
            let mut hits: Vec<Value> = all
                .into_iter()
                .filter(|r| {
                    let meta = [&r.rid, &r.plugin, &r.engine]
                        .iter()
                        .any(|f| f.to_lowercase().contains(&needle));
                    let in_cache = r.cache_key.as_deref().is_some_and(|k| keys.contains(k));
                    let head = r
                        .src_head
                        .as_deref()
                        .is_some_and(|h| h.to_lowercase().contains(&needle));
                    meta || in_cache || head
                })
                .take(limit)
                .map(|r| {
                    let mut v = record_json(&r);
                    if let Some((src, zh)) = r
                        .cache_key
                        .as_deref()
                        .and_then(|k| store.as_ref().and_then(|s| s.text(k)))
                    {
                        v["src"] = json!(src);
                        v["zh"] = json!(zh);
                    } else if let Some(h) = &r.src_head {
                        v["src"] = json!(h);
                    }
                    v
                })
                .collect();
            hits.reverse(); // 新的在前
            Json(json!({ "hits": hits })).into_response()
        }
        Err(e) => {
            Json(json!({ "hits": [], "unavailable": format!("read records: {e}") })).into_response()
        }
    }
}

// ===== 管理端点:/status =====

async fn status(State(state): State<AppState>) -> Response {
    let cfg = { state.pipeline.read().await.cfg.clone() };
    let version = match config_version(&cfg) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let config_path = state.config_path.as_ref().map(|p| p.display().to_string());
    // 概览页首屏要的:最近 100 条的统计 + 最近一条。记录不可用时是空的。
    let (overview, last) = match &state.records {
        Some(r) => {
            let s = r.stats(100).unwrap_or_default();
            let total = s.total;
            // 「脚本」类:同一个最近 100 条窗口里按客户端库记的请求
            let recent: Vec<Record> = r.recent(100).unwrap_or_default();
            // 引擎链:同一个窗口里每一档的 ok / 失败 / 中位耗时
            let engines = crate::records::engine_stats_of(&recent);
            let script_requests: Vec<Value> = crate::records::by_client_of(&recent)
                .into_iter()
                .map(|(name, requests)| json!({ "name": name, "requests": requests }))
                .collect();
            let last = r.recent(1).ok().and_then(|v| v.into_iter().next()).map(|rec| {
                let (src, zh) = rec.cache_key.as_deref().and_then(|k| state.pipeline.try_read().ok().and_then(|p| p.store.text(k))).map(|(s, z)| (json!(s), json!(z))).unwrap_or((Value::Null, Value::Null));
                // 译出来的:原文和译文从缓存库取。跳过 / 失败的:只有记录里那一小段原文。
                let src = if src.is_null() { rec.src_head.clone().map(|h| json!(h)).unwrap_or(Value::Null) } else { src };
                json!({ "ts": rec.ts, "rid": rec.rid, "plugin": rec.plugin, "engine": rec.engine, "ms": rec.ms,
                        "cached": rec.cached, "outcome": rec.outcome, "src": src, "zh": zh })
            }).unwrap_or(Value::Null);
            (
                json!({
                    "total": total,
                    "translated": s.translated(),
                    "skipped": s.skipped,
                    "missed": s.missed,
                    "cached": s.cached,
                    "translated_fresh": s.translated_fresh,
                    "hit_rate": s.hit_rate(),
                    "p50_ms": if s.translated_fresh > 0 { json!(s.p50_ms) } else { Value::Null },
                    "p95_ms": if s.translated_fresh > 0 { json!(s.p95_ms) } else { Value::Null },
                    "script_requests": {
                        "requests": script_requests.iter().map(|c| c["requests"].as_u64().unwrap_or(0)).sum::<u64>(),
                        "libraries": script_requests,
                    },
                    "engines": engines,
                    "chain": chain_json(&cfg.translator),
                }),
                last,
            )
        }
        None => (
            json!({ "total": 0, "translated": 0, "skipped": 0, "missed": 0, "cached": 0, "hit_rate": 0.0, "p50_ms": Value::Null, "p95_ms": Value::Null,
                    "script_requests": { "requests": 0, "libraries": [] },
                    "engines": crate::records::engine_stats_of(&[]),
                    "chain": chain_json(&cfg.translator) }),
            Value::Null,
        ),
    };

    let script_entries = state.scripts.entries();

    let (plugins_dir, plugin_counts) = match &state.plugins_dir {
        Some(dir) => match PluginRegistry::scan(dir) {
            Ok(reg) => match gateway_version() {
                Ok(gw) => {
                    let d = Doctor::of(&reg, &gw, PROTOCOL);
                    (
                        Some(dir.display().to_string()),
                        json!({
                            "count": reg.plugins().len(),
                            "ready": d.ready,
                            "incompatible": d.incompatible,
                            "invalid": d.invalid,
                            "disabled": d.disabled,
                            "all_good": d.all_good(),
                        }),
                    )
                }
                Err(r) => return r,
            },
            Err(e) => return internal(format!("scan plugins: {e}")),
        },
        None => (
            None,
            json!({ "count": 0, "ready": 0, "incompatible": 0, "invalid": 0, "disabled": 0, "all_good": true }),
        ),
    };

    // ponytail: 每次 /status 开一个只读连接数缓存条目;状态页低频访问,够用
    let cache_entries: usize = state
        .cache_path
        .as_ref()
        .and_then(|p| Cache::open(p, cfg.translator.cache_ttl_days).ok())
        .and_then(|c| c.count().ok())
        .unwrap_or(0);
    let records_count: u64 = state
        .records
        .as_ref()
        .and_then(|r| r.by_plugin().ok())
        .map(|m| m.values().sum())
        .unwrap_or(0);

    let mut plugins = plugin_counts;
    if let Some(obj) = plugins.as_object_mut() {
        obj.insert("dir".into(), json!(plugins_dir));
    }

    Json(json!({
        "overview": overview,
        "last": last,
        "recent": match &state.records { Some(r) => json!(r.recent(12).unwrap_or_default()), None => json!([]) },
        "gateway": {
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": PROTOCOL,
            "uptime_s": state.started_at.elapsed().as_secs_f64(),
            "addr": format!("{}:{}", cfg.gateway.host, cfg.gateway.port),
        },
        "config": { "version": version, "path": config_path },
        "plugins": plugins,
        "scripts": {
            "total": script_entries.len(),
            "enabled": script_entries.iter().filter(|e| e.enabled).count(),
            "errors": script_entries.iter().filter(|e| e.error.is_some()).count(),
        },
        "cache": { "entries": cache_entries },
        "records": { "count": records_count, "available": state.records.is_some() },
        // MCP:地址给客户端配,stdio 命令给只会起子进程的客户端(当前这个可执行文件的绝对路径)
        "mcp": {
            "url": state.mcp_url,
            "tools": crate::mcp::tool_count(),
            "stdio": std::env::current_exe().ok().map(|p| format!("{} mcp", p.display())),
        },
        // tcn.app 在不在带这个网关(见 `app_state`):在,设置页才能改「开机启动」
        "app": app_state(state.config_path.as_deref()),
    }))
    .into_response()
}

// ── MCP(Streamable HTTP) ───────────────────────────────

/// MCP 的 HTTP 入口。Host / Origin 校验在 rmcp 的服务里(回环 + 本机源);这里只把它的应答体交给 axum:
/// 它给的是 `BoxBody<Bytes, Infallible>`,axum 的 Body 能直接包。
async fn mcp_handler(State(state): State<AppState>, req: Request) -> Response {
    // 服务里只有 Arc,克隆是廉价的;Arc 本身不能可变借用,而 Service::call 要 &mut
    let mut svc = (*state.mcp).clone();
    let res = tower_service::Service::call(&mut svc, req)
        .await
        .unwrap_or_else(|e| match e {});
    let (parts, body) = res.into_parts();
    Response::from_parts(parts, axum::body::Body::new(body))
}

// ── 本地网关检测 + 列模型(设置页「翻译引擎」用) ────────────────

/// 已知的本地 OpenAI 兼容网关:`GET {base}/models` 列模型,`{base}/chat/completions` 用模型。
/// `(id, 显示名, base_url, 选它时一并填的 api_key;空串 = 不用填)`。
const LOCAL_GATEWAYS: [(&str, &str, &str, &str); 2] = [
    ("ollama", "Ollama", "http://127.0.0.1:11434/v1", ""),
    // magpie 自己的 pi 扩展也是拿 `magpie` 当 key(它不校验,但客户端要有一个)
    ("magpie", "magpie", "http://127.0.0.1:3425/v1", "magpie"),
];

/// 探测一个本地网关最多等多久:两个并发,页面上的「检测」按钮不该卡。
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(2500);

fn loopback_if_unspecified(host: &str) -> &str {
    match host.trim() {
        "" | "0.0.0.0" | "::" | "[::]" | "*" => "127.0.0.1",
        h => h,
    }
}

/// `http(s)://host[:port][/…]` 的 host 是不是回环。只认字面的回环地址和 `localhost`,不解析名字
/// (`localhost` 以外的名字可能解析到别的机器)。
fn is_loopback_url(url: &str) -> bool {
    let Ok(uri) = url.parse::<axum::http::Uri>() else {
        return false;
    };
    if !matches!(uri.scheme_str(), Some("http" | "https")) {
        return false;
    }
    let host = uri
        .host()
        .unwrap_or("")
        .trim_start_matches('[')
        .trim_end_matches(']');
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// 两个 base_url 指的是不是同一个地方(忽略大小写的主机、末尾的斜杠和 `/chat/completions`)。
fn same_base_url(a: &str, b: &str) -> bool {
    let norm = |u: &str| {
        let u = u.trim().trim_end_matches('/');
        let u = u.strip_suffix("/chat/completions").unwrap_or(u);
        let (scheme, rest) = u.split_once("://").unwrap_or(("", u));
        format!("{scheme}://{}", rest.to_lowercase())
    };
    !a.trim().is_empty() && norm(a) == norm(b)
}

/// 一次 `GET {base}/models` 的结果。
struct ModelListing {
    status: Option<StatusCode>,
    ms: u64,
    models: Vec<String>,
    error: Option<String>,
}

/// 列一个 OpenAI 兼容网关的模型。`api_key` 只在调用方确认「这个地址就是配置里那一档」时才传进来。
/// 整次(连接 + 读应答)最多 `PROBE_TIMEOUT`。
async fn list_models(base_url: &str, api_key: Option<String>) -> ModelListing {
    let base = base_url.trim().trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    let url = format!("{base}/models");
    let started = Instant::now();
    let attempt = async {
        let mut req = reqwest::Client::new().get(&url);
        if let Some(k) = api_key.filter(|k| !k.is_empty()) {
            req = req.header("authorization", format!("Bearer {k}"));
        }
        let res = req.send().await?;
        let status = res.status();
        let text = res.text().await?;
        Ok::<_, reqwest::Error>((status, text))
    };
    let ms = started.elapsed().as_millis() as u64;
    let (status, text) = match tokio::time::timeout(PROBE_TIMEOUT, attempt).await {
        Err(_) => {
            return ModelListing {
                status: None,
                ms,
                models: vec![],
                error: Some("timeout".into()),
            };
        }
        Ok(Err(e)) if e.is_connect() => {
            return ModelListing {
                status: None,
                ms,
                models: vec![],
                error: Some("not_running".into()),
            };
        }
        Ok(Err(e)) => {
            return ModelListing {
                status: None,
                ms,
                models: vec![],
                error: Some(e.to_string()),
            };
        }
        Ok(Ok(pair)) => pair,
    };
    let models = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            let ids = v["data"].as_array()?;
            Some(
                ids.iter()
                    .filter_map(|m| m["id"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap_or_default();
    if !status.is_success() {
        return ModelListing {
            status: Some(status),
            ms,
            models: vec![],
            // 401 / 403:地址对、要密钥 —— 设置页据此提示去填 api_key
            error: Some(
                if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                    "needs_key".into()
                } else {
                    format!("http {}", status.as_u16())
                },
            ),
        };
    }
    if models.is_empty() {
        return ModelListing {
            status: Some(status),
            ms,
            models,
            error: Some("no_models".into()),
        };
    }
    ModelListing {
        status: Some(status),
        ms,
        models,
        error: None,
    }
}

/// 探测一个已知本地网关。参数都是 `'static`(来自 `LOCAL_GATEWAYS`),好让两个探测真正并发。
async fn probe_local(
    id: &'static str,
    name: &'static str,
    base: &'static str,
    key: &'static str,
) -> Value {
    let m = list_models(base, (!key.is_empty()).then(|| key.to_owned())).await;
    json!({
        "id": id, "name": name, "base_url": base,
        "api_key": if key.is_empty() { Value::Null } else { json!(key) },
        "up": m.error.is_none(), "ms": m.ms, "error": m.error, "models": m.models,
    })
}

/// 探测已知的本地网关,顺带列出各自的模型:页面打开「翻译引擎」组时调一次,两个并发。
async fn engines_discover() -> Response {
    let [(id0, name0, base0, key0), (id1, name1, base1, key1)] = LOCAL_GATEWAYS;
    let (a, b) = tokio::join!(
        probe_local(id0, name0, base0, key0),
        probe_local(id1, name1, base1, key1)
    );
    Json(json!({ "local": [a, b] })).into_response()
}

#[derive(Deserialize)]
struct ModelsQuery {
    url: String,
    /// 哪一档的密钥可以带:`translator` / `fallback`。只在 `url` 和那一档配置的 `base_url` 是同一个地方时才带。
    #[serde(default)]
    key: Option<String>,
}

/// 列一个 base_url 的模型(设置页的模型下拉框)。只认回环地址:这是给「本地网关」用的,
/// 不让网关替页面去探别的机器。
async fn engines_models(State(state): State<AppState>, Query(q): Query<ModelsQuery>) -> Response {
    let url = q.url.trim().trim_end_matches('/').to_owned();
    if !is_loopback_url(&url) {
        return bad(format!("只认本机地址(127.0.0.1 / localhost):{url}"));
    }
    let cfg = { state.pipeline.read().await.cfg.clone() };
    let t = &cfg.translator;
    let api_key = match q.key.as_deref() {
        Some("translator") if same_base_url(&t.base_url, &url) => t.api_key.clone(),
        Some("fallback") if same_base_url(&t.fallback.base_url, &url) => t.fallback.api_key.clone(),
        _ => String::new(),
    };
    let m = list_models(&url, Some(api_key).filter(|k| !k.is_empty())).await;
    Json(json!({
        "url": url, "up": m.error.is_none(),
        "status": m.status.map(|s| s.as_u16()), "ms": m.ms, "error": m.error, "models": m.models,
    }))
    .into_response()
}

// ── tcn.app 的状态桥(「开机启动」开关) ────────────────────

/// tcn.app 写在数据目录(配置文件旁边)的状态文件;它和网关之间靠两个文件说话,不开端口:
/// - `app.json`:app 写。`gatewayPid` 是它带起来的网关 —— 等于本进程,才说明「这个网关是 app 带的」。
/// - `app.request`:网关写 `{ id, launchAtLogin }`,app 在心跳里读到就调 `SMAppService`、改写 `app.json`、删掉它。
const APP_STATE_FILE: &str = "app.json";
const APP_REQUEST_FILE: &str = "app.request";

/// `(数据目录, app.json 的内容)`。配置文件都定不下来(用内置默认值)或 app 没写过 → None。
fn app_state(config_path: Option<&Path>) -> Value {
    let Some(dir) = config_path.and_then(Path::parent) else {
        return json!({ "managed": false, "launchAtLogin": Value::Null });
    };
    let state = fs::read_to_string(dir.join(APP_STATE_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    match state {
        Some(a) if a["gatewayPid"].as_u64() == Some(u64::from(std::process::id())) => json!({
            "managed": true,
            "launchAtLogin": a["launchAtLogin"].clone(),
            "supported": a["supported"].as_bool().unwrap_or(true),
        }),
        _ => json!({ "managed": false, "launchAtLogin": Value::Null }),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppPatchBody {
    launch_at_login: Option<bool>,
}

/// 改「开机启动」:写一个请求文件,tcn.app 在心跳里应用(它才有 `SMAppService` 可调)。
/// 请求带着递增的 id,应用完 app 会删掉文件;页面轮询 `/status` 的 `app.launchAtLogin` 看结果。
async fn app_patch(State(state): State<AppState>, Json(body): Json<AppPatchBody>) -> Response {
    let Some(dir) = state.config_path.as_deref().and_then(Path::parent) else {
        return app_unmanaged();
    };
    let a = app_state(state.config_path.as_deref());
    if a["managed"] != json!(true) {
        return app_unmanaged();
    }
    if a["supported"] == json!(false) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "这台机器的系统版本不支持登录项" })),
        )
            .into_response();
    }
    let Some(want) = body.launch_at_login else {
        return bad("要给 launchAtLogin: true / false");
    };
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let req = json!({ "id": NEXT_ID.fetch_add(1, Ordering::Relaxed), "launchAtLogin": want });
    let tmp = dir.join(format!("{APP_REQUEST_FILE}.tmp"));
    if let Err(e) =
        fs::write(&tmp, req.to_string()).and_then(|_| fs::rename(&tmp, dir.join(APP_REQUEST_FILE)))
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(
                json!({ "error": format!("写不了 {}: {e}", dir.join(APP_REQUEST_FILE).display()) }),
            ),
        )
            .into_response();
    }
    (StatusCode::ACCEPTED, Json(json!({ "requested": want }))).into_response()
}

fn app_unmanaged() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "这个网关不是 tcn.app 带起来的,改不了登录项:打开 tcn.app,或在系统设置 › 通用 › 登录项里加" })),
    )
        .into_response()
}
