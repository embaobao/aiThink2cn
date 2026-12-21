//! 真实外网:免登录通道到底能不能用。假上游测不出「请求格式对不对」。
//! 不设 TCN_REAL 时跳过 —— 跳过是显式的。CI 上不跑(离线)。

use std::time::Duration;

#[tokio::test]
async fn real_free_channel_translates() {
    if std::env::var_os("TCN_REAL").is_none() {
        eprintln!("[skip] 未设 TCN_REAL —— 跳过真实通道验证");
        return;
    }
    let text = "The build finished without errors, and all three checks passed.";
    let policy = tcn_gateway::config::defaults().policy;
    let engines = tcn_gateway::engine::Engines {
        openai: None,
        fallback: None,
        free: Some(tcn_gateway::engine::free::Free::new(Duration::from_secs(
            10,
        ))),
    };
    let out = engines.translate(text, &policy).await;
    for a in &out.attempts {
        eprintln!("  attempt: {} {:?} {}ms", a.engine, a.result, a.ms);
    }
    let zh = out
        .zh
        .unwrap_or_else(|| panic!("free channel must translate; attempts: {:?}", out.attempts));
    eprintln!("  zh: {zh}");
    assert!(
        zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "must contain Han: {zh}"
    );
    assert!(
        out.attempts.iter().all(|a| a.engine == "free"),
        "only the free tier is configured"
    );
}
