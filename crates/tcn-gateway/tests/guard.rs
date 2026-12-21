//! 守卫层测试:五条判定各守正反两面,拒答前后缀只剥首尾,占位符丢失必须被拒。
//!
//! 说明:本 crate 不允许本模块改 `Cargo.toml`,所以这里先用手写确定性属性测试覆盖
//! 「unmask 不完整 ⇒ guard 必须拒绝」;proptest 作为 dev-dependency 待 lead 接入后替换生成器。

#[path = "../src/guard.rs"]
mod guard;

use guard::{GuardVerdict, guard, strip_refusal};
use tcn_gateway::{mask, unmask};

const NO_TOKENS: &[(usize, String)] = &[];

// ---------- 五条判定各自的正反例 ----------

#[test]
fn empty_or_whitespace_candidate_fails_as_empty() {
    for candidate in ["", "   ", "\n\t  \r\n"] {
        let v = guard("Hello world", candidate, NO_TOKENS);
        assert_eq!(
            v,
            GuardVerdict {
                ok: false,
                reason: Some("empty")
            },
            "candidate={candidate:?}"
        );
    }
}

#[test]
fn non_empty_candidate_passes_empty_check() {
    let v = guard("Hello world", "你好世界", NO_TOKENS);
    assert!(v.ok, "非空译文不应报 empty: {v:?}");
}

#[test]
fn candidate_without_han_fails_no_han() {
    for candidate in ["Hello world", "x", "12345 !!!"] {
        let v = guard("你好世界", candidate, NO_TOKENS);
        assert_eq!(
            v,
            GuardVerdict {
                ok: false,
                reason: Some("no_han")
            },
            "candidate={candidate:?}"
        );
    }
}

#[test]
fn candidate_with_han_passes_no_han_check() {
    let v = guard("Hello world", "你好，世界", NO_TOKENS);
    assert!(v.ok, "含汉字的译文应通过: {v:?}");
}

#[test]
fn candidate_equal_to_source_after_trim_fails_unchanged() {
    let v = guard("  你好世界  ", "你好世界", NO_TOKENS);
    assert_eq!(
        v,
        GuardVerdict {
            ok: false,
            reason: Some("unchanged")
        }
    );
}

#[test]
fn candidate_different_from_source_passes_unchanged_check() {
    let v = guard("Hello world", "你好世界", NO_TOKENS);
    assert!(v.ok, "与原文不同应通过: {v:?}");
}

#[test]
fn candidate_with_leftover_placeholder_fails_placeholder_left() {
    for candidate in ["你好 {{0}} 世界", "你好 {{ 1 }}", "你好｛｛２｝｝"] {
        let v = guard("Hello world {{0}}", candidate, NO_TOKENS);
        assert_eq!(
            v,
            GuardVerdict {
                ok: false,
                reason: Some("placeholder_left")
            },
            "candidate={candidate:?}"
        );
    }
}

#[test]
fn candidate_without_placeholder_passes_placeholder_check() {
    let v = guard("Hello world", "你好世界", NO_TOKENS);
    assert!(v.ok, "无占位符应通过: {v:?}");
    let v = guard("Hello {world}", "你好 {世界}", NO_TOKENS);
    assert!(v.ok, "单个花括号不是占位符: {v:?}");
}

#[test]
fn refusal_prefix_only_candidate_fails_all_prefix() {
    for candidate in ["以下是翻译：", "好的，", "好的，Here is the translation:"] {
        let v = guard("Hello world", candidate, NO_TOKENS);
        assert_eq!(
            v,
            GuardVerdict {
                ok: false,
                reason: Some("all_prefix")
            },
            "candidate={candidate:?}"
        );
    }
}

