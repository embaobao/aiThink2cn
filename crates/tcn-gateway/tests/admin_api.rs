//! 管理界面用的端点:/config、/plugins、/records、/status。
//! 全部用 oneshot,不碰外网;配置 / 插件 / 记录目录都在临时目录。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use tcn_gateway::config::{self, Config};
use tcn_gateway::http::{AppOptions, app_with_options};
use tcn_gateway::records::{Attempt, Quality, Record, Recorder};
use tcn_gateway::registry;
use tcn_gateway::router::{Engine, Outcome, Store};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const CONFIG: &str = r#"{
  // 网关
  gateway: {
    host: "127.0.0.1",
    port: 18080,
  },
  // 显示
  display: {
    mode: "bilingual", // 显示模式
    style: "card",
    translate_code: false,
    translate_thinking: true,
    max_chars: 2000,
  },
  policy: {
    min_chars: 4,
    min_words: 1,
    han_run: 4,
    word_run: 2,
    max_chars: 8000,
    request_timeout_s: 10.0,
    element_min_chars: 2,
  },
  scheduler: {
    max_concurrency: 8,
    max_inflight_per_plugin: 4,
    queue_max: 256,
    debounce_ms: 400,
    single_flight: true,
  },
  translator: {
    base_url: "",
    model: "",
    api_key: "sk-test-secret", // 密钥
    timeout_s: 8.0,
    free: false,
    free_timeout_s: 8.0,
    cache_ttl_days: 30.0,
    cache_path: "data/translate-cache.db",
    fallback: {
      base_url: "",
      model: "",
      api_key: "",
    },
  },
  records: {
    dir: "records",
    level: "info",
    max_bytes: 10485760,
    backup_count: 3,
  },
}
"#;

fn tmp(tag: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("tcn-admin-{}-{}-{n}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

struct FakeEngine;

fn always_zh(_: &str) -> Outcome {
    Outcome {
        zh: Some("译文。".into()),
        attempts: vec![tcn_gateway::router::Attempt::ok("fake", 1)],
        engine: Some("fake".into()),
        ms: 1,
    }
}

impl Engine for FakeEngine {
    fn translate(
        &self,
        src: &str,
        _translate_code: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Outcome> + Send + '_>> {
        let src = src.to_owned();
        Box::pin(async move { always_zh(&src) })
    }
}

struct Setup {
    app: Router,
    config_path: PathBuf,
    plugins_dir: PathBuf,
    recorder: Arc<Recorder>,
}

fn setup(tag: &str) -> Setup {
    let dir = tmp(tag);
    let config_path = dir.join("config.json5");
    fs::write(&config_path, CONFIG).expect("write config");
    let plugins_dir = dir.join("plugins");
    fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let records_dir = dir.join("records");
    let recorder =
        Arc::new(Recorder::open(&records_dir, 10 * 1024 * 1024, 3).expect("open recorder"));

    let mut cfg: Config = config::load(&config_path).expect("load config");
    cfg.translator.free = false;
    cfg.translator.base_url.clear();
    cfg.records.dir = records_dir.to_string_lossy().into_owned();

    let opts = AppOptions {
        config_path: Some(config_path.clone()),
        plugins_dir: Some(plugins_dir.clone()),
        records: Some(recorder.clone()),
        ..Default::default()
    };
    let app = app_with_options(
        Arc::new(cfg),
        Arc::new(FakeEngine),
        Store::ephemeral(),
        opts,
    );
    Setup {
        app,
        config_path,
        plugins_dir,
        recorder,
    }
}

fn put_plugin(root: &Path, name: &str, manifest: &str) {
    let d = root.join(name);
    fs::create_dir_all(&d).expect("mkdir plugin");
    fs::write(d.join("tcn-plugin.json5"), manifest).expect("write manifest");
}

fn fine(name: &str) -> String {
    format!(
        r#"{{ name: "{name}", version: "0.1.0", host: "{name}", engine: "^0.2", protocol: 1 }}"#
    )
}

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = match body {
        Some(body) => b
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request"),
        None => b.body(Body::empty()).expect("request"),
    };
    let res = app.clone().oneshot(req).await.expect("oneshot");
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, headers, json)
}

async fn get(app: &Router, path: &str) -> (StatusCode, HeaderMap, Value) {
    request(app, Method::GET, path, None, &[]).await
}

async fn patch(app: &Router, path: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, body) = request(app, Method::PATCH, path, Some(body), &[]).await;
    (status, body)
}

fn rec(rid: &str, plugin: &str, engine: &str) -> Record {
    Record {
        cache_key: None,
        outcome: tcn_gateway::records::Outcome::Ok,
        src_head: None,
        scripts: vec![],
        client: None,
        ts: 1734500000.123,
        rid: rid.to_string(),
        plugin: plugin.to_string(),
        engine: engine.to_string(),
        ms: 123,
        cached: false,
        chars: 42,
        quality: Quality {
            placeholders_ok: true,
            refusal: false,
            changed: true,
        },
        attempts: vec![Attempt {
            engine: engine.to_string(),
            ms: 123,
            result: "ok".to_string(),
        }],
    }
}

// ---------- /config ----------

#[tokio::test]
async fn get_config_masks_secrets_and_reports_registry_and_version() {
    let s = setup("get-config");
    let (status, headers, body) = get(&s.app, "/config").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["config"]["translator"]["api_key"], "***",
        "api_key 必须打码"
    );
    assert_eq!(body["config"]["translator"]["fallback"]["api_key"], "***");
    assert_eq!(
        body["registry"]["entries"]
            .as_array()
            .expect("registry entries")
            .len(),
        registry::entries().len(),
        "registry 条目数 = entries().len()"
    );
    let version = body["version"].as_str().expect("version string");
    assert_eq!(version.len(), 16, "sha256 前 16 位");
    let etag = headers
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("ETag header");
    assert!(etag.contains(version), "ETag 带版本: {etag}");
}

