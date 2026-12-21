//! 管理界面用的端点:/config、/plugins、/records、/status。
//! 全部用 oneshot,不碰外网;配置 / 插件 / 记录目录都在临时目录。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::{
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use tcn_gateway::config::{self, Config};
use tcn_gateway::http::{app_with_options, AppOptions};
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
    Outcome { zh: Some("译文。".into()), attempts: vec![tcn_gateway::router::Attempt::ok("fake", 1)], engine: Some("fake".into()), ms: 1 }
}

impl Engine for FakeEngine {
    fn translate(&self, src: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = Outcome> + Send + '_>> {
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
    let recorder = Arc::new(Recorder::open(&records_dir, 10 * 1024 * 1024, 3).expect("open recorder"));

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
    let app = app_with_options(Arc::new(cfg), Arc::new(FakeEngine), Store::ephemeral(), opts);
    Setup { app, config_path, plugins_dir, recorder }
}

fn put_plugin(root: &Path, name: &str, manifest: &str) {
    let d = root.join(name);
    fs::create_dir_all(&d).expect("mkdir plugin");
    fs::write(d.join("tcn-plugin.json5"), manifest).expect("write manifest");
}

fn fine(name: &str) -> String {
    format!(r#"{{ name: "{name}", version: "0.1.0", host: "{name}", engine: "^0.2", protocol: 1 }}"#)
}

async fn request(app: &Router, method: Method, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = match body {
        Some(body) => b.header("content-type", "application/json").body(Body::from(body.to_string())).expect("request"),
        None => b.body(Body::empty()).expect("request"),
    };
    let res = app.clone().oneshot(req).await.expect("oneshot");
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let json = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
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
        ts: 1734500000.123,
        rid: rid.to_string(),
        plugin: plugin.to_string(),
        engine: engine.to_string(),
        ms: 123,
        cached: false,
        chars: 42,
        quality: Quality { placeholders_ok: true, refusal: false, changed: true },
        attempts: vec![Attempt { engine: engine.to_string(), ms: 123, result: "ok".to_string() }],
    }
}

// ---------- /config ----------

#[tokio::test]
async fn get_config_masks_secrets_and_reports_registry_and_version() {
    let s = setup("get-config");
    let (status, headers, body) = get(&s.app, "/config").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["config"]["translator"]["api_key"], "***", "api_key 必须打码");
    assert_eq!(body["config"]["translator"]["fallback"]["api_key"], "***");
    assert_eq!(
        body["registry"]["entries"].as_array().expect("registry entries").len(),
        registry::entries().len(),
        "registry 条目数 = entries().len()"
    );
    let version = body["version"].as_str().expect("version string");
    assert_eq!(version.len(), 16, "sha256 前 16 位");
    let etag = headers.get("etag").and_then(|v| v.to_str().ok()).expect("ETag header");
    assert!(etag.contains(version), "ETag 带版本: {etag}");
}

#[tokio::test]
async fn get_config_with_matching_etag_is_304() {
    let s = setup("etag");
    let (_, headers, body) = get(&s.app, "/config").await;
    let etag = headers.get("etag").and_then(|v| v.to_str().ok()).expect("etag").to_string();
    let (status, _, empty) = request(&s.app, Method::GET, "/config", None, &[("if-none-match", &etag)]).await;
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
        .replace("    mode: \"bilingual\", // 显示模式", "    mode: \"zh_only\", // 显示模式");
    assert_eq!(after, expected, "只改目标行,其他行和注释一字不动");

    let (_, _, fresh) = get(&s.app, "/config").await;
    assert_ne!(fresh["version"].as_str().expect("version"), old_version, "PATCH 后 version 变了");
    assert_eq!(fresh["config"]["policy"]["min_chars"], 10);
}