#[test]
fn refusal_prefix_plus_real_translation_passes() {
    let v = guard("Hello world", "以下是翻译：你好世界", NO_TOKENS);
    assert!(v.ok, "前缀后面有真正的译文应通过: {v:?}");
    let v = guard(
        "Hello world",
        "Here is the translation: 你好世界",
        NO_TOKENS,
    );
    assert!(v.ok, "英文前缀后面有真正的译文应通过: {v:?}");
}

// ---------- 拒答前后缀 ----------

#[test]
fn strip_refusal_removes_three_chinese_refusal_prefixes() {
    for prefix in ["以下是翻译：", "译文如下：", "好的，以下是翻译："] {
        let input = format!("{prefix}你好世界");
        assert_eq!(strip_refusal(&input), "你好世界", "prefix={prefix:?}");
    }
}

#[test]
fn strip_refusal_removes_three_english_refusal_prefixes() {
    for prefix in [
        "Here is the translation: ",
        "Here's the translation: ",
        "Translation: ",
    ] {
        let input = format!("{prefix}Hello world");
        assert_eq!(strip_refusal(&input), "Hello world", "prefix={prefix:?}");
    }
}

#[test]
fn strip_refusal_matches_english_prefixes_case_insensitively() {
    let input = "HERE IS THE TRANSLATION: Hello world";
    assert_eq!(strip_refusal(input), "Hello world");
}

#[test]
fn strip_refusal_removes_known_suffixes() {
    let input = "你好世界\n希望这对你有帮助！";
    assert_eq!(strip_refusal(input), "你好世界");
    let input = "Hello world. Hope this helps!";
    assert_eq!(strip_refusal(input), "Hello world.");
}

#[test]
fn strip_refusal_keeps_mid_text_phrase_that_looks_like_a_prefix() {
    let input = "这是正文，以下是命令：跑测试，后面还有字";
    assert_eq!(strip_refusal(input), input, "出现在中间的类似前缀不能被剥");
}

#[test]
fn strip_refusal_does_not_remove_uncertain_colon_phrases() {
    let input = "以下是命令：运行 cargo test";
    assert_eq!(strip_refusal(input), input, "「以下是命令：」不是拒答前缀");
}

// ---------- 剥完必须仍有汉字 ----------

#[test]
fn guard_rejects_prefix_followed_by_han_less_text_as_all_prefix() {
    let v = guard("Hello world", "以下是翻译：Hello world", NO_TOKENS);
    assert_eq!(
        v,
        GuardVerdict {
            ok: false,
            reason: Some("all_prefix")
        }
    );
    let v = guard("Hello world", "Here is the translation: hello", NO_TOKENS);
    // 原文本身不含汉字,整段先撞 no_han 更早
    assert_eq!(
        v,
        GuardVerdict {
            ok: false,
            reason: Some("no_han")
        }
    );
}

#[test]
fn guard_rejects_candidate_where_han_only_lived_in_refusal_affix() {
    // 「以下是翻译：」里有汉字,但剥掉前缀后只剩英文 → 剥完没有汉字,判 all_prefix
    let v = guard("some source text", "以下是翻译：still English", NO_TOKENS);
    assert_eq!(
        v,
        GuardVerdict {
            ok: false,
            reason: Some("all_prefix")
        }
    );
}

// ---------- 占位符还原完整性 ----------

#[test]
fn guard_rejects_missing_restored_token() {
    let tokens = vec![(0usize, "https://example.com/x".to_string())];
    let v = guard(
        "See https://example.com/x for details",
        "请查看详情",
        &tokens,
    );
    assert!(!v.ok, "丢了一个已还原 token 的译文不能通过");
}

#[test]
fn guard_accepts_all_tokens_restored_in_order() {
    let tokens = vec![
        (0usize, "https://example.com/x".to_string()),
        (1usize, "src/main.rs".to_string()),
    ];
    let v = guard(
        "See https://example.com/x and src/main.rs",
        "请查看 https://example.com/x 和 src/main.rs",
        &tokens,
    );
    assert!(v.ok, "两个 token 都还原且顺序正确应通过: {v:?}");
}

