//! 守卫:判断译文能不能进缓存、能不能返回给插件。
//!
//! 只做纯函数判定,不做任何 I/O。判定按固定顺序短路,第一条不过就停。

use std::sync::LazyLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardVerdict {
    pub ok: bool,
    pub reason: Option<&'static str>,
}

static HAN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\p{Han}").ok());
static PLACEHOLDER_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?:\{|｛)\s*(?:\{|｛)\s*[0-9０-９]+\s*(?:\}|｝)\s*(?:\}|｝)").ok()
});

const CN_PREFIXES: &[&str] = &[
    "好的，",
    "好的:",
    "好的：",
    "好的,",
    "当然，",
    "没问题，",
    "当然,",
    "没问题,",
    "以下是翻译：",
    "以下是翻译:",
    "以下是译文：",
    "以下是译文:",
    "以下是翻译结果：",
    "以下是翻译结果:",
    "以下是中文翻译：",
    "以下是中文翻译:",
    "译文如下：",
    "译文如下:",
    "翻译如下：",
    "翻译如下:",
    "翻译结果：",
    "翻译结果:",
];

const EN_PREFIXES: &[&str] = &[
    "sure,",
    "sure!",
    "certainly,",
    "certainly!",
    "of course,",
    "okay,",
    "ok,",
    "alright,",
    "here is the translation:",
    "here is the translation：",
    "here is your translation:",
    "here is your translation：",
    "here's the translation:",
    "here's the translation：",
    "here is the chinese translation:",
    "here is the chinese translation：",
    "here's the chinese translation:",
    "here's the chinese translation：",
    "here is the translated text:",
    "here is the translated text：",
    "here's the translated text:",
    "here's the translated text：",
    "translation:",
    "translation：",
];

const CN_SUFFIXES: &[&str] = &[
    "希望这对你有帮助。",
    "希望这对你有帮助！",
    "希望这对你有帮助",
    "希望这有帮助。",
    "希望这有帮助！",
    "希望这有帮助",
    "希望对你有帮助。",
    "希望对你有帮助！",
    "希望能帮到你。",
    "希望能帮到你！",
    "如果还有问题请告诉我。",
    "如有问题请随时告诉我。",
    "以上是翻译。",
    "以上是翻译！",
    "以上为翻译。",
    "以上为翻译！",
    "（以上是翻译）",
    "（以上为翻译）",
];

const EN_SUFFIXES: &[&str] = &[
    "hope this helps!",
    "hope this helps.",
    "hope this helps",
    "hope that helps!",
    "hope that helps.",
    "hope that helps",
    "let me know if you need anything else.",
    "let me know if you need anything else",
    "let me know if you have any other questions.",
    "let me know if you have any other questions",
    "let me know if you have any questions.",
    "let me know if you have any questions",
    "feel free to ask!",
    "feel free to ask.",
];

fn has_han(text: &str) -> bool {
    HAN_RE.as_ref().is_some_and(|re| re.is_match(text))
}

fn has_leftover_placeholder(text: &str) -> bool {
    PLACEHOLDER_RE.as_ref().is_some_and(|re| re.is_match(text))
}

fn strip_prefix_once(text: &str) -> Option<&str> {
    let text = text.trim_start();
    for prefix in CN_PREFIXES {
        if let Some(rest) = text.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    for prefix in EN_PREFIXES {
        if text.len() >= prefix.len() && text.is_char_boundary(prefix.len()) {
            let head = &text[..prefix.len()];
            if head.eq_ignore_ascii_case(prefix) {
                return Some(&text[prefix.len()..]);
            }
        }
    }
    None
}

fn strip_suffix_once(text: &str) -> Option<&str> {
    let text = text.trim_end();
    for suffix in CN_SUFFIXES {
        if let Some(head) = text.strip_suffix(suffix) {
            return Some(head);
        }
    }
    for suffix in EN_SUFFIXES {
        if text.len() >= suffix.len() && text.is_char_boundary(text.len() - suffix.len()) {
            let tail = &text[text.len() - suffix.len()..];
            if tail.eq_ignore_ascii_case(suffix) {
                return Some(&text[..text.len() - suffix.len()]);
            }
        }
    }
    None
}

/// 剥掉模型输出的拒答前后缀。只剥首尾,不改写中间正文。
pub fn strip_refusal(text: &str) -> String {
    let mut text = text.trim();
    loop {
        let before = text.len();
        if let Some(rest) = strip_prefix_once(text) {
            text = rest.trim_start();
        }
        if let Some(rest) = strip_suffix_once(text) {
            text = rest.trim_end();
        }
        if text.len() == before {
            break;
        }
    }
    text.to_string()
}

fn tokens_restored(src: &str, candidate: &str, tokens: &[(usize, String)]) -> bool {
    for (_, value) in tokens {
        if value.is_empty() {
            continue;
        }
        // 原文里出现的每个技术片段都应在译文里出现同样多次;少于原文说明有 token 丢了
        let expected = src.matches(value.as_str()).count();
        if candidate.matches(value.as_str()).count() < expected {
            return false;
        }
    }
    true
}

fn reject(reason: &'static str) -> GuardVerdict {
    GuardVerdict {
        ok: false,
        reason: Some(reason),
    }
}

/// 译文能不能进缓存、能不能返回给插件。只判定,不改写。
///
/// `candidate` 是已尽量还原的译文,`tokens` 是遮罩阶段登记的占位符表。
pub fn guard(src: &str, candidate: &str, tokens: &[(usize, String)]) -> GuardVerdict {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return reject("empty");
    }
    if !has_han(trimmed) {
        return reject("no_han");
    }
    if trimmed == src.trim() {
        return reject("unchanged");
    }
    if has_leftover_placeholder(trimmed) {
        return reject("placeholder_left");
    }
    let stripped = strip_refusal(candidate);
    if stripped.is_empty() || !has_han(&stripped) {
        return reject("all_prefix");
    }
    if stripped == src.trim() {
        return reject("unchanged");
    }
    if !tokens_restored(src, &stripped, tokens) {
        return reject("placeholder_missing");
    }
    GuardVerdict {
        ok: true,
        reason: None,
    }
}
