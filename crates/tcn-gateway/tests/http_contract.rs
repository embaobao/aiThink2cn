//! HTTP 契约测试的模板:用 `oneshot` 直接打 Router,不开端口、不起进程。
//! 每个端点一组「请求 → 期望」;响应里非确定性的字段(时间、版本哈希)单独断言。

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use tower::ServiceExt;
use tcn_gateway::http::app;

async fn get(path: &str) -> (StatusCode, serde_json::Value) {
    let res = app().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn healthz_is_200_and_reports_protocol_and_version() {
    let (status, body) = get("/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["protocol"], 1, "协议版本是整数 1");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"), "版本 = crate 版本");
    assert_eq!(body["ok"], true);
}

#[tokio::test]
async fn healthz_has_no_cache_headers_that_would_hide_a_restart() {
    // 插件靠 healthz 判断网关在不在 —— 不能被缓存
    let res = app().oneshot(Request::get("/healthz").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.headers().get("cache-control").map(|v| v.to_str().unwrap()), Some("no-store"));
}

#[tokio::test]
async fn unknown_path_is_404_json_not_html() {
    let (status, body) = get("/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.is_object(), "错误也要是 JSON,插件好解析:got {body}");
}
