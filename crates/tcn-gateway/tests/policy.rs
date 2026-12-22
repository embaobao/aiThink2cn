//! 策略层:一段文本该不该译。判定规则在策略里(最短字符 / 英文单词数 / 连续汉字),内核是权威,
//! 所有插件经 /config 拿同一份。
//!
//! 用例是「回复正文不翻译」这个 bug 的回归集(0.1.0 时期由已删除的 body-coverage 检查积累下来):
//! 列表项、代码引导句、两词短句、步骤说明……都曾是用户正文里被漏掉的东西。
//! 每条的期望判定(`why`)由 Python 参照实现产出,不是手写的。

use std::fs;
use tcn_gateway::policy::{Policy, SkipReason, should_translate};

fn cases() -> Vec<serde_json::Value> {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/policy-cases.jsonl"
    ))
    .expect("policy-cases.jsonl");
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("JSON"))
        .collect()
}

fn default_policy() -> Policy {
    serde_json::from_str(
        &fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/policy-default.json"
        ))
        .expect("policy-default.json"),
    )
    .expect("Policy 可反序列化")
}

/// `should_translate` 返回「不译的原因」;None = 可译。原因以字符串形式比较(和 fixture 的 `why` 字段对齐)。
fn why(text: &str, p: &Policy) -> Option<&'static str> {
    should_translate(text, p).map(SkipReason::as_str)
}

#[test]
fn default_policy_matches_reference_verdicts() {
    let p = default_policy();
    let mut bad = vec![];
    for (i, c) in cases().iter().enumerate() {
        let text = c["text"].as_str().unwrap();
        let want: Option<String> = if c["why"].is_null() {
            None
        } else {
            Some(c["why"].as_str().unwrap().to_owned())
        };
        let got = why(text, &p).map(str::to_owned);
        if got != want {
            bad.push(format!(
                "  #{} {}: text={text:?} want={want:?} got={got:?}",
                i + 1,
                c["label"].as_str().unwrap()
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "{} 条用例与参照判定不一致:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

#[test]
fn body_text_is_translated_and_noise_is_not() {
    // 直接按「该不该译」断言一遍 —— 上面那条是和参照对齐,这条是语义本身
    let p = default_policy();
    for c in cases() {
        let text = c["text"].as_str().unwrap();
        let want = c["want_translate"].as_bool().unwrap();
        assert_eq!(
            why(text, &p).is_none(),
            want,
            "{}: text={text:?}",
            c["label"].as_str().unwrap()
        );
    }
}

#[test]
fn reasons_are_specific() {
    // 原因要具体:每条不译的用例都有明确原因,而不是笼统的 false —— 界面和日志靠它解释「为什么没译」。
    // 规则按顺序判:先长度,再汉字,最后单词数。先撞上哪条就是哪条的原因。
    let p = default_policy();
    assert_eq!(
        why("Done.", &p),
        Some("short"),
        "5 个字符 < 6:先被长度拦下,轮不到单词数"
    );
    assert_eq!(
        why("Finished.", &p),
        Some("no_latin_words"),
        "9 个字符够长,但只有一个单词"
    );
    assert_eq!(why("OK", &p), Some("short"), "太短");
    assert_eq!(
        why("42", &p),
        Some("short"),
        "太短(即使够长,没有英文单词也会被 no_latin_words 拦)"
    );
    assert_eq!(why("---", &p), Some("short"));
    assert_eq!(
        why("1234567890", &p),
        Some("no_latin_words"),
        "够长的纯数字:没有英文单词"
    );
    assert_eq!(
        why("{ \"a\": 1, \"b\": [2, 3] }", &p),
        Some("no_latin_words"),
        "够长的纯代码:字母都不到 3 个连着"
    );
    assert_eq!(
        why("这一段已经是中文了所以不需要再翻译成中文。", &p),
        Some("already_zh")
    );
    assert_eq!(why("", &p), Some("short"), "空串");
}

#[test]
fn policy_is_configurable() {
    // 这些阈值是用户在 config.json5 里能改的 —— 每个都要真的改变判定
    let mut p = default_policy();

    // min_words=1 → 单词短句进翻译(默认 2,所以 "Finished." 默认不译)
    assert_eq!(why("Finished.", &p), Some("no_latin_words"));
    p.min_words = 1;
    assert_eq!(
        why("Finished.", &p),
        None,
        "min_words=1 后同一个词组就该译了"
    );
    p.min_words = 2;

    // min_words 很大 → 长句也不译
    let long = "The build finished without errors, and all three checks passed as expected.";
    assert_eq!(why(long, &p), None);
    p.min_words = 99;
    assert_eq!(why(long, &p), Some("no_latin_words"));
    p.min_words = 2;

    // han_run=2 → 两个汉字就判为中文
    p.han_run = 2;
    assert_eq!(
        why("The build finished 中文 ok now.", &p),
        Some("already_zh")
    );
    p.han_run = 4;
    assert_eq!(
        why("The build finished 中文 ok now.", &p),
        None,
        "默认 han_run=4 时两个汉字不算中文"
    );

    // min_chars 调高 → 短列表项被拦下(这正是当初 bug 的反向:阈值太大正文就漏)
    p.min_chars = 40;
    assert_eq!(why("- Run the checks", &p), Some("short"));
    p.min_chars = 6;
    assert_eq!(why("- Run the checks", &p), None);
}

#[test]
fn word_run_only_counts_long_enough_words() {
    // word_run:几个字母以上才算一个「单词」。调成很大时缩写和短词都不算
    let mut p = default_policy();
    let text = "Run npm ci then check the output of the build."; // 有足够的长单词
    assert_eq!(why(text, &p), None);
    p.word_run = 12;
    assert_eq!(
        why(text, &p),
        Some("no_latin_words"),
        "没有 12 个字母长的单词"
    );
}
