//! HTTP 契约测试的模板:用 `oneshot` 直接打 Router,不开端口、不起进程。
//! 每个端点一组「请求 → 期望」;响应里非确定性的字段(时间、版本哈希)单独断言。

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use tcn_gateway::http::app;
use tower::ServiceExt;

async fn get(path: &str) -> (StatusCode, serde_json::Value) {
    let res = app()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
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
    assert_eq!(
        body["version"],
        env!("CARGO_PKG_VERSION"),
        "版本 = crate 版本"
    );
    assert_eq!(body["ok"], true);
}

#[tokio::test]
async fn healthz_has_no_cache_headers_that_would_hide_a_restart() {
    // 插件靠 healthz 判断网关在不在 —— 不能被缓存
    let res = app()
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        res.headers()
            .get("cache-control")
            .map(|v| v.to_str().unwrap()),
        Some("no-store")
    );
}

#[tokio::test]
async fn unknown_path_is_404_json_not_html() {
    let (status, body) = get("/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.is_object(), "错误也要是 JSON,插件好解析:got {body}");
}

// ---------- 管理界面:编进二进制,不依赖文件系统 ----------

async fn get_raw(path: &str) -> (StatusCode, String, String) {
    let res = app()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let ct = res
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned(), ct)
}

#[tokio::test]
async fn ui_is_served_at_root_and_slash_ui() {
    for p in ["/ui", "/ui/"] {
        let (status, body, ct) = get_raw(p).await;
        assert_eq!(status, StatusCode::OK, "{p}");
        assert!(ct.starts_with("text/html"), "{p}: {ct}");
        assert!(
            body.contains("<title>tcn</title>"),
            "{p} must be the tcn shell"
        );
    }
}

#[tokio::test]
async fn ui_assets_are_served_with_their_content_types() {
    let (s, _, ct) = get_raw("/ui.css").await;
    assert_eq!(s, StatusCode::OK);
    assert!(ct.starts_with("text/css"), "{ct}");
    let (s, js, ct) = get_raw("/ui.js").await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        ct.starts_with("text/javascript") || ct.starts_with("application/javascript"),
        "{ct}"
    );
    // 界面只依赖这四个端点 —— 多了就是越界
    for ep in ["/status", "/plugins", "/records", "/config", "/translate"] {
        assert!(js.contains(ep), "ui.js is expected to call {ep}");
    }
}

#[tokio::test]
async fn ui_carries_the_brand_and_no_secret() {
    let (_, html, _) = get_raw("/ui").await;
    assert!(html.contains("tcn"), "product name");
    assert!(html.contains("若山"), "brand mark is present");
    assert!(
        !html.to_lowercase().contains("api_key"),
        "no secret material in the shell"
    );
}

#[tokio::test]
async fn ui_is_not_cached_across_releases() {
    let res = app()
        .oneshot(Request::get("/ui").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        res.headers()
            .get("cache-control")
            .map(|v| v.to_str().unwrap()),
        Some("no-store")
    );
}
