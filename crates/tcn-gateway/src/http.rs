//! HTTP 层:薄。解析请求 → 调路由 → 序列化。不含业务逻辑。
//!
//! 端点契约见 `docs/core-architecture.md` §1.1。返回语义:
//! - 译出 → 200 `{ zh, cached, rid, engine, ms, attempts }`
//! - 不需要译 → 200 `{ zh: null, skip }`      插件不显示、不重试
//! - 译不出 → 200 `{ zh: null, miss }`        插件不显示、不重试(引擎链全试过了)
//! - 请求不合法 → 400;超长 → 413;过载 → 429 + Retry-After

use std::sync::Arc;

use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;

use crate::config::Config;
use crate::router::{check_plugin, Router as Pipeline, Store, Verdict};

/// 协议版本。**只在破坏性变更时**升:删字段、改语义。加字段、加端点不升。
pub const PROTOCOL: u32 = 1;

#[derive(Clone)]
pub struct AppState {
    pub pipeline: Arc<Pipeline>,
    /// 正在排队的请求数,上限 = `scheduler.queue_max`。
    pub waiters: Arc<Waiters>,
}

pub fn app_with(cfg: Arc<Config>, engine: Arc<dyn crate::router::Engine>, store: Arc<Store>) -> Router {
    let queue_max = cfg.scheduler.queue_max.max(0) as usize;
    let state = AppState { pipeline: Arc::new(Pipeline::new(cfg, engine, store)), waiters: Arc::new(Waiters { n: std::sync::atomic::AtomicUsize::new(0), max: queue_max }) };
    Router::new()
        .route("/healthz", get(healthz))
        .route("/translate", post(translate).layer(cors_layer()))
        .route("/translate/batch", post(translate_batch))
        .with_state(state)
        .fallback(not_found)
}

/// 什么都不做的引擎链:没配模型、关掉免登录。给「还没配好」的空壳用。
fn noop_engines() -> crate::engine::Engines {
    crate::engine::Engines { openai: None, fallback: None, free: None }
}

/// 页面脚本(Orca / WorkBuddy)跨源调网关。只开本机回环。
fn cors_layer() -> tower_http::cors::CorsLayer {
    use tower_http::cors::AllowOrigin;
    tower_http::cors::CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|o, _| o.as_bytes().starts_with(b"http://127.0.0.1") || o.as_bytes().starts_with(b"http://localhost")))
        .allow_methods([axum::http::Method::POST, axum::http::Method::GET, axum::http::Method::OPTIONS])
        .allow_headers([axum::http::header::CONTENT_TYPE])
}

/// 只有 `/healthz` 的空壳:给「还没配好」和契约测试的基线用。
pub fn app() -> Router {
    app_with(Arc::new(Config::default()), Arc::new(noop_engines()), Store::ephemeral())
}

async fn healthz() -> ([(header::HeaderName, &'static str); 1], Json<serde_json::Value>) {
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
    plugin: String,
    text: String,
    #[serde(default)]
    rid: Option<String>,
}

#[derive(Deserialize)]
struct BatchBody {
    plugin: String,
    texts: Vec<String>,
    #[serde(default)]
    rids: Option<Vec<String>>,
}

fn bad(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": msg.into() }))).into_response()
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

/// 背压:并发有位置就直接进;满了看队列 —— 队列也满就 429,否则排队等。
/// 「队列长度」= 正在等并发许可的请求数,由 [`Waiters`] 数。
async fn admit(state: &AppState) -> Result<tokio::sync::OwnedSemaphorePermit, Response> {
    // 快路径:并发许可直接有
    if let Some(p) = state.pipeline.try_acquire() {
        return Ok(p);
    }
    // 慢路径:排队。队列满了拒绝。guard 在拿到许可后立刻释放(不跨 await 持有)。
    let Some(guard) = state.waiters.enter() else { return Err(too_many()) };
    let permit = state.pipeline.acquire().await;
    drop(guard);
    Ok(permit)
}

/// 等待者计数:进队列 +1,出队列 -1。超过上限就拒绝。
pub struct Waiters {
    n: std::sync::atomic::AtomicUsize,
    max: usize,
}

pub struct WaiterGuard<'a>(&'a Waiters);

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.0.n.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Waiters {
    pub fn enter(&self) -> Option<WaiterGuard<'_>> {
        use std::sync::atomic::Ordering::SeqCst;
        let prev = self.n.fetch_add(1, SeqCst);
        (prev < self.max).then(|| WaiterGuard(self))
    }
}

fn too_many() -> Response {
    (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "1")], Json(json!({ "error": "overloaded" }))).into_response()
}

async fn translate(State(state): State<AppState>, body: Result<Json<TranslateBody>, axum::extract::rejection::JsonRejection>) -> Response {
    let Ok(Json(body)) = body else { return bad("invalid JSON body") };
    if let Err(e) = check_plugin(&body.plugin) {
        return bad(e);
    }
    if body.text.trim().is_empty() {
        return bad("text is required");
    }
    let _permit = match admit(&state).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let rid = body.rid.filter(|r| !r.is_empty()).map(|mut r| {
        r.truncate(64);
        r
    });
    let v = state.pipeline.translate(&body.text).await;
    if v.skip.as_ref() == Some(&crate::policy::SkipReason::TooLong) {
        return (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "error": "text too long" }))).into_response();
    }
    let rid = rid.unwrap_or_else(|| format!("gw-{}", crate::router::next_rid()));
    Json(verdict_json(&v, &rid)).into_response()
}

async fn translate_batch(State(state): State<AppState>, body: Result<Json<BatchBody>, axum::extract::rejection::JsonRejection>) -> Response {
    let Ok(Json(body)) = body else { return bad("invalid JSON body") };
    if let Err(e) = check_plugin(&body.plugin) {
        return bad(e);
    }
    if let Some(rids) = &body.rids
        && rids.len() != body.texts.len() {
            return bad("rids must match texts in length");
        }
    let texts = body.texts;
    let rids: Vec<String> = body
        .rids
        .unwrap_or_else(|| (0..texts.len()).map(|_| format!("gw-{}", crate::router::next_rid())).collect());
    // 并发处理,保持顺序
    let mut handles = Vec::with_capacity(texts.len());
    for text in texts {
        let p = state.pipeline.clone();
        handles.push(tokio::spawn(async move { p.translate(&text).await }));
    }
    let mut items = Vec::with_capacity(handles.len());
    for (h, rid) in handles.into_iter().zip(rids) {
        let v = h.await.unwrap_or_else(|_| crate::router::Verdict::internal_error());
        items.push(verdict_json(&v, &rid));
    }
    Json(json!({ "items": items })).into_response()
}
