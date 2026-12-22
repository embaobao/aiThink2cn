//! 路由流水线的契约:`POST /translate` 和 `/translate/batch`。
//!
//! 流水线:鉴权 → 策略 → 限长 → 去重 → 缓存 → 背压 → 引擎链 → 记录。
//! 这里用「可遥控的假引擎」把引擎链隔开,只测路由自己的行为。
//! 真实引擎链的降级在 `tests/engine.rs`;真实免登录通道在 `tests/real_free.rs`。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use tcn_gateway::config::Config;
use tcn_gateway::http::app_with;
use tcn_gateway::router::{Engine, Outcome};

/// 可遥控的假引擎:记录每次调用,按预设应答。
struct FakeEngine {
    calls: AtomicUsize,
    answer: fn(&str) -> Outcome,
    delay_ms: u64,
}

impl FakeEngine {
    fn new(answer: fn(&str) -> Outcome) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            answer,
            delay_ms: 0,
        })
    }
    fn slow(self: Arc<Self>, ms: u64) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(self.calls.load(Ordering::SeqCst)),
            answer: self.answer,
            delay_ms: ms,
        })
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

fn always_zh(_: &str) -> Outcome {
    Outcome {
        zh: Some("译文。".into()),
        attempts: vec![tcn_gateway::router::Attempt::ok("fake", 1)],
        engine: Some("fake".into()),
        ms: 1,
    }
}

fn never(_: &str) -> Outcome {
    Outcome {
        zh: None,
        attempts: vec![tcn_gateway::router::Attempt::rejected("fake", 1, "empty")],
        engine: None,
        ms: 1,
    }
}

impl Engine for FakeEngine {
    fn translate(
        &self,
        src: &str,
        _translate_code: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Outcome> + Send + '_>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let delay = self.delay_ms;
        let answer = self.answer;
        let src = src.to_owned();
        Box::pin(async move {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            answer(&src)
        })
    }
}

fn test_app(engine: Arc<FakeEngine>, tweak: impl FnOnce(&mut Config)) -> axum::Router {
    test_app_with(engine, tweak, false)
}

