//! 中间件脚本 + 「脚本」类客户端的端到端契约(oneshot,假引擎记录收到的文本,不碰外网)。

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use tcn_gateway::config::Config;
use tcn_gateway::http::{AppOptions, app_with_options};
use tcn_gateway::records::Recorder;
use tcn_gateway::router::{Engine, Outcome, Store};
use tcn_gateway::scripts::{Limits, Scripts};

/// 记录每次收到的文本的假引擎。
struct FakeEngine {
    seen: Mutex<Vec<String>>,
}

impl Engine for FakeEngine {
    fn translate(
        &self,
        src: &str,
        _translate_code: bool,
    ) -> Pin<Box<dyn std::future::Future<Output = Outcome> + Send + '_>> {
        self.seen.lock().unwrap().push(src.to_owned());
        let src = src.to_owned();
        Box::pin(async move {
            Outcome {
                zh: Some(format!("译[{src}]")),
                attempts: vec![tcn_gateway::router::Attempt::ok("fake", 1)],
                engine: Some("fake".into()),
                ms: 1,
            }
        })
    }
}

struct Setup {
    app: Router,
    dir: PathBuf,
    engine: Arc<FakeEngine>,
    recorder: Arc<Recorder>,
    scripts: Arc<Scripts>,
}

fn setup(tag: &str) -> Setup {
    setup_with(tag, |_| {})
}

fn setup_with(tag: &str, tweak: impl FnOnce(&mut Config)) -> Setup {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tcn-scripts-it-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let mw = dir.join("middleware");
    std::fs::create_dir_all(&mw).expect("mkdir");
    let mut cfg = Config::default();
    cfg.translator.free = false;
    cfg.translator.base_url = String::new();
    tweak(&mut cfg);
    let recorder = Arc::new(Recorder::open(&dir.join("records"), 10 << 20, 3).expect("recorder"));
    let engine = Arc::new(FakeEngine {
        seen: Mutex::new(Vec::new()),
    });
    let scripts = Arc::new(Scripts::new(Some(mw), Limits::default()));
    let opts = AppOptions {
        config_path: Some(dir.join("config.json5")),
        records: Some(recorder.clone()),
        scripts: Some(scripts.clone()),
        ..Default::default()
    };
    // 持久缓存(临时文件):测「改写后的文本命中缓存」
    let store = match tcn_gateway::Cache::open(&dir.join("cache.db"), cfg.translator.cache_ttl_days)
    {
        Ok(c) => Store::persistent(c),
        Err(_) => Store::ephemeral(),
    };
    let app = app_with_options(Arc::new(cfg), engine.clone(), store, opts);
    Setup {
        app,
        dir,
        engine,
        recorder,
        scripts,
    }
}

const GLOSSARY: &str = r#"export function onRequest(text, ctx) {
  return text.replace(/\bLLM\b/g, "大模型")
}
export function onResponse(zh, ctx) {
  return zh.replace("大语言模型", "大模型") + "!"
}
"#;

impl Setup {
    /// 写一个脚本文件,并像 1 秒轮询器那样重扫一遍(oneshot 测试里没有轮询器)。
    fn put(&self, file: &str, src: &str) {
        std::fs::write(self.dir.join("middleware").join(file), src).expect("write script");
        self.scripts.refresh();
    }
}

async fn req(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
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
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, json)
}

async fn get(app: &Router, path: &str) -> Value {
    let (s, v) = req(app, Method::GET, path, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "GET {path}: {v}");
    v
}

