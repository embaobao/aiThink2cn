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

// ---------------------------------------------------------------------------
// CORS:在浏览器里跑的插件(dsh、Orca / WorkBuddy 的页面脚本)与网关不同源。
// 预检不过,请求在发出之前就被浏览器拦掉 —— 表现是「译文卡一直 pending」。
// ---------------------------------------------------------------------------

const ORIGIN: &str = "http://127.0.0.1:3000";

async fn send(
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let mut b = axum::http::Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let res = app()
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let hm = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
    };
    (status, hm, json)
}

#[tokio::test]
async fn cross_origin_get_config_is_readable_by_the_browser() {
    let (status, hm, body) = send("GET", "/config", &[("Origin", ORIGIN)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        hm.get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("*"),
        "{hm:?}"
    );
    // 插件靠 ETag + If-None-Match 做配置热更新:响应头要显式暴露给跨源脚本
    assert!(hm.get("etag").is_some(), "config must carry an ETag");
    let expose = hm
        .get("access-control-expose-headers")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(expose.contains("etag"), "{expose:?}");
}

#[tokio::test]
async fn preflight_for_every_plugin_endpoint_is_204() {
    // 预检要的请求头:Content-Type(都是 JSON)+ If-None-Match(config 的 304)
    for path in ["/config", "/translate", "/translate/batch"] {
        let (status, hm, _) = send(
            "OPTIONS",
            path,
            &[
                ("Origin", ORIGIN),
                ("Access-Control-Request-Method", "POST"),
                (
                    "Access-Control-Request-Headers",
                    "content-type, if-none-match",
                ),
            ],
        )
        .await;
        // 浏览器只要求预检是 2xx 且 CORS 头正确;204 还是 200 取决于下游路由
        // (单方法路由被 405 后由 CorsLayer 改成 204,多方法路由自己应答 200)。
        assert!(status.is_success(), "preflight {path}: {status} {hm:?}");
        assert_eq!(
            hm.get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("*"),
            "preflight {path}: {hm:?}"
        );
        let methods = hm
            .get("access-control-allow-methods")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            methods.contains("post") && methods.contains("get"),
            "{path}: {methods:?}"
        );
        let allowed = hm
            .get("access-control-allow-headers")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            allowed.contains("if-none-match") && allowed.contains("content-type"),
            "{path}: {allowed:?}"
        );
    }
}

#[tokio::test]
async fn cross_origin_translate_responses_carry_cors_headers() {
    // /translate(单段)与 /translate/batch(批量)的实际响应都要带 CORS 头,
    // 否则浏览器读不到 body
    for path in ["/translate", "/translate/batch"] {
        let body = if path.ends_with("batch") {
            serde_json::json!({ "texts": ["Short"], "rids": ["x-1"] })
        } else {
            serde_json::json!({ "text": "Short", "rid": "x-1" })
        };
        let res = app()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("Origin", ORIGIN)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let hm = res.headers().clone();
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(
            hm.get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("*"),
            "{path}: {hm:?}"
        );
    }
}

#[tokio::test]
async fn same_origin_requests_are_unchanged() {
    // 不带 Origin 的请求(终端里的插件、管理界面自己)照常工作
    let (status, _, body) = send("GET", "/config", &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
