//! HTTP 层:薄。解析请求 → 调核心 → 序列化。不含业务逻辑。
//!
//! 端点契约见 `docs/core-architecture.md` §1.1。

use axum::{http::header, http::StatusCode, routing::get, Json, Router};
use serde_json::json;

/// 协议版本。**只在破坏性变更时**升:删字段、改语义。加字段、加端点不升。
pub const PROTOCOL: u32 = 1;

pub fn app() -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .fallback(not_found)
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