async fn translate(app: &Router, text: &str, rid: &str, ua: Option<&str>) -> Value {
    let headers: Vec<(&str, &str)> = ua.map(|u| vec![("user-agent", u)]).unwrap_or_default();
    let (s, v) = req(
        app,
        Method::POST,
        "/translate",
        Some(json!({ "text": text, "rid": rid })),
        &headers,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

fn entry(v: &Value, name: &str) -> Value {
    v["scripts"]
        .as_array()
        .expect("scripts array")
        .iter()
        .find(|e| e["name"] == name)
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn rewrite_reaches_engine_cache_key_and_client_gets_response_hook() {
    let s = setup("rewrite");
    s.put("glossary.middleware.js", GLOSSARY);
    let list = get(&s.app, "/scripts").await;
    assert_eq!(
        list["dir"],
        json!(s.dir.join("middleware").display().to_string())
    );
    assert_eq!(
        list["limits"],
        json!({ "timeout_ms": 2000, "memory_mb": 64 })
    );
    let g = entry(&list, "glossary");
    assert_eq!(g["loaded"], true);
    assert_eq!(g["enabled"], true);
    assert_eq!(g["hooks"], json!(["onRequest", "onResponse"]));
    assert_eq!(g["error"], Value::Null);

    let v = translate(&s.app, "The LLM is fine.", "manual-1", None).await;
    assert_eq!(v["zh"], "译[The 大模型 is fine.]!");
    assert_eq!(v["skip"], Value::Null);
    assert_eq!(
        *s.engine.seen.lock().unwrap(),
        vec!["The 大模型 is fine.".to_owned()],
        "引擎收到改写后的文本"
    );

    let records = get(&s.app, "/records").await;
    let rec = &records["records"][0];
    assert_eq!(rec["scripts"], json!(["glossary"]));
    assert_eq!(
        rec["client"], "unknown",
        "没归到插件、没带 User-Agent → unknown"
    );
    // 记录里的缓存键 = 改写后文本的键;原文头是适配器发来的那段
    let key = rec["cache_key"].as_str().expect("cache_key");
    assert_eq!(
        key,
        tcn_gateway::router::text_cache_key(false, "The 大模型 is fine.")
    );
    assert_eq!(rec["src_head"], Value::Null, "译出来了就不留原文头");

    // 改写后的文本再译一次:缓存命中也过 onResponse
    let v2 = translate(&s.app, "The LLM is fine.", "manual-2", None).await;
    assert_eq!(v2["cached"], true);
    assert_eq!(v2["zh"], "译[The 大模型 is fine.]!");
    assert_eq!(
        s.engine.seen.lock().unwrap().len(),
        1,
        "第二次命中缓存,没打引擎"
    );
}

#[tokio::test]
async fn skip_fail_open_disabled() {
    let s = setup("skip");
    s.put(
        "skip.middleware.js",
        r#"export function onRequest(t, ctx) { if (t.includes("secret")) ctx.skip("private"); }"#,
    );
    s.put("boom.middleware.js", "export function onRequest(t){ throw new Error('kaboom') }\nexport function onResponse(z){ throw new Error('late') }");
    // 译后抛错也 fail open,错误带 onResponse
    s.scripts.refresh();
    let v = translate(&s.app, "a secret thing here", "r1", None).await;
    assert_eq!(v["zh"], Value::Null);
    assert_eq!(v["skip"], "script");
    let records = get(&s.app, "/records").await;
    let rec = &records["records"][0];
    assert_eq!(
        rec["outcome"],
        json!({ "kind": "skip", "reason": "script" })
    );
    assert_eq!(rec["scripts"], json!(["skip"]));
    assert_eq!(rec["src_head"], "a secret thing here");

    // fail open:抛错的脚本不挡翻译(译前译后都抛,译文照样回来)
    let v = translate(&s.app, "translate this line", "r2", None).await;
    assert_eq!(v["zh"], "译[translate this line]", "{v}");
    let list = get(&s.app, "/scripts").await;
    let e = entry(&list, "boom")["error"].clone();
    assert_eq!(e["hook"], "onResponse", "记最后一次错误");
    assert!(e["message"].as_str().unwrap().contains("late"), "{e}");
    assert!(e["ts"].as_f64().unwrap() > 1.7e9);
    let records = get(&s.app, "/records").await;
    assert_eq!(
        records["records"][0]["scripts"],
        json!([]),
        "抛错的脚本不算碰过"
    );

    // 关掉 → 不跑;打开 → 又跑
    let (st, _) = req(
        &s.app,
        Method::PATCH,
        "/scripts/boom",
        Some(json!({ "enabled": false })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v = translate(&s.app, "another line here", "r3", None).await;
    assert_eq!(v["zh"], "译[another line here]");
    let records = get(&s.app, "/records").await;
    assert_eq!(records["records"][0]["scripts"], json!([]), "没脚本碰过");
}

#[tokio::test]
async fn patch_options_persist_validation_and_reload() {
    let s = setup("patch");
    s.put(
        "opt.middleware.js",
        r#"export function onRequest(t, ctx) { return ctx.options.prefix + t }"#,
    );
    let (st, v) = req(
        &s.app,
        Method::PATCH,
        "/scripts/opt",
        Some(json!({ "options": { "prefix": ">> " } })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["script"]["options"], json!({ "prefix": ">> " }));
    let saved: Value = serde_json::from_str(
        &std::fs::read_to_string(s.dir.join("middleware.state.json")).expect("state file"),
    )
    .expect("json");
    assert_eq!(
        saved,
        json!({ "opt": { "enabled": true, "options": { "prefix": ">> " } } })
    );
    let v = translate(&s.app, "hello world again", "r1", None).await;
    assert_eq!(v["zh"], "译[>> hello world again]");

    let (st, v) = req(
        &s.app,
        Method::PATCH,
        "/scripts/opt",
        Some(json!({ "options": "nope" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = req(
        &s.app,
        Method::PATCH,
        "/scripts/nope",
        Some(json!({ "enabled": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(v, json!({ "error": "unknown script \"nope\"" }));
    let (st, v) = req(&s.app, Method::POST, "/scripts/nope/reload", None, &[]).await;
    assert_eq!(
        (st, v["error"].clone()),
        (StatusCode::NOT_FOUND, json!("unknown script \"nope\""))
    );

    // 改文件 → 热重载(refresh)拿到新行为;显式 reload 也行
    s.put(
        "opt.middleware.js",
        "export function onRequest(t, ctx) { return '[' + t + ']' }",
    );
    s.scripts.refresh();
    let v = translate(&s.app, "third line here", "r2", None).await;
    assert_eq!(v["zh"], "译[[third line here]]");
    s.put(
        "opt.middleware.js",
        "export function onRequest(t, ctx) { return '(' + t + ')' }",
    );
    let (st, v) = req(&s.app, Method::POST, "/scripts/opt/reload", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["script"]["loaded"], true);
    let v = translate(&s.app, "fourth line here", "r3", None).await;
    assert_eq!(v["zh"], "译[(fourth line here)]");

    // 文件坏了:列出来带 load 错误,翻译照常
    s.put("opt.middleware.js", "export function onRequest(t, {");
    s.scripts.refresh();
    let list = get(&s.app, "/scripts").await;
    assert_eq!(entry(&list, "opt")["error"]["hook"], "load");
    let v = translate(&s.app, "fifth line here", "r4", None).await;
    assert_eq!(v["zh"], "译[fifth line here]");
}

#[tokio::test]
async fn status_counts_and_scripts_category() {
    let s = setup("status");
    s.put("glossary.middleware.js", GLOSSARY);
    s.put(
        "bad.middleware.js",
        "export function onRequest(t) { throw 1 }",
    );
    translate(&s.app, "The LLM is fine.", "manual-1", Some("curl/8.4.0")).await;
    translate(
        &s.app,
        "The LLM is fine.",
        "manual-2",
        Some("python-httpx/0.27"),
    )
    .await;
    translate(&s.app, "The LLM is fine.", "manual-3", Some("curl/9")).await;
    translate(&s.app, "The LLM is fine.", "manual-4", Some("Mozilla/5.0")).await;
    translate(&s.app, "The LLM is fine.", "manual-5", None).await;

    let status = get(&s.app, "/status").await;
    assert_eq!(
        status["scripts"],
        json!({ "total": 2, "enabled": 2, "errors": 1 })
    );
    assert_eq!(
        status["overview"]["script_requests"],
        json!({ "requests": 5, "libraries": [ { "name": "curl", "requests": 2 }, { "name": "other", "requests": 1 }, { "name": "python-httpx", "requests": 1 }, { "name": "unknown", "requests": 1 } ] }),
        "{}",
        status["overview"]["script_requests"]
    );
    let records = get(&s.app, "/records?plugin=scripts").await;
    assert_eq!(records["total"], 5);
    assert_eq!(records["records"][0]["client"], "unknown", "最新的在前");
    assert_eq!(records["records"][2]["client"], "curl");
    assert_eq!(
        records["records"][0]["scripts"],
        json!(["glossary"]),
        "坏脚本 fail open,好脚本照改"
    );
    assert_eq!(
        records["by_client"][0],
        json!({ "name": "curl", "requests": 2 })
    );

    // 已登记的适配器来的请求 client 为 null
    let plugins = s.dir.join("plugins");
    std::fs::create_dir_all(plugins.join("omp")).expect("mkdir");
    std::fs::write(
        plugins.join("omp").join("tcn-plugin.json5"),
        r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1 }"#,
    )
    .expect("manifest");
    let mut cfg = Config::default();
    cfg.translator.free = false;
    let opts = AppOptions {
        plugins_dir: Some(plugins),
        scripts: Some(s.scripts.clone()),
        records: Some(s.recorder.clone()),
        ..Default::default()
    };
    let app = app_with_options(Arc::new(cfg), s.engine.clone(), Store::ephemeral(), opts);
    let v = translate(&app, "The LLM is fine.", "omp-text-1", Some("curl/8")).await;
    assert_eq!(v["zh"], "译[The 大模型 is fine.]!");
    let records = get(&app, "/records").await;
    assert_eq!(records["total"], 6);
    assert_eq!(records["records"][0]["client"], Value::Null);
    assert_eq!(records["records"][0]["plugin"], "omp");
    assert_eq!(
        get(&app, "/records?plugin=scripts").await["total"],
        5,
        "适配器来的那条不算脚本"
    );
}

#[tokio::test]
async fn old_records_without_new_fields_still_load() {
    let s = setup("old");
    let line = r#"{"ts":1734500000.1,"rid":"old-1","plugin":"omp","engine":"fake","ms":1,"cached":false,"chars":4,"quality":{"placeholders_ok":true,"refusal":false,"changed":true},"attempts":[],"outcome":{"kind":"ok"},"cache_key":"abc"}"#;
    std::fs::write(
        s.dir.join("records").join("records.jsonl"),
        format!("{line}\n"),
    )
    .expect("write");
    let records = get(&s.app, "/records").await;
    assert_eq!(records["total"], 1);
    assert_eq!(records["records"][0]["rid"], "old-1");
    assert_eq!(records["records"][0]["client"], Value::Null);
    assert_eq!(records["records"][0]["scripts"], json!([]));
    assert_eq!(records["by_client"], json!([]));
}

#[tokio::test]
async fn rewrite_beyond_max_chars_is_discarded() {
    let s = setup_with("maxchars", |c| c.policy.max_chars = 100);
    s.put(
        "big.middleware.js",
        "export function onRequest(t){ return t + ' x'.repeat(500) }",
    );
    let v = translate(&s.app, "short text here", "r1", None).await;
    assert_eq!(
        v["zh"], "译[short text here]",
        "改写超出 max_chars 被丢弃,原文照译"
    );
    let list = get(&s.app, "/scripts").await;
    let e = entry(&list, "big")["error"].clone();
    assert_eq!(e["hook"], "onRequest");
    assert!(e["message"].as_str().unwrap().contains("max_chars"), "{e}");
}