/// `persist = true`:用临时文件做缓存(测缓存行为);默认不落盘。
fn test_app_with(
    engine: Arc<FakeEngine>,
    tweak: impl FnOnce(&mut Config),
    persist: bool,
) -> axum::Router {
    let mut cfg = Config::default();
    cfg.translator.free = false; // 测试里不碰真实免登录通道
    cfg.translator.base_url = String::new();
    tweak(&mut cfg);
    let store = if persist {
        let dir = std::env::temp_dir().join(format!(
            "tcn-router-test-{}-{}",
            std::process::id(),
            tcn_gateway::router::next_rid()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cache = tcn_gateway::Cache::open(&dir.join("cache.db"), cfg.translator.cache_ttl_days)
            .expect("open cache");
        tcn_gateway::router::Store::persistent(cache)
    } else {
        tcn_gateway::router::Store::ephemeral()
    };
    app_with(Arc::new(cfg), engine, store)
}

async fn post(app: axum::Router, path: &str, body: Value) -> (StatusCode, Value) {
    let res = app
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

// ---------- 单段 ----------

#[tokio::test]
async fn translates_and_reports_who_translated_and_how_long() {
    let e = FakeEngine::new(always_zh);
    let (status, body) = post(test_app(e.clone(), |_| {}), "/translate", json!({ "plugin": "omp", "text": "A sentence that is long enough to be translated.", "rid": "r1" })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["zh"], "译文。");
    assert_eq!(body["rid"], "r1", "rid 原样回显");
    assert_eq!(body["cached"], false);
    assert_eq!(body["engine"], "fake", "谁译的");
    assert!(body["ms"].is_u64(), "多久");
}

#[tokio::test]
async fn second_call_hits_cache_and_does_not_touch_the_engine() {
    let e = FakeEngine::new(always_zh);
    let app = test_app_with(e.clone(), |_| {}, true);
    let body =
        json!({ "plugin": "omp", "text": "A sentence that is long enough to be translated." });
    let (_, first) = post(app.clone(), "/translate", body.clone()).await;
    let (_, second) = post(app, "/translate", body).await;
    assert_eq!(first["cached"], false);
    assert_eq!(second["cached"], true, "第二次命中缓存");
    assert_eq!(second["zh"], "译文。");
    assert_eq!(e.calls(), 1, "引擎只被调用一次");
}

#[tokio::test]
async fn already_chinese_returns_null_with_skip_reason_and_never_calls_engine() {
    let e = FakeEngine::new(always_zh);
    let (status, body) = post(
        test_app(e.clone(), |_| {}),
        "/translate",
        json!({ "plugin": "omp", "text": "这一段已经是中文了，不需要再翻译一遍。" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["zh"], Value::Null, "不译 = null,不是错误");
    assert_eq!(body["skip"], "already_zh", "带原因,插件不用猜");
    assert_eq!(e.calls(), 0);
}

#[tokio::test]
async fn engine_failure_returns_null_with_miss_reason() {
    let e = FakeEngine::new(never);
    let (status, body) = post(
        test_app(e.clone(), |_| {}),
        "/translate",
        json!({ "plugin": "omp", "text": "A sentence that is long enough to be translated." }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "译不出来也是 200:插件只看 zh");
    assert_eq!(body["zh"], Value::Null);
    assert_eq!(body["miss"], "rejected:empty", "带完整原因");
    assert_eq!(body["cached"], false, "失败不写缓存");
    let (_, again) = post(
        test_app(e.clone(), |_| {}),
        "/translate",
        json!({ "plugin": "omp", "text": "A sentence that is long enough to be translated." }),
    )
    .await;
    assert_eq!(again["cached"], false, "下次还会重试,不是缓存了 null");
}

#[tokio::test]
async fn too_long_is_413() {
    let e = FakeEngine::new(always_zh);
    let long = "x".repeat(8001);
    let (status, body) = post(
        test_app(e.clone(), |_| {}),
        "/translate",
        json!({ "plugin": "omp", "text": long }),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["error"], "text too long");
    assert_eq!(e.calls(), 0);
}

#[tokio::test]
async fn bad_plugin_name_is_400_not_sanitized() {
    let e = FakeEngine::new(always_zh);
    for bad in ["Omp", "om p", &"a".repeat(33), "-x", "x\"}"] {
        let (status, _) = post(
            test_app(e.clone(), |_| {}),
            "/translate",
            json!({ "plugin": bad, "text": "A sentence that is long enough to be translated." }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{bad:?} must be rejected, not cleaned"
        );
    }
    assert_eq!(e.calls(), 0);
}

#[tokio::test]
async fn missing_text_is_400() {
    let e = FakeEngine::new(always_zh);
    let (status, _) = post(
        test_app(e.clone(), |_| {}),
        "/translate",
        json!({ "plugin": "omp" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---------- 批量 ----------

#[tokio::test]
async fn batch_preserves_order_and_translates_concurrently() {
    let e = FakeEngine::new(always_zh).slow(100);
    let texts: Vec<String> = (0..5)
        .map(|i| format!("Sentence number {i} that is long enough to translate."))
        .collect();
    let started = std::time::Instant::now();
    let (status, body) = post(
        test_app(e.clone(), |_| {}),
        "/translate/batch",
        json!({ "plugin": "codex", "texts": texts, "rids": ["a", "b", "c", "d", "e"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 5);
    let rids: Vec<&str> = items.iter().map(|i| i["rid"].as_str().unwrap()).collect();
    assert_eq!(rids, ["a", "b", "c", "d", "e"], "顺序与输入严格一致");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(400),
        "5 段 × 100ms 串行要 500ms;并发应该远小于此:{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn batch_mixed_skip_and_ok() {
    let e = FakeEngine::new(always_zh);
    let (status, body) = post(test_app(e.clone(), |_| {}), "/translate/batch", json!({ "plugin": "codex", "texts": ["A sentence that is long enough to be translated.", "已经是中文的段落，不需要翻译。", "x"], "rids": ["r1", "r2", "r3"] })).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items[0]["zh"], "译文。");
    assert_eq!(items[1]["skip"], "already_zh");
    assert_eq!(items[2]["skip"], "short");
    assert_eq!(e.calls(), 1, "只有该译的那段进了引擎");
}

#[tokio::test]
async fn batch_with_mismatched_rids_is_400() {
    let e = FakeEngine::new(always_zh);
    let (status, body) = post(
        test_app(e.clone(), |_| {}),
        "/translate/batch",
        json!({ "plugin": "codex", "texts": ["one", "two"], "rids": ["only-one"] }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("rids"));
}

#[tokio::test]
async fn batch_with_non_list_texts_is_400() {
    let e = FakeEngine::new(always_zh);
    let (status, _) = post(
        test_app(e.clone(), |_| {}),
        "/translate/batch",
        json!({ "plugin": "codex", "texts": "not a list" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---------- 去重:在途的相同请求只打一次引擎 ----------

#[tokio::test]
async fn concurrent_identical_requests_share_one_engine_call() {
    let e = FakeEngine::new(always_zh).slow(80);
    let app = test_app(e.clone(), |_| {});
    let body = json!({ "plugin": "omp", "text": "The same sentence sent by two plugins at once, long enough." });
    let ((sa, a), (sb, b)) = tokio::join!(
        post(app.clone(), "/translate", body.clone()),
        post(app, "/translate", body)
    );
    assert_eq!((sa, sb), (StatusCode::OK, StatusCode::OK));
    assert_eq!(a["zh"], "译文。");
    assert_eq!(b["zh"], "译文。");
    assert_eq!(e.calls(), 1, "single-flight:相同原文的在途请求共享结果");
}

// ---------- 背压 ----------

#[tokio::test]
async fn max_concurrency_caps_inflight_engine_calls() {
    let e = FakeEngine::new(always_zh).slow(60);
    let app = test_app(e.clone(), |c| c.scheduler.max_concurrency = 2);
    let mut handles = Vec::new();
    for i in 0..8 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            post(app, "/translate", json!({ "plugin": "omp", "text": format!("Sentence {i} that is long enough to be translated.") })).await.0
        }));
    }
    for h in handles {
        assert_eq!(
            h.await.unwrap(),
            StatusCode::OK,
            "超过并发的排队等待,不是拒绝"
        );
    }
    assert_eq!(e.calls(), 8);
}

#[tokio::test]
async fn queue_overflow_is_429_with_retry_after() {
    let e = FakeEngine::new(always_zh).slow(200);
    let app = test_app(e.clone(), |c| {
        c.scheduler.max_concurrency = 1;
        c.scheduler.queue_max = 0; // 不排队:第 2 个起就 429
    });
    let mut statuses = Vec::new();
    let mut handles = Vec::new();
    for i in 0..4 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            let res = app
                .oneshot(
                    Request::post("/translate")
                        .header("content-type", "application/json")
                        .body(Body::from(json!({ "plugin": "omp", "text": format!("Sentence {i} that is long enough to be translated.") }).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let retry = res.headers().get("retry-after").map(|v| v.to_str().unwrap().to_owned());
            (res.status(), retry)
        }));
    }
    for h in handles {
        statuses.push(h.await.unwrap());
    }
    let ok = statuses
        .iter()
        .filter(|(s, _)| *s == StatusCode::OK)
        .count();
    let too_many = statuses
        .iter()
        .filter(|(s, _)| *s == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!(ok, 1, "只有一个在途");
    assert_eq!(too_many, 3, "其余 429");
    assert!(
        statuses
            .iter()
            .filter(|(s, _)| *s == StatusCode::TOO_MANY_REQUESTS)
            .all(|(_, r)| r.is_some()),
        "429 带 Retry-After"
    );
}

// ---------- 参数有效性:改了它,行为确实变 ----------

#[tokio::test]
async fn policy_min_words_change_flips_a_short_sentence() {
    let text = "Finished ok.";
    let e1 = FakeEngine::new(always_zh);
    let (_, two) = post(
        test_app(e1, |_| {}),
        "/translate",
        json!({ "plugin": "omp", "text": text }),
    )
    .await;
    assert_eq!(
        two["skip"], "no_latin_words",
        "默认 min_words=2:两个长单词才译,Finished ok 只有一个长单词"
    );
    let e2 = FakeEngine::new(always_zh);
    let (_, one) = post(
        test_app(e2, |c| c.policy.min_words = 1),
        "/translate",
        json!({ "plugin": "omp", "text": text }),
    )
    .await;
    assert_eq!(one["zh"], "译文。", "min_words=1:同一个句子被译了");
}

#[tokio::test]
async fn policy_max_chars_change_moves_the_413_boundary() {
    let e = FakeEngine::new(always_zh);
    let (status, _) = post(
        test_app(e, |c| c.policy.max_chars = 20),
        "/translate",
        json!({ "plugin": "omp", "text": "A sentence that is long enough to be translated." }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "上限调到 20:同一句话现在超长"
    );
}

#[tokio::test]
async fn cache_ttl_zero_expires_immediately() {
    let e = FakeEngine::new(always_zh);
    let app = test_app_with(e.clone(), |c| c.translator.cache_ttl_days = 0.0, true);
    let body =
        json!({ "plugin": "omp", "text": "A sentence that is long enough to be translated." });
    let (_, first) = post(app.clone(), "/translate", body.clone()).await;
    let (_, second) = post(app, "/translate", body).await;
    assert_eq!(first["cached"], false);
    assert_eq!(second["cached"], false, "ttl=0:第二次仍然未命中");
    assert_eq!(e.calls(), 2);
}

#[tokio::test]
async fn single_flight_off_deduplicates_nothing() {
    let e = FakeEngine::new(always_zh).slow(80);
    let app = test_app(e.clone(), |c| c.scheduler.single_flight = false);
    let body = json!({ "plugin": "omp", "text": "The same sentence sent by two plugins at once, long enough." });
    let _ = tokio::join!(
        post(app.clone(), "/translate", body.clone()),
        post(app, "/translate", body)
    );
    assert_eq!(e.calls(), 2, "关掉去重:各打各的");
}

// ---------- 去重与背压的关掉开关也受 max_inflight_per_plugin 约束 ----------

#[tokio::test]
async fn per_plugin_cap_queues_only_that_plugin() {
    let e = FakeEngine::new(always_zh).slow(80);
    let app = test_app(e.clone(), |c| {
        c.scheduler.max_concurrency = 8;
        c.scheduler.max_inflight_per_plugin = 1;
        c.scheduler.queue_max = 64;
    });
    let mut handles = Vec::new();
    for i in 0..3 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            post(app, "/translate", json!({ "plugin": "omp", "text": format!("Omp sentence {i} that is long enough to be translated.") })).await.0
        }));
    }
    for i in 0..2 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            post(app, "/translate", json!({ "plugin": "dsh", "text": format!("Dsh sentence {i} that is long enough to be translated.") })).await.0
        }));
    }
    for h in handles {
        assert_eq!(h.await.unwrap(), StatusCode::OK, "排队等待,不是拒绝");
    }
    assert_eq!(e.calls(), 5);
}

// ---------- Scheduler 默认值 ----------

#[test]
fn scheduler_defaults_are_sane() {
    let s = Config::default().scheduler;
    assert!(s.max_concurrency >= 2, "至少能并发两段");
    assert!(s.single_flight, "去重默认开");
    assert!(s.queue_max > 0, "默认允许排队");
}

// ---------- display.translate_code:配置 → 引擎 → 缓存键 ----------

const SRC_FENCE: &str = "```bash\n# Verify the build before you commit anything.\nbsc-proxy --selfcheck   # keep_me_intact\n```";
const SRC_FENCE_COMMENT_ONLY: &str = "```bash\n# Verify the build before you commit anything.\n```";

#[tokio::test]
async fn comment_only_fence_is_not_skipped_by_the_policy_when_translate_code_is_on() {
    // 只含注释行的代码块:按原文字数 / 词数过得了策略预筛,不能被当成纯代码拦在引擎外面
    let e = FakeEngine::new(always_zh);
    let app = test_app(e.clone(), |c| c.display.translate_code = true);
    let (status, body) = post(
        app,
        "/translate",
        json!({ "plugin": "omp", "text": SRC_FENCE_COMMENT_ONLY, "rid": "r1" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["skip"], Value::Null, "策略预筛没有跳过它: {body}");
    assert_eq!(body["zh"], "译文。");
    assert_eq!(e.calls(), 1, "送到了引擎");
}

#[tokio::test]
async fn translate_code_config_decides_how_fences_are_masked_on_the_wire() {
    use std::time::Duration;
    use tcn_gateway::engine::Engines;
    use tcn_gateway::engine::openai::OpenAi;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // (开关, 送到上游的遮罩文本, 上游的回复, 插件拿到的译文)
    let cases: [(bool, &str, &str, Option<&str>); 2] = [
        (
            true,
            "{{0}}\n{{1}} Verify the build before you commit anything.\n{{2}}\n{{3}}",
            "{{0}}\n{{1}} 提交前请先验证构建。\n{{2}}\n{{3}}",
            Some("```bash\n# 提交前请先验证构建。\nbsc-proxy --selfcheck   # keep_me_intact\n```"),
        ),
        (false, "{{0}}", "{{0}}", None),
    ];
    for (translate_code, masked, reply, want_zh) in cases {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": reply}}]
            })))
            .mount(&server)
            .await;
        let engine: Arc<dyn Engine> = Arc::new(Engines {
            openai: Some(OpenAi {
                base_url: server.uri(),
                model: "test-model".to_string(),
                api_key: String::new(),
                timeout: Duration::from_millis(500),
            }),
            fallback: None,
            free: None,
        });
        let mut cfg = Config::default();
        cfg.translator.free = false;
        cfg.display.translate_code = translate_code;
        let app = app_with(
            Arc::new(cfg),
            engine,
            tcn_gateway::router::Store::ephemeral(),
        );

        let (status, body) = post(
            app,
            "/translate",
            json!({ "plugin": "omp", "text": SRC_FENCE, "rid": "r1" }),
        )
        .await;

        assert_eq!(
            status,
            StatusCode::OK,
            "translate_code={translate_code}: {body}"
        );
        assert_eq!(body["skip"], Value::Null, "策略预筛不拦代码块: {body}");
        assert_eq!(
            body["zh"],
            want_zh.map_or(Value::Null, |z| json!(z)),
            "translate_code={translate_code}: 插件拿到的译文"
        );
        let requests = server.received_requests().await.unwrap_or_default();
        assert_eq!(
            requests.len(),
            1,
            "translate_code={translate_code}: 只配了一档模型"
        );
        let sent: Value = serde_json::from_slice(&requests[0].body).expect("JSON body");
        assert_eq!(
            sent["messages"][1]["content"],
            format!("<source_text>\n{masked}\n</source_text>"),
            "translate_code={translate_code}: 送到上游的遮罩文本"
        );
    }
}

#[tokio::test]
async fn translate_code_modes_do_not_share_cache_entries() {
    // 开 / 关是两条流水线(按行遮罩 vs 整块遮罩):同一段文本的译文不能互相命中,同一模式第二次才命中
    let dir = std::env::temp_dir().join(format!(
        "tcn-router-test-{}-{}",
        std::process::id(),
        tcn_gateway::router::next_rid()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let cache = tcn_gateway::Cache::open(&dir.join("cache.db"), 30.0).expect("open cache");
    let store = tcn_gateway::router::Store::persistent(cache);
    let e = FakeEngine::new(always_zh);
    let build = |translate_code: bool| {
        let mut cfg = Config::default();
        cfg.translator.free = false;
        cfg.display.translate_code = translate_code;
        let engine: Arc<dyn Engine> = e.clone();
        app_with(Arc::new(cfg), engine, store.clone())
    };
    let body = json!({ "plugin": "omp", "text": SRC_FENCE_COMMENT_ONLY });

    let (_, on_first) = post(build(true), "/translate", body.clone()).await;
    let (_, off) = post(build(false), "/translate", body.clone()).await;
    let (_, on_again) = post(build(true), "/translate", body).await;

    assert_eq!(on_first["cached"], false, "{on_first}");
    assert_eq!(
        off["cached"], false,
        "关着时不能命中开着时写入的条目: {off}"
    );
    assert_eq!(on_again["cached"], true, "同一模式第二次命中: {on_again}");
    assert_eq!(e.calls(), 2, "开 / 关各译一次");
}
