//! 缓存键。三件事必须成立:
//!
//! 1. **和 Python 版逐字节相同** —— 用户已有的缓存库(data/translate-cache.db)在换成 Rust 网关后
//!    直接可用,不用重译一遍。键的算法变了,整个缓存就悄悄失效了。
//!    期望值在 fixtures/cache-key-reference.json,由 Python 参照实现算出。
//! 2. **管线版本在键里** —— 改了遮罩 / 提示词 / 守卫,旧译文必须自动作废。曾经修过 `#42` 被机翻成
//!    「第 42 期」的遮罩 bug,修好了却一直返回坏译文:因为缓存键没变,旧结果一直命中。
//! 3. **键是稳定的小写十六进制** —— 它是 SQLite 的主键。

use std::fs;
use tcn_gateway::{PIPELINE_VERSION, cache_key, cache_key_for_mode, cache_key_for_version};

fn reference() -> serde_json::Value {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/cache-key-reference.json"
    ))
    .expect("cache-key-reference.json");
    serde_json::from_str(&raw).expect("JSON")
}

#[test]
fn pipeline_version_matches_reference() {
    // 版本号是缓存协议的一部分。升它 = 让所有旧缓存失效,必须是自觉的决定。
    let r = reference();
    let want = r[0]["pipeline_version"].as_u64().expect("pipeline_version") as u32;
    assert_eq!(
        PIPELINE_VERSION, want,
        "PIPELINE_VERSION 和 Python 版不一致:两边的缓存就互不兼容了"
    );
}

#[test]
fn keys_match_python_byte_for_byte() {
    let r = reference();
    let rows = r.as_array().expect("数组");
    assert!(rows.len() >= 7, "参照样例被删少了");
    let mut bad = vec![];
    for (i, row) in rows.iter().enumerate() {
        let model = row["model"].as_str().unwrap();
        let text = row["text"].as_str().unwrap();
        let want = row["key"].as_str().unwrap();
        let got = cache_key(model, text);
        if got != want {
            bad.push(format!(
                "  #{} model={model:?} text={text:?}\n    want={want}\n     got={got}",
                i + 1
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "{} 条缓存键与 Python 不一致:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

#[test]
fn key_shape_is_lowercase_sha256_hex() {
    for row in reference().as_array().unwrap() {
        let k = cache_key(
            row["model"].as_str().unwrap(),
            row["text"].as_str().unwrap(),
        );
        assert_eq!(k.len(), 64);
        assert!(
            k.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "小写十六进制: {k}"
        );
    }
}

#[test]
fn model_and_text_separate_entries() {
    // 同一句话用不同模型译,结果不能混;文本差一个字符也是另一条
    let a = cache_key("free", "Hello world this is a sentence.");
    assert_eq!(a, cache_key("free", "Hello world this is a sentence."));
    assert_eq!(
        a,
        cache_key("free", "  Hello world this is a sentence.\n"),
        "两端空白不该产生新条目"
    );
    assert_ne!(
        a,
        cache_key("free", "Hello world  this is a sentence."),
        "中间多一个空格是另一段文本"
    );
    assert_ne!(
        a,
        cache_key("qwen", "Hello world this is a sentence."),
        "模型不同 → 键不同"
    );
    assert_ne!(
        a,
        cache_key("free", "Hello world this is another sentence.")
    );
}

#[test]
fn version_is_part_of_the_key() {
    // 这是缓存键存在的理由:版本号进键。改了遮罩规则,旧译文必须失效
    let text = "Some sentence for the version sensitivity check.";
    let now = cache_key_for_version(PIPELINE_VERSION, "free", text);
    let next = cache_key_for_version(PIPELINE_VERSION + 1, "free", text);
    assert_ne!(
        now, next,
        "版本号必须进键 —— 否则改了遮罩规则,旧译文永远命中"
    );
    assert_eq!(now, cache_key("free", text), "cache_key 用的就是当前版本");
}

#[test]
fn translate_code_mode_goes_into_the_key_not_the_version() {
    // translate_code 开时围栏按行遮罩,是另一条流水线:同一句话开 / 关的译文不能互相命中。
    // 关着(默认)时键必须与 0.1.0 逐字节相同,所以模式进的是键里的版本串(v4 → v4c),不是版本号。
    let text = "```bash\n# Verify the build before you commit anything.\n```";
    let off = cache_key("v1", text);
    assert_eq!(
        cache_key_for_mode(PIPELINE_VERSION, false, "v1", text),
        off,
        "关着时的键 = cache_key 的旧结果"
    );
    assert_eq!(cache_key_for_version(PIPELINE_VERSION, "v1", text), off);

    let on = cache_key_for_mode(PIPELINE_VERSION, true, "v1", text);
    assert_ne!(on, off, "同一段文本,开 / 关的键必须不同");
    assert_eq!(
        on,
        cache_key_for_mode(PIPELINE_VERSION, true, "v1", text),
        "开着时的键稳定可复现"
    );
    // 键的最终格式(用 shasum 独立算出来的):sha256("v4c\0v1\0" + 原文.strip()) / sha256("v4\0v1\0" + …)
    assert_eq!(
        on,
        "b77b19e723fb3ae06c37095af29abd93063f01d9e21695220a1e5ca717a2f382"
    );
    assert_eq!(
        off,
        "d7e4fc2720715f0f410fd65d07b4cdba7b513ad9c99bd05119bd5df4f311f7f7"
    );
}