#[tokio::test]
async fn patch_config_invalid_choice_is_400_and_file_unchanged() {
    let s = setup("patch-choice");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(&s.app, "/config", json!({ "set": { "display.mode": "nope" } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().expect("error");
    assert!(msg.contains("display.mode"), "指出哪个键: {msg}");
    assert_eq!(fs::read_to_string(&s.config_path).expect("read config"), before);
}

#[tokio::test]
async fn patch_config_unknown_key_is_400() {
    let s = setup("patch-unknown");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(&s.app, "/config", json!({ "set": { "nope.key": 1 } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().expect("error");
    assert!(msg.contains("nope.key"), "列出未登记的键: {msg}");
    assert_eq!(fs::read_to_string(&s.config_path).expect("read config"), before);
}

#[tokio::test]
async fn patch_config_number_out_of_range_is_400() {
    let s = setup("patch-range");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(&s.app, "/config", json!({ "set": { "policy.min_chars": 0 } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body["error"].as_str().expect("error");
    assert!(msg.contains("policy.min_chars"), "指出哪个键: {msg}");
    assert_eq!(fs::read_to_string(&s.config_path).expect("read config"), before);
}

#[tokio::test]
async fn patch_config_secret_placeholder_keeps_value() {
    let s = setup("patch-secret");
    let before = fs::read_to_string(&s.config_path).expect("read config");
    let (status, body) = patch(&s.app, "/config", json!({ "set": { "translator.api_key": "***" } })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(fs::read_to_string(&s.config_path).expect("read config"), before, "*** 表示不改");
    assert_eq!(body["config"]["translator"]["api_key"], "***");
}

#[tokio::test]
async fn patch_config_without_config_path_is_503() {
    let app = app_with_options(Arc::new(Config::default()), Arc::new(FakeEngine), Store::ephemeral(), AppOptions::default());
    let (status, body) = patch(&app, "/config", json!({ "set": { "display.mode": "zh_only" } })).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test]
async fn patch_config_missing_file_is_400() {
    let dir = tmp("patch-missing");
    let missing = dir.join("nope.json5");
    let opts = AppOptions { config_path: Some(missing), ..Default::default() };
    let app = app_with_options(Arc::new(Config::default()), Arc::new(FakeEngine), Store::ephemeral(), opts);
    let (status, body) = patch(&app, "/config", json!({ "set": { "display.mode": "zh_only" } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().expect("error").contains("config file not found"));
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
    let omp = body["plugins"].as_array().unwrap().iter().find(|p| p["name"] == "omp").expect("omp");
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
    assert!(fs::read_to_string(&state_file).expect("state").contains("false"));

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

// ---------- /records ----------

#[tokio::test]
async fn records_lists_filters_limits_and_counts_by_plugin() {
    let s = setup("records-list");
    s.recorder.write(&rec("r1", "omp", "fake")).expect("write");
    s.recorder.write(&rec("r2", "codex", "fake")).expect("write");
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
    assert_eq!(limited["records"].as_array().expect("limited").len(), 2, "limit 生效");
}

#[tokio::test]
async fn records_search_hits_and_rejects_empty_query() {
    let s = setup("records-search");
    s.recorder.write(&rec("browser-1", "omp", "fake")).expect("write");
    s.recorder.write(&rec("other-2", "codex", "fake")).expect("write");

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
    let opts = AppOptions { records: None, records_unavailable: Some("disk full".into()), ..Default::default() };
    let app = app_with_options(Arc::new(Config::default()), Arc::new(FakeEngine), Store::ephemeral(), opts);
    let (status, _, body) = get(&app, "/records").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["records"], json!([]));
    assert!(body["unavailable"].as_str().expect("unavailable reason").contains("disk full"));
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
    assert_eq!(body["config"]["path"], s.config_path.to_string_lossy().as_ref());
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
    std::fs::write(&cfg_path, format!("// c\n{}", serde_json::to_string_pretty(&cfg).unwrap())).expect("write config");

    let built = Arc::new(AtomicUsize::new(0));
    let b = built.clone();
    let factory: tcn_gateway::http::EngineFactory = Arc::new(move |c: &tcn_gateway::config::Config| {
        b.fetch_add(1, Ordering::SeqCst);
        Arc::new(tcn_gateway::engine::engines_for(c))
    });
    let opts = tcn_gateway::http::AppOptions {
        config_path: Some(cfg_path.clone()),
        engine_factory: Some(factory),
        ..Default::default()
    };
    let engine = Arc::new(tcn_gateway::engine::engines_for(&cfg));
    let app = tcn_gateway::http::app_with_options(Arc::new(cfg), engine, tcn_gateway::router::Store::ephemeral(), opts);
    assert_eq!(built.load(Ordering::SeqCst), 0, "启动不经过工厂(引擎是外面传进来的)");

    let (status, _) = patch(&app, "/config", serde_json::json!({ "set": { "translator.base_url": "http://127.0.0.1:9/v1" } })).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(built.load(Ordering::SeqCst), 1, "改了引擎配置 → 工厂被调用一次,引擎按新配置重建");
}

#[tokio::test]
async fn patching_non_engine_config_does_not_rebuild_the_engine() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = std::env::temp_dir().join(format!("tcn-admin-noengine-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let cfg_path = dir.join("config.json5");
    let mut cfg = tcn_gateway::config::Config::default();
    cfg.translator.free = false;
    std::fs::write(&cfg_path, format!("// c\n{}", serde_json::to_string_pretty(&cfg).unwrap())).expect("write config");

    let built = Arc::new(AtomicUsize::new(0));
    let b = built.clone();
    let factory: tcn_gateway::http::EngineFactory = Arc::new(move |c: &tcn_gateway::config::Config| {
        b.fetch_add(1, Ordering::SeqCst);
        Arc::new(tcn_gateway::engine::engines_for(c))
    });
    let opts = tcn_gateway::http::AppOptions {
        config_path: Some(cfg_path.clone()),
        engine_factory: Some(factory),
        ..Default::default()
    };
    let engine = Arc::new(tcn_gateway::engine::engines_for(&cfg));
    let app = tcn_gateway::http::app_with_options(Arc::new(cfg), engine, tcn_gateway::router::Store::ephemeral(), opts);
    let (status, _) = patch(&app, "/config", serde_json::json!({ "set": { "policy.min_chars": 9 } })).await;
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
    let opts = tcn_gateway::http::AppOptions { records: Some(Arc::new(rec)), ..Default::default() };
    let engine: Arc<dyn tcn_gateway::router::Engine> = Arc::new(FakeEngine);
    let app = tcn_gateway::http::app_with_options(Arc::new(cfg), engine, tcn_gateway::router::Store::ephemeral(), opts);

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
    assert!(last["cache_key"].is_null(), "a skipped record has no cache_key: {last}");
    assert!(last["outcome"]["kind"] == "skip", "the last one was skipped: {last}");
    assert!(last["src"].is_string(), "…but the status still tells you what it was: {last}");
}

#[tokio::test]
async fn status_with_no_records_has_zeros_and_null_last() {
    let dir = std::env::temp_dir().join(format!("tcn-status-empty-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut cfg = tcn_gateway::config::Config::default();
    cfg.translator.free = false;
    let rec = tcn_gateway::records::Recorder::open(&dir.join("rec"), 1 << 20, 2).expect("recorder");
    let opts = tcn_gateway::http::AppOptions { records: Some(Arc::new(rec)), ..Default::default() };
    let app = tcn_gateway::http::app_with_options(Arc::new(cfg.clone()), Arc::new(tcn_gateway::engine::engines_for(&cfg)), tcn_gateway::router::Store::ephemeral(), opts);
    let (_, _, body) = get(&app, "/status").await;
    let ov = &body["overview"];
    assert_eq!(ov["total"], 0);
    assert_eq!(ov["p50_ms"], serde_json::Value::Null, "no records → no p50");
    assert!(body["last"].is_null(), "no records → last is null");
}

async fn post_t(app: &Router, plugin: &str, text: &str) {
    let (_, _, _) = request(app, Method::POST, "/translate", Some(serde_json::json!({ "plugin": plugin, "text": text })), &[]).await;
}

/// 按缓存键取「原文 → 译文」:记录页和读数卡靠它。
#[tokio::test]
async fn text_by_cache_key_returns_source_and_translation() {
    let dir = std::env::temp_dir().join(format!("tcn-text-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let cache = tcn_gateway::Cache::open(&dir.join("c.db"), 30.0).expect("cache");
    let src = "A sentence that lives in the cache, long enough to be translated.";
    let key = tcn_gateway::cache_key("v1", src);
    cache.put(&key, "free", "存在缓存里的译文。", src).expect("put");
    let store = tcn_gateway::router::Store::persistent(cache);
    let cfg = Arc::new(tcn_gateway::config::Config::default());
    let engine = Arc::new(tcn_gateway::engine::engines_for(&cfg));
    let opts = tcn_gateway::http::AppOptions { ..Default::default() };
    let app = tcn_gateway::http::app_with_options(cfg, engine, store, opts);
    let (status, _, body) = get(&app, &format!("/records/text/{key}")).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body["src"], src);
    assert_eq!(body["zh"], "存在缓存里的译文。");
    let (status, _, _) = get(&app, "/records/text/does-not-exist").await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
}