#[tokio::test]
async fn get_config_with_matching_etag_is_304() {
    let s = setup("etag");
    let (_, headers, body) = get(&s.app, "/config").await;
    let etag = headers
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("etag")
        .to_string();
    let (status, _, empty) = request(
        &s.app,
        Method::GET,
        "/config",
        None,
        &[("if-none-match", &etag)],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert_eq!(empty, Value::Null, "304 不带 body");
    assert_ne!(body["version"], Value::Null);
}

#[tokio::test]
async fn patch_config_valid_values_rewrites_only_target_lines_and_bumps_version() {
    let s = setup("patch-valid");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (_, _, old) = get(&s.app, "/config").await;
    let old_version = old["version"].as_str().expect("version").to_string();

    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "policy.min_chars": 10, "display.mode": "zh_only" } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["config"]["policy"]["min_chars"], 10);
    assert_eq!(body["config"]["display"]["mode"], "zh_only");
    assert_eq!(body["config"]["translator"]["api_key"], "***");

    let after = fs::read_to_string(&s.config_path).expect("read config after");
    let expected = before
        .replace("    min_chars: 4,", "    min_chars: 10,")
        .replace(
            "    mode: \"bilingual\", // 显示模式",
            "    mode: \"zh_only\", // 显示模式",
        );
    assert_eq!(after, expected, "只改目标行,其他行和注释一字不动");

    let (_, _, fresh) = get(&s.app, "/config").await;
    assert_ne!(
        fresh["version"].as_str().expect("version"),
        old_version,
        "PATCH 后 version 变了"
    );
    assert_eq!(fresh["config"]["policy"]["min_chars"], 10);
}

#[tokio::test]
async fn patch_config_invalid_choice_is_400_and_file_unchanged() {
    let s = setup("patch-choice");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "display.mode": "nope" } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().expect("error");
    assert!(msg.contains("display.mode"), "指出哪个键: {msg}");
    assert_eq!(
        fs::read_to_string(&s.config_path).expect("read config"),
        before
    );
}

#[tokio::test]
async fn patch_config_unknown_key_is_400() {
    let s = setup("patch-unknown");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(&s.app, "/config", json!({ "set": { "nope.key": 1 } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().expect("error");
    assert!(msg.contains("nope.key"), "列出未登记的键: {msg}");
    assert_eq!(
        fs::read_to_string(&s.config_path).expect("read config"),
        before
    );
}

#[tokio::test]
async fn patch_config_number_out_of_range_is_400() {
    let s = setup("patch-range");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "policy.min_chars": 0 } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().expect("error");
    assert!(msg.contains("policy.min_chars"), "指出哪个键: {msg}");
    assert_eq!(
        fs::read_to_string(&s.config_path).expect("read config"),
        before
    );
}

#[tokio::test]
async fn patch_config_secret_placeholder_keeps_value() {
    let s = setup("patch-secret");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "translator.api_key": "***" } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fs::read_to_string(&s.config_path).expect("read config"),
        before,
        "*** 表示不改"
    );
    assert_eq!(body["config"]["translator"]["api_key"], "***");
}