#[test]
fn guard_orders_checks_and_reports_first_failure() {
    // empty 优先于 no_han
    assert_eq!(guard("Hello", "", NO_TOKENS).reason, Some("empty"));
    // no_han 优先于 unchanged(原文无汉字时,原样返回也先报 no_han)
    assert_eq!(
        guard("Hello world", "Hello world", NO_TOKENS).reason,
        Some("no_han")
    );
    // unchanged 优先于 placeholder_left
    assert_eq!(
        guard("你好 {{0}}", "你好 {{0}}", NO_TOKENS).reason,
        Some("unchanged")
    );
    // placeholder_left 优先于 all_prefix
    assert_eq!(
        guard("Hello", "以下是翻译：{{0}}", NO_TOKENS).reason,
        Some("placeholder_left")
    );
}

// ---------- 纯函数约束 ----------

#[test]
fn guard_module_has_no_io_imports() {
    let src = include_str!("../src/guard.rs");
    for forbidden in ["use std::fs", "reqwest", "tokio"] {
        assert!(!src.contains(forbidden), "guard.rs 不得出现 {forbidden:?}");
    }
}

// ---------- 属性:unmask 不完整 ⇒ guard 必须拒绝 ----------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

fn random_source(rng: &mut Rng) -> String {
    let pieces = [
        "hello",
        " world",
        " ",
        "\n",
        "https://example.com/a",
        "src/main.rs",
        "`code()`",
        "#123",
        "你好",
        "翻译",
        "命令",
        "{{0}}",
        "{{1}}",
        "foo_bar",
        "a/b/c",
        "**bold**",
        "```",
        "?",
        "：",
        "a",
        "😀",
        "See ",
        "details",
        "foo(bar)",
        "@scope/pkg",
    ];
    let count = rng.below(8) + 1;
    let mut s = String::new();
    for _ in 0..count {
        s.push_str(pieces[rng.below(pieces.len())]);
    }
    s
}

fn corrupted_masked(rng: &mut Rng, masked: &str, token_indices: &[usize]) -> String {
    let mut out = masked.to_string();
    if token_indices.is_empty() {
        return out;
    }
    match rng.below(4) {
        0 => out,
        1 => {
            let idx = token_indices[rng.below(token_indices.len())];
            out = out.replace(&format!("{{{{{idx}}}}}"), "");
            out
        }
        2 => {
            let idx = token_indices[rng.below(token_indices.len())];
            out = out.replace(&format!("{{{{{idx}}}}}"), "{{999}}");
            out
        }
        _ => {
            if out.is_empty() {
                return out;
            }
            let mut bytes = out.into_bytes();
            let pos = rng.below(bytes.len());
            if bytes[pos].is_ascii() {
                bytes[pos] = if rng.below(2) == 0 { b'x' } else { b' ' };
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }
}

#[test]
fn incomplete_unmask_always_rejected_by_guard_property() {
    // 确定性属性测试:覆盖足够多随机源码及其被破坏的遮罩串。
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut incomplete_checked = 0usize;
    for _ in 0..2000 {
        let src = random_source(&mut rng);
        let (base_masked, tokens) = mask(&src, false);
        let indices: Vec<usize> = tokens.iter().map(|(i, _)| *i).collect();
        let masked = corrupted_masked(&mut rng, &base_masked, &indices);
        let (unmasked, complete) = unmask(&masked, &tokens);
        if !complete {
            incomplete_checked += 1;
            let verdict = guard(&src, &unmasked, &tokens);
            assert!(
                !verdict.ok,
                "unmask complete=false 但 guard 放行: src={src:?} masked={masked:?} unmasked={unmasked:?} tokens={tokens:?} verdict={verdict:?}"
            );
        }
    }
    assert!(
        incomplete_checked > 100,
        "属性测试应实际命中足够多不完整用例,仅 {incomplete_checked}"
    );
}