#[tokio::test]
async fn patch_config_without_config_path_is_503() {
    let app = app_with_options(
        Arc::new(Config::default()),
        Arc::new(FakeEngine),
        Store::ephemeral(),
        AppOptions::default(),
    );
    let (status, body) = patch(
        &app,
        "/config",
        json!({ "set": { "display.mode": "zh_only" } }),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test]
async fn patch_config_missing_file_is_400() {
    let dir = tmp("patch-missing");
    let missing = dir.join("nope.json5");
    let opts = AppOptions {
        config_path: Some(missing),
        ..Default::default()
    };
    let app = app_with_options(
        Arc::new(Config::default()),
        Arc::new(FakeEngine),
        Store::ephemeral(),
        opts,
    );
    let (status, body) = patch(
        &app,
        "/config",
        json!({ "set": { "display.mode": "zh_only" } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]
            .as_str()
            .expect("error")
            .contains("config file not found")
    );
}

// ---------- /plugins ----------

#[tokio::test]
async fn plugins_empty_dir_is_empty_and_all_good() {
    let s = setup("plugins-empty");
    let (status, _, body) = get(&s.app, "/plugins").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["plugins"], json!([]));
    assert_eq!(body["doctor"]["all_good"], true);
    assert_eq!(body["doctor"]["ready"], 0);
    assert_eq!(body["gateway"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["gateway"]["protocol"], 1);
}

#[tokio::test]
async fn plugins_three_good_are_ready() {
    let s = setup("plugins-ready");
    for n in ["omp", "codex", "dsh"] {
        put_plugin(&s.plugins_dir, n, &fine(n));
    }
    let (status, _, body) = get(&s.app, "/plugins").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["plugins"].as_array().expect("plugins").len(), 3);
    assert_eq!(body["doctor"]["ready"], 3);
    assert_eq!(body["doctor"]["all_good"], true);
    let omp = body["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "omp")
        .expect("omp");
    assert_eq!(omp["version"], "0.1.0");
    assert_eq!(omp["host"], "omp");
    assert_eq!(omp["engine"], "^0.2");
    assert_eq!(omp["protocol"], 1);
    assert_eq!(omp["state"], "ready");
    assert_eq!(omp["problem"], Value::Null);
    assert_eq!(omp["enabled"], true);
}

#[tokio::test]
async fn plugins_broken_manifest_is_invalid_with_problem() {
    let s = setup("plugins-bad");
    put_plugin(&s.plugins_dir, "bad", "{ name: , }");
    let (status, _, body) = get(&s.app, "/plugins").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["doctor"]["invalid"], 1);
    assert_eq!(body["doctor"]["all_good"], false);
    let p = &body["plugins"][0];
    assert_eq!(p["state"], "invalid");
    let problem = p["problem"].as_str().expect("problem reason");
    assert!(!problem.is_empty(), "要给出原因");
    assert!(problem.contains("tcn-plugin.json5"), "{problem}");
}

#[tokio::test]
async fn patch_plugin_disable_then_enable_updates_state_file() {
    let s = setup("plugins-toggle");
    put_plugin(&s.plugins_dir, "omp", &fine("omp"));
    put_plugin(&s.plugins_dir, "codex", &fine("codex"));

    let (status, body) = patch(&s.app, "/plugins/omp", json!({ "enabled": false })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "omp");
    assert_eq!(body["state"], "disabled");
    assert_eq!(body["enabled"], false);
    let state_file = s.plugins_dir.join("plugins.state.json");
    assert!(state_file.exists(), "状态文件应出现");
    assert!(
        fs::read_to_string(&state_file)
            .expect("state")
            .contains("false")
    );

    let (_, _, list) = get(&s.app, "/plugins").await;
    assert_eq!(list["doctor"]["disabled"], 1);
    assert_eq!(list["doctor"]["ready"], 1);

    let (status, body) = patch(&s.app, "/plugins/omp", json!({ "enabled": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "ready");
    assert_eq!(body["enabled"], true);
    assert!(!state_file.exists(), "全开时状态文件应消失");
}

#[tokio::test]
async fn patch_unknown_plugin_is_404() {
    let s = setup("plugins-404");
    let (status, _) = patch(&s.app, "/plugins/nope", json!({ "enabled": false })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn disabled_plugin_is_refused_on_translate_until_reenabled() {
    let s = setup("plugins-refuse");
    put_plugin(&s.plugins_dir, "omp", &fine("omp"));
    let text = "A sentence that is long enough to be translated.";
    let (status, body) = patch(&s.app, "/plugins/omp", json!({ "enabled": false })).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // 显式署名、rid 前缀推断、单段、批量:四条路都要拦
    for (path, body) in [
        (
            "/translate",
            json!({ "plugin": "omp", "text": text, "rid": "omp-text-1" }),
        ),
        ("/translate", json!({ "text": text, "rid": "omp-text-2" })),
        (
            "/translate/batch",
            json!({ "plugin": "omp", "texts": [text], "rids": ["omp-text-3"] }),
        ),
        (
            "/translate/batch",
            json!({ "texts": [text], "rids": ["omp-text-4"] }),
        ),
    ] {
        let (status, _, body) = request(&s.app, Method::POST, path, Some(body), &[]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["error"], "plugin disabled");
        assert_eq!(body["plugin"], "omp");
    }
    let (_, _, listed) = get(&s.app, "/records").await;
    assert_eq!(listed["total"], 0, "被拦下的请求不落记录");

    // 别的插件、没登记清单的插件都不受影响
    for (plugin, rid) in [("codex", "codex-1"), ("unregistered", "unregistered-1")] {
        let (status, _, body) = request(
            &s.app,
            Method::POST,
            "/translate",
            Some(json!({ "plugin": plugin, "text": text, "rid": rid })),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{plugin}: {body}");
    }

    patch(&s.app, "/plugins/omp", json!({ "enabled": true })).await;
    let (status, _, body) = request(
        &s.app,
        Method::POST,
        "/translate",
        Some(json!({ "plugin": "omp", "text": text, "rid": "omp-text-5" })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

// ---------- /records ----------

#[tokio::test]
async fn records_lists_filters_limits_and_counts_by_plugin() {
    let s = setup("records-list");
    s.recorder.write(&rec("r1", "omp", "fake")).expect("write");
    s.recorder
        .write(&rec("r2", "codex", "fake"))
        .expect("write");
    s.recorder.write(&rec("r3", "omp", "cache")).expect("write");

    let (status, _, body) = get(&s.app, "/records").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["records"].as_array().expect("records").len(), 3);
    assert_eq!(body["total"], 3);
    assert_eq!(body["by_plugin"]["omp"], 2);
    assert_eq!(body["by_plugin"]["codex"], 1);
    assert!(body.get("unavailable").is_none());

    let (_, _, filtered) = get(&s.app, "/records?plugin=codex").await;
    let list = filtered["records"].as_array().expect("filtered");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["plugin"], "codex");
    assert_eq!(filtered["total"], 1);

    let (_, _, limited) = get(&s.app, "/records?limit=2").await;
    assert_eq!(
        limited["records"].as_array().expect("limited").len(),
        2,
        "limit 生效"
    );
}

#[tokio::test]
async fn records_search_hits_and_rejects_empty_query() {
    let s = setup("records-search");
    s.recorder
        .write(&rec("browser-1", "omp", "fake"))
        .expect("write");
    s.recorder
        .write(&rec("other-2", "codex", "fake"))
        .expect("write");

    let (status, _, body) = get(&s.app, "/records/search?q=browser&limit=20").await;
    assert_eq!(status, StatusCode::OK);
    let hits = body["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["rid"], "browser-1");

    let (status, _, _) = get(&s.app, "/records/search?q=").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn records_unavailable_is_200_with_reason_not_500() {
    let opts = AppOptions {
        records: None,
        records_unavailable: Some("disk full".into()),
        ..Default::default()
    };
    let app = app_with_options(
        Arc::new(Config::default()),
        Arc::new(FakeEngine),
        Store::ephemeral(),
        opts,
    );
    let (status, _, body) = get(&app, "/records").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["records"], json!([]));
    assert!(
        body["unavailable"]
            .as_str()
            .expect("unavailable reason")
            .contains("disk full")
    );
}

#[tokio::test]
async fn translate_appends_a_record() {
    let s = setup("records-translate");
    let (status, _, body) = request(
        &s.app,
        Method::POST,
        "/translate",
        Some(json!({ "plugin": "omp", "text": "A sentence that is long enough to be translated.", "rid": "tr-1" })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, listed) = get(&s.app, "/records").await;
    assert_eq!(listed["total"], 1, "translate 之后记录多了一条");
    assert_eq!(listed["records"][0]["rid"], "tr-1");
    assert_eq!(listed["records"][0]["plugin"], "omp");
    assert_eq!(listed["records"][0]["engine"], "fake");
}

// ---------- /status ----------

#[tokio::test]
async fn status_reports_gateway_config_plugins_cache_records() {
    let s = setup("status");
    put_plugin(&s.plugins_dir, "omp", &fine("omp"));
    put_plugin(&s.plugins_dir, "codex", &fine("codex"));
    s.recorder.write(&rec("r1", "omp", "fake")).expect("write");

    let (status, _, body) = get(&s.app, "/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["gateway"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["gateway"]["protocol"], 1);
    assert!(body["gateway"]["uptime_s"].as_f64().expect("uptime_s") >= 0.0);
    assert!(body["config"]["version"].is_string());
    assert_eq!(
        body["config"]["path"],
        s.config_path.to_string_lossy().as_ref()
    );
    assert_eq!(body["plugins"]["count"], 2);
    assert_eq!(body["plugins"]["ready"], 2);
    assert_eq!(body["plugins"]["all_good"], true);
    assert!(body["cache"]["entries"].is_number(), "cache.entries 是数字");
    assert_eq!(body["records"]["count"], 1);
    assert_eq!(body["records"]["available"], true);
}

// ---------- 改了引擎配置,引擎必须真的换 ----------
// 之前 PATCH 重建 pipeline 时复用旧引擎:用户在界面填了模型地址,以为生效了,其实没有。

#[tokio::test]
async fn patching_engine_config_rebuilds_the_engine() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = std::env::temp_dir().join(format!("tcn-admin-engine-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let cfg_path = dir.join("config.json5");
    let mut cfg = tcn_gateway::config::Config::default();
    cfg.translator.free = false;
    cfg.translator.base_url = String::new();
    std::fs::write(
        &cfg_path,
        format!("// c\n{}", serde_json::to_string_pretty(&cfg).unwrap()),
    )
    .expect("write config");

    let built = Arc::new(AtomicUsize::new(0));
    let b = built.clone();
    let factory: tcn_gateway::http::EngineFactory =
        Arc::new(move |c: &tcn_gateway::config::Config| {
            b.fetch_add(1, Ordering::SeqCst);
            Arc::new(tcn_gateway::engine::engines_for(c))
        });
    let opts = tcn_gateway::http::AppOptions {
        config_path: Some(cfg_path.clone()),
        engine_factory: Some(factory),
        ..Default::default()
    };
    let engine = Arc::new(tcn_gateway::engine::engines_for(&cfg));
    let app = tcn_gateway::http::app_with_options(
        Arc::new(cfg),
        engine,
        tcn_gateway::router::Store::ephemeral(),
        opts,
    );
    assert_eq!(
        built.load(Ordering::SeqCst),
        0,
        "启动不经过工厂(引擎是外面传进来的)"
    );

    let (status, _) = patch(
        &app,
        "/config",
        serde_json::json!({ "set": { "translator.base_url": "http://127.0.0.1:9/v1" } }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        built.load(Ordering::SeqCst),
        1,
        "改了引擎配置 → 工厂被调用一次,引擎按新配置重建"
    );
}

#[tokio::test]
async fn patching_non_engine_config_does_not_rebuild_the_engine() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = std::env::temp_dir().join(format!("tcn-admin-noengine-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let cfg_path = dir.join("config.json5");
    let mut cfg = tcn_gateway::config::Config::default();
    cfg.translator.free = false;
    std::fs::write(
        &cfg_path,
        format!("// c\n{}", serde_json::to_string_pretty(&cfg).unwrap()),
    )
    .expect("write config");

    let built = Arc::new(AtomicUsize::new(0));
    let b = built.clone();
    let factory: tcn_gateway::http::EngineFactory =
        Arc::new(move |c: &tcn_gateway::config::Config| {
            b.fetch_add(1, Ordering::SeqCst);
            Arc::new(tcn_gateway::engine::engines_for(c))
        });
    let opts = tcn_gateway::http::AppOptions {
        config_path: Some(cfg_path.clone()),
        engine_factory: Some(factory),
        ..Default::default()
    };
    let engine = Arc::new(tcn_gateway::engine::engines_for(&cfg));
    let app = tcn_gateway::http::app_with_options(
        Arc::new(cfg),
        engine,
        tcn_gateway::router::Store::ephemeral(),
        opts,
    );
    let (status, _) = patch(
        &app,
        "/config",
        serde_json::json!({ "set": { "policy.min_chars": 9 } }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(built.load(Ordering::SeqCst), 0, "只改策略 → 不重建引擎");
}

// ---------- /status 要带概览页首屏要的全部东西 ----------
// 概览页一打开就要:三个数(译文总数 / 缓存命中率 / P50 耗时)+ 最近一条译文。不该让界面再拼三个请求。

#[tokio::test]
async fn status_carries_overview_numbers_and_last_record() {
    let dir = std::env::temp_dir().join(format!("tcn-status-ov-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut cfg = tcn_gateway::config::Config::default();
    cfg.translator.free = false;
    cfg.translator.base_url = String::new();
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let opts = tcn_gateway::http::AppOptions {
        records: Some(Arc::new(rec)),
        ..Default::default()
    };
    let engine: Arc<dyn tcn_gateway::router::Engine> = Arc::new(FakeEngine);
    let app = tcn_gateway::http::app_with_options(
        Arc::new(cfg),
        engine,
        tcn_gateway::router::Store::ephemeral(),
        opts,
    );

    // 三条:两条译出(一条命中缓存)、一条跳过
    let t1 = "The build finished without errors, and all three checks passed.";
    let t2 = "Below is the command that reproduces the verification locally:";
    post_t(&app, "omp", t1).await;
    post_t(&app, "omp", t2).await;
    post_t(&app, "omp", "已经是中文的段落。").await;

    let (_, _, body) = get(&app, "/status").await;
    let ov = &body["overview"];
    assert_eq!(ov["total"], 3, "total records: {ov}");
    assert_eq!(ov["translated"], 2);
    assert_eq!(ov["skipped"], 1);
    assert_eq!(ov["missed"], 0);
    assert_eq!(ov["cached"], 0, "ephemeral store never caches: {ov}");
    assert!(ov["hit_rate"].is_number(), "hit_rate is a number: {ov}");
    assert!(ov["p50_ms"].is_u64(), "p50: {ov}");
    let last = &body["last"];
    assert!(last.is_object(), "status carries the last record: {body}");
    assert_eq!(last["plugin"], "omp");
    // 最后一条是被跳过的(中文):没有译文,所以也不指向缓存
    assert!(
        last["cache_key"].is_null(),
        "a skipped record has no cache_key: {last}"
    );
    assert!(
        last["outcome"]["kind"] == "skip",
        "the last one was skipped: {last}"
    );
    assert!(
        last["src"].is_string(),
        "…but the status still tells you what it was: {last}"
    );
}

#[tokio::test]
async fn status_with_no_records_has_zeros_and_null_last() {
    let dir = std::env::temp_dir().join(format!("tcn-status-empty-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut cfg = tcn_gateway::config::Config::default();
    cfg.translator.free = false;
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let opts = tcn_gateway::http::AppOptions {
        records: Some(Arc::new(rec)),
        ..Default::default()
    };
    let app = tcn_gateway::http::app_with_options(
        Arc::new(cfg.clone()),
        Arc::new(tcn_gateway::engine::engines_for(&cfg)),
        tcn_gateway::router::Store::ephemeral(),
        opts,
    );
    let (_, _, body) = get(&app, "/status").await;
    let ov = &body["overview"];
    assert_eq!(ov["total"], 0);
    assert_eq!(ov["p50_ms"], serde_json::Value::Null, "no records → no p50");
    assert!(body["last"].is_null(), "no records → last is null");
}

async fn post_t(app: &Router, plugin: &str, text: &str) {
    let (_, _, _) = request(
        app,
        Method::POST,
        "/translate",
        Some(serde_json::json!({ "plugin": plugin, "text": text })),
        &[],
    )
    .await;
}

/// 按缓存键取「原文 → 译文」:记录页和读数卡靠它。
#[tokio::test]
async fn text_by_cache_key_returns_source_and_translation() {
    let dir = std::env::temp_dir().join(format!("tcn-text-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let cache = tcn_gateway::Cache::open(&dir.join("c.db"), 30.0).expect("cache");
    let src = "A sentence that lives in the cache, long enough to be translated.";
    let key = tcn_gateway::cache_key("v1", src);
    cache
        .put(&key, "free", "存在缓存里的译文。", src)
        .expect("put");
    let store = tcn_gateway::router::Store::persistent(cache);
    let cfg = Arc::new(tcn_gateway::config::Config::default());
    let engine = Arc::new(tcn_gateway::engine::engines_for(&cfg));
    let opts = tcn_gateway::http::AppOptions {
        ..Default::default()
    };
    let app = tcn_gateway::http::app_with_options(cfg, engine, store, opts);
    let (status, _, body) = get(&app, &format!("/records/text/{key}")).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body["src"], src);
    assert_eq!(body["zh"], "存在缓存里的译文。");
    let (status, _, _) = get(&app, "/records/text/does-not-exist").await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
}

// ---------- PATCH 一个文件里没有的键 ----------
// 用户手写最小配置(只写两三个键),其余靠默认值 —— 界面上其他开关不能是摆设。

async fn minimal_app(tag: &str, body: &str) -> (Router, PathBuf) {
    let dir = tmp(tag);
    let cfg_path = dir.join("config.json5");
    std::fs::write(&cfg_path, body).expect("write");
    let cfg = Arc::new(tcn_gateway::config::load(&cfg_path).expect("load"));
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine);
    let opts = tcn_gateway::http::AppOptions {
        config_path: Some(cfg_path.clone()),
        ..Default::default()
    };
    (
        tcn_gateway::http::app_with_options(
            cfg,
            engine,
            tcn_gateway::router::Store::ephemeral(),
            opts,
        ),
        cfg_path,
    )
}

#[tokio::test]
async fn patch_adds_a_missing_key_into_its_existing_section() {
    let (app, path) = minimal_app(
        "add-key",
        "{\n  // 最小配置\n  gateway: {\n    port: 18080,\n  },\n}\n",
    )
    .await;
    let (status, body) = patch(
        &app,
        "/config",
        serde_json::json!({ "set": { "display.translate_code": true } }),
    )
    .await;
    assert_eq!(
        status,
        axum::http::StatusCode::OK,
        "文件里没有这个键也要能改: {body}"
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("translate_code: true"),
        "键被加进去了: {text}"
    );
    assert!(text.contains("// 最小配置"), "原有注释没丢: {text}");
    assert!(text.contains("port: 18080"), "原有的键没动: {text}");
    // 段是新建设的
    assert!(text.contains("display: {"), "新段: {text}");
    let (_, _, body) = get(&app, "/config").await;
    assert_eq!(body["config"]["display"]["translate_code"], true);
}

#[tokio::test]
async fn patch_adds_a_key_to_a_section_that_already_exists() {
    let (app, path) = minimal_app(
        "add-to-section",
        "{\n  policy: {\n    min_chars: 6,\n  },\n}\n",
    )
    .await;
    let (status, _) = patch(
        &app,
        "/config",
        serde_json::json!({ "set": { "policy.min_words": 1 } }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("min_words: 1"), "{text}");
    assert!(text.contains("min_chars: 6"), "{text}");
    assert_eq!(
        text.matches("policy:").count(),
        1,
        "不能建出第二个 policy 段: {text}"
    );
}

#[tokio::test]
async fn patch_adds_a_nested_key_for_fallback() {
    let (app, path) = minimal_app(
        "add-nested",
        "{\n  gateway: {\n    port: 18080,\n  },\n  translator: {\n    free: true,\n  },\n}\n",
    )
    .await;
    let (status, body) = patch(
        &app,
        "/config",
        serde_json::json!({ "set": { "translator.fallback.base_url": "http://127.0.0.1:9/v1" } }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("fallback: {"), "嵌套段被建出来: {text}");
    assert!(
        text.contains("base_url: \"http://127.0.0.1:9/v1\""),
        "{text}"
    );
    // 加完之后能被读回来 —— 写出去的必须是合法 JSON5
    let back = tcn_gateway::config::load(&path).expect("must still parse");
    assert_eq!(back.translator.fallback.base_url, "http://127.0.0.1:9/v1");
}

#[tokio::test]
async fn patch_many_missing_keys_at_once_still_parses() {
    let (app, path) = minimal_app("add-many", "{\n  gateway: {\n    port: 18080,\n  },\n}\n").await;
    let (status, body) = patch(
        &app,
        "/config",
        serde_json::json!({ "set": {
        "display.mode": "zh_only", "display.translate_code": true, "policy.min_words": 1,
        "scheduler.max_concurrency": 3, "translator.free_timeout_s": 5.0, "records.level": "debug",
    } }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    let text = std::fs::read_to_string(&path).unwrap();
    let back = tcn_gateway::config::load(&path)
        .unwrap_or_else(|e| panic!("written config must parse: {e}\n{text}"));
    assert_eq!(back.display.mode, tcn_gateway::config::Mode::ZhOnly);
    assert!(back.display.translate_code);
    assert_eq!(back.policy.min_words, 1);
    assert_eq!(back.scheduler.max_concurrency, 3);
    assert_eq!(back.translator.free_timeout_s, 5.0);
    assert_eq!(back.records.level, "debug");
}

#[tokio::test]
async fn patch_into_a_compact_one_line_config_is_refused_with_a_way_out() {
    // `{ a: 1 }` 全在一行时,没法可靠地往段里插行。不假装支持:明确拒绝,并告诉用户怎么办。
    let (app, path) = minimal_app("compact", "{ gateway: { port: 18080 }, }\n").await;
    let before = std::fs::read_to_string(&path).unwrap();
    let (status, body) = patch(
        &app,
        "/config",
        serde_json::json!({ "set": { "display.translate_code": true } }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().unwrap_or("");
    assert!(msg.contains("write-defaults"), "要告诉用户出路: {msg}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before,
        "文件一个字节都不动"
    );
}

// ---------- 记录页要显示「原文 → 译文」:一次请求全带上,不要每行再查 ----------

#[tokio::test]
async fn records_with_text_carries_source_and_translation_from_the_cache() {
    let dir = tmp("with-text");
    let cache = tcn_gateway::Cache::open(&dir.join("c.db"), 30.0).expect("cache");
    let store = tcn_gateway::router::Store::persistent(cache);
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let cfg = Arc::new(tcn_gateway::config::Config::default());
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine);
    let opts = tcn_gateway::http::AppOptions {
        records: Some(Arc::new(rec)),
        ..Default::default()
    };
    let app = tcn_gateway::http::app_with_options(cfg, engine, store, opts);

    let src = "A record whose source lives in the cache, long enough to translate.";
    let (_, _, _) = request(
        &app,
        Method::POST,
        "/translate",
        Some(serde_json::json!({ "plugin": "omp", "text": src })),
        &[],
    )
    .await;
    let (_, _, _) = request(
        &app,
        Method::POST,
        "/translate",
        Some(serde_json::json!({ "plugin": "omp", "text": "这一段本来就是中文。" })),
        &[],
    )
    .await;

    let (status, _, body) = get(&app, "/records?with_text=1").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    let rows = body["records"].as_array().expect("records");
    assert_eq!(rows.len(), 2);
    let ok = rows
        .iter()
        .find(|r| r["outcome"]["kind"] == "ok")
        .expect("translated row");
    assert_eq!(ok["src"], src, "原文从缓存库取");
    assert!(
        ok["zh"].as_str().is_some_and(|z| z.contains("译")),
        "译文也从缓存: {}",
        ok["zh"]
    );
    let skipped = rows
        .iter()
        .find(|r| r["outcome"]["kind"] == "skip")
        .expect("skipped row");
    assert_eq!(
        skipped["src"], "这一段本来就是中文。",
        "跳过的只有 src_head"
    );
    assert!(skipped["zh"].is_null(), "跳过的没有译文");
}

#[tokio::test]
async fn records_without_with_text_do_not_carry_text() {
    // 默认不带内容:记录接口也可以被不想看会话内容的地方调用
    let dir = tmp("no-text");
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let cfg = Arc::new(tcn_gateway::config::Config::default());
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine);
    let opts = tcn_gateway::http::AppOptions {
        records: Some(Arc::new(rec)),
        ..Default::default()
    };
    let app = tcn_gateway::http::app_with_options(
        cfg,
        engine,
        tcn_gateway::router::Store::ephemeral(),
        opts,
    );
    let _ = request(&app, Method::POST, "/translate", Some(serde_json::json!({ "plugin": "omp", "text": "Some english sentence long enough to be translated here." })), &[]).await;
    let (_, _, body) = get(&app, "/records").await;
    let row = &body["records"][0];
    assert!(
        row.get("src").is_none() && row.get("zh").is_none(),
        "no text unless asked: {row}"
    );
    assert!(row["cache_key"].is_string(), "but the key is there");
}

// ---------- 搜索要能搜原文和译文 ----------
// 记录里不存原文(契约)。所以「按原文 / 译文搜」要查缓存库,再用键反查记录。

#[tokio::test]
async fn records_search_finds_by_source_or_translation_via_the_cache() {
    let dir = tmp("search-text");
    let cache = tcn_gateway::Cache::open(&dir.join("c.db"), 30.0).expect("cache");
    let store = tcn_gateway::router::Store::persistent(cache);
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let cfg = Arc::new(tcn_gateway::config::Config::default());
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine);
    let opts = tcn_gateway::http::AppOptions {
        records: Some(Arc::new(rec)),
        ..Default::default()
    };
    let app = tcn_gateway::http::app_with_options(cfg, engine, store, opts);
    let src = "The deployment finished and every integration test turned green, thankfully.";
    let _ = request(
        &app,
        Method::POST,
        "/translate",
        Some(serde_json::json!({ "plugin": "omp", "text": src })),
        &[],
    )
    .await;

    // 按原文里的词
    let (status, _, body) = get(&app, "/records/search?q=deployment").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    let hits = body["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1, "按原文搜得到: {body}");
    assert_eq!(hits[0]["src"], src);
    // 按译文里的词(假引擎返回「译文。」)
    let (_, _, body) = get(&app, "/records/search?q=%E8%AF%91%E6%96%87").await; // 译文
    assert_eq!(
        body["hits"].as_array().unwrap().len(),
        1,
        "按译文搜得到: {body}"
    );
    // 元数据照样能搜
    let (_, _, body) = get(&app, "/records/search?q=omp").await;
    assert_eq!(
        body["hits"].as_array().unwrap().len(),
        1,
        "按插件名搜得到: {body}"
    );
    // 搜不到就是空
    let (_, _, body) = get(&app, "/records/search?q=zzz-nothing").await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn records_search_still_works_without_a_cache() {
    // 没有持久缓存时,搜索退回只搜元数据 —— 不能 500
    let dir = tmp("search-nocache");
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let cfg = Arc::new(tcn_gateway::config::Config::default());
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine);
    let opts = tcn_gateway::http::AppOptions {
        records: Some(Arc::new(rec)),
        ..Default::default()
    };
    let app = tcn_gateway::http::app_with_options(
        cfg,
        engine,
        tcn_gateway::router::Store::ephemeral(),
        opts,
    );
    let _ = request(&app, Method::POST, "/translate", Some(serde_json::json!({ "plugin": "dsh", "text": "Any english sentence that is long enough to translate." })), &[]).await;
    let (status, _, body) = get(&app, "/records/search?q=dsh").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body["hits"].as_array().unwrap().len(), 1, "{body}");
}

// ---------------------------------------------------------------------------
// 插件契约:七个宿主插件只读 /config 的 policy / display / links / version
// 四个键(snake_case)。它们不读 registry。这个形状是插件与网关之间唯一的
// 配置契约,改它之前先让七个插件的读取代码跟上。
// ---------------------------------------------------------------------------

#[tokio::test]
async fn config_carries_the_plugin_facing_policy_block() {
    let app = setup("plugin-policy").app;
    let (status, _, body) = get(&app, "/config").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let policy = &body["policy"];
    for key in [
        "min_chars",
        "min_words",
        "han_run",
        "word_run",
        "element_min_chars",
        "request_timeout_s",
    ] {
        assert!(
            policy[key].is_number(),
            "policy.{key} must be a number for plugins, got {policy}"
        );
    }
    assert!(
        body["version"].is_string() && !body["version"].as_str().unwrap().is_empty(),
        "version must be a non-empty string, got {}",
        body["version"]
    );
}

#[tokio::test]
async fn config_carries_the_plugin_facing_display_and_links_blocks() {
    let app = setup("plugin-display").app;
    let (_, _, body) = get(&app, "/config").await;
    let display = &body["display"];
    for key in [
        "mode",
        "style",
        "translate_code",
        "translate_thinking",
        "max_chars",
        "dsh_form",
    ] {
        assert!(!display[key].is_null(), "display.{key} missing: {display}");
    }
    assert!(
        matches!(
            display["dsh_form"].as_str(),
            Some("card" | "button" | "both" | "off")
        ),
        "display.dsh_form must be one of the four plugin-known values, got {}",
        display["dsh_form"]
    );
    assert!(
        matches!(
            display["mode"].as_str(),
            Some("bilingual" | "zh_only" | "off")
        ),
        "display.mode must be one of the three plugin-known values, got {}",
        display["mode"]
    );
    assert!(
        matches!(
            display["style"].as_str(),
            Some("card" | "inline" | "compact")
        ),
        "display.style must be one of the three plugin-known values, got {}",
        display["style"]
    );
    let links = &body["links"];
    assert!(links["enabled"].is_boolean(), "{links}");
    assert!(links["providers"].is_array(), "{links}");
}

#[tokio::test]
async fn config_plugin_block_follows_the_config_file() {
    // 插件读到的值必须跟着配置文件走:改了 min_words,/config 里就是新值。
    let s = setup("plugin-follows");
    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "policy.min_words": 1, "display.translate_code": true } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, body) = get(&s.app, "/config").await;
    assert_eq!(body["policy"]["min_words"], json!(1), "{body}");
    assert_eq!(body["display"]["translate_code"], json!(true), "{body}");
}

// 页面注入守护进程(orca-injector 的 daemon.js)不读配置文件,只问网关:
// 它要的字段由 /config 的 inject 段下发。
#[tokio::test]
async fn config_carries_the_injector_daemon_block() {
    let app = setup("inject-block").app;
    let (_, _, body) = get(&app, "/config").await;
    let inject = &body["inject"];
    let hosts = inject["hosts"]
        .as_array()
        .unwrap_or_else(|| panic!("inject.hosts must be an array: {inject}"));
    assert!(!hosts.is_empty(), "inject.hosts must not be empty");
    for h in hosts {
        assert!(h["name"].is_string() && !h["name"].as_str().unwrap().is_empty());
        assert!(h["cdp_url"].is_string(), "{}", h);
        assert!(h["url_match"].is_string(), "{}", h);
    }
    // 默认清单里有 orca 和 workbuddy:这是 daemon 的两个内置宿主
    let names: Vec<&str> = hosts.iter().filter_map(|h| h["name"].as_str()).collect();
    assert!(names.contains(&"orca"), "{names:?}");
    assert!(names.contains(&"workbuddy"), "{names:?}");
    assert!(inject["poll_interval_s"].is_number(), "{inject}");
    // daemon 自己的日志设置也在这一段里
    assert!(inject["log"]["dir"].is_string(), "{inject}");
    assert!(inject["log"]["max_bytes"].is_number(), "{inject}");
}

#[tokio::test]
async fn inject_host_can_be_changed_through_the_config_file() {
    let s = setup("inject-patch");
    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "inject.poll_interval_s": 5 } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, body) = get(&s.app, "/config").await;
    let got = body["inject"]["poll_interval_s"]
        .as_f64()
        .unwrap_or_else(|| panic!("poll_interval_s must be a number: {body}"));
    assert_eq!(got, 5.0, "{body}");
}

#[tokio::test]
async fn file_only_entry_is_visible_but_rejected_by_patch() {
    // hosts 是对象数组:界面上显示它、说明在哪改,但不画控件;PATCH 一律 400 并指出路
    let s = setup("inject-file-only");
    let (_, _, body) = get(&s.app, "/config").await;
    let entry = body["registry"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["pointer"] == "/inject/hosts")
        .expect("hosts must be in the registry (visible)");
    assert_eq!(entry["control"], json!("file-only"), "{entry}");
    // 值本身仍然下发:daemon 要读它
    assert!(body["inject"]["hosts"].is_array(), "{body}");

    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "inject.hosts": [{ "name": "x", "cdp_url": "http://127.0.0.1:1", "url_match": "." }] } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("config file"),
        "must point at the config file: {body}"
    );
    // 文件没被改
    let (_, _, after) = get(&s.app, "/config").await;
    let names: Vec<&str> = after["inject"]["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["name"].as_str())
        .collect();
    assert_eq!(names, vec!["orca", "workbuddy"], "{after}");
}

// ---------------------------------------------------------------------------
// `plugin` 是可选的。协议 1 已定稿:七个宿主插件发 /translate 时都不带 plugin,
// 只带 rid(前缀是自己的名字)。归因缺了应该记成「未知」,不能让请求失败。
// ---------------------------------------------------------------------------

const SENTENCE: &str = "The build finished without errors, and all three checks passed.";

async fn translate_body(app: &Router, body: Value) -> (StatusCode, Value) {
    let (status, _, json) = request(app, Method::POST, "/translate", Some(body), &[]).await;
    (status, json)
}

#[tokio::test]
async fn translate_without_plugin_is_accepted() {
    // omp / dsh 的页面脚本就是这样发的:{text, rid}
    let app = setup("plugin-opt").app;
    let (status, body) =
        translate_body(&app, json!({ "text": SENTENCE, "rid": "omp-text-3" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["zh"].is_string(), "{body}");
}

#[tokio::test]
async fn plugin_is_inferred_from_the_rid_prefix() {
    // 推断只认插件目录里真实存在的插件:先装上 hermes
    let s = setup("plugin-infer");
    put_plugin(&s.plugins_dir, "hermes", &fine("hermes"));
    let (status, _) = translate_body(
        &s.app,
        json!({ "text": SENTENCE, "rid": "hermes-text-1.2" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // 记录里的 plugin 是从 rid 推出来的,按它过滤能筛到这条
    let (_, _, recs) = get(&s.app, "/records?plugin=hermes").await;
    let n = recs["records"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(n, 1, "{recs}");
    let (_, _, other) = get(&s.app, "/records?plugin=omp").await;
    assert_eq!(
        other["records"].as_array().map(Vec::len).unwrap_or(0),
        0,
        "{other}"
    );
}

#[tokio::test]
async fn gateway_generated_rid_is_not_attributed_to_a_plugin() {
    // 没有 rid 时网关自己生成 gw-<n>。`gw` 不是插件,不能被归因。
    let s = setup("plugin-gw");
    put_plugin(&s.plugins_dir, "omp", &fine("omp"));
    let (status, body) = translate_body(&s.app, json!({ "text": SENTENCE })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rid = body["rid"].as_str().unwrap_or("");
    assert!(rid.starts_with("gw-"), "{body}");
    let (_, _, recs) = get(&s.app, "/records?plugin=gw").await;
    assert_eq!(
        recs["records"].as_array().map(Vec::len).unwrap_or(0),
        0,
        "gw-<n> must not be attributed to a plugin called gw: {recs}"
    );
    let (_, _, all) = get(&s.app, "/records").await;
    let attributed: Vec<&str> = all["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["plugin"].as_str().unwrap_or(""))
        .collect();
    assert!(attributed.iter().all(|p| p.is_empty()), "{attributed:?}");
}

#[tokio::test]
async fn explicit_plugin_wins_over_the_rid_prefix() {
    let s = setup("plugin-explicit");
    let (status, _) = translate_body(
        &s.app,
        json!({ "plugin": "codex", "text": SENTENCE, "rid": "gw-8" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, recs) = get(&s.app, "/records?plugin=codex").await;
    assert_eq!(
        recs["records"].as_array().map(Vec::len).unwrap_or(0),
        1,
        "{recs}"
    );
}

#[tokio::test]
async fn unknown_prefix_and_no_plugin_records_nothing() {
    // 推不出来、也没说:记录里的 plugin 留空,请求照常成功。
    // 「推不出来」= rid 的前缀不是一个合法插件名(这里含大写和点)。
    let s = setup("plugin-none");
    let (status, _) =
        translate_body(&s.app, json!({ "text": SENTENCE, "rid": "Turn.abc-1" })).await;
    assert_eq!(status, StatusCode::OK);
    let (status2, _) = translate_body(
        &s.app,
        json!({ "text": "A second english sentence, different from the first one." }),
    )
    .await;
    assert_eq!(status2, StatusCode::OK);
    let (_, _, recs) = get(&s.app, "/records").await;
    let plugins: Vec<&str> = recs["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["plugin"].as_str().unwrap_or(""))
        .collect();
    assert!(plugins.iter().all(|p| p.is_empty()), "{plugins:?}");
}

#[tokio::test]
async fn hostile_plugin_name_is_still_rejected() {
    // 不清洗、不猜测:带非法字符的 plugin 整个拒掉(防日志注入)
    let app = setup("plugin-hostile").app;
    let (status, body) = translate_body(
        &app,
        json!({ "plugin": "x\"}\n{\"level\":\"error", "text": SENTENCE }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn batch_without_plugin_is_accepted_and_keeps_rids() {
    // Codex / Claude / Hermes / dsh 的批量请求:{texts, rids},没有 plugin
    let app = setup("plugin-opt-batch").app;
    let (status, _, body) = request(
        &app,
        Method::POST,
        "/translate/batch",
        Some(json!({
            "texts": [SENTENCE, "Another english sentence that is long enough to translate."],
            "rids": ["codex-56ae4beb.1", "codex-56ae4beb.2"]
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["items"].as_array().expect("results");
    assert_eq!(results.len(), 2, "{body}");
    assert_eq!(results[0]["rid"], json!("codex-56ae4beb.1"), "{body}");
}

// ---------- display.dsh_form:dsh 插件从 GET /config 的 display 段读它 ----------

#[tokio::test]
async fn patch_rejects_invalid_dsh_form_and_leaves_the_file_alone() {
    let s = setup("patch-dsh-form-bad");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(
        &s.app,
        "/config",
        json!({ "set": { "display.dsh_form": "wat" } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().expect("error");
    assert!(msg.contains("display.dsh_form"), "指出哪个键: {msg}");
    assert!(
        msg.contains("card | button | both | off"),
        "列出合法值: {msg}"
    );
    assert_eq!(
        fs::read_to_string(&s.config_path).expect("read config"),
        before
    );
}

#[tokio::test]
async fn dsh_form_reaches_the_plugin_facing_display_block_and_roundtrips_through_patch() {
    let s = setup("patch-dsh-form");
    // 配置文件里没写这个键:插件读到的是默认值
    let (_, _, body) = get(&s.app, "/config").await;
    assert_eq!(body["display"]["dsh_form"], "card", "{}", body["display"]);
    for v in ["button", "both", "off", "card"] {
        let (status, body) = patch(
            &s.app,
            "/config",
            json!({ "set": { "display.dsh_form": v } }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}: {body}");
        let (_, _, fresh) = get(&s.app, "/config").await;
        assert_eq!(fresh["display"]["dsh_form"], v, "插件读的段");
        assert_eq!(fresh["config"]["display"]["dsh_form"], v, "界面读的段");
    }
    let text = fs::read_to_string(&s.config_path).expect("read config");
    assert!(
        text.contains("dsh_form: \"card\""),
        "写回了配置文件: {text}"
    );
}

// ---------- translate_code 开时,记录里的缓存键要跟上路由层的模式键 ----------

#[tokio::test]
async fn records_of_translate_code_requests_find_their_text_in_the_cache() {
    // 路由层按模式写缓存(v4c 键);记录里存的键若还是整块模式的键,记录页就取不到原文 / 译文
    let dir = tmp("with-text-code");
    let cache = tcn_gateway::Cache::open(&dir.join("c.db"), 30.0).expect("cache");
    let store = tcn_gateway::router::Store::persistent(cache);
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let mut cfg = tcn_gateway::config::Config::default();
    cfg.display.translate_code = true;
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine);
    let opts = tcn_gateway::http::AppOptions {
        records: Some(Arc::new(rec)),
        ..Default::default()
    };
    let app = tcn_gateway::http::app_with_options(Arc::new(cfg), engine, store, opts);

    let src = "```bash\n# Verify the build before you commit anything.\n```";
    let (_, _, _) = request(
        &app,
        Method::POST,
        "/translate",
        Some(json!({ "plugin": "omp", "text": src })),
        &[],
    )
    .await;

    let (status, _, body) = get(&app, "/records?with_text=1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ok = &body["records"][0];
    assert_eq!(ok["outcome"]["kind"], "ok", "{body}");
    assert_eq!(ok["src"], src, "原文按记录里的键从缓存库取: {ok}");
    assert_eq!(ok["zh"], "译文。", "译文也从缓存: {ok}");
}
