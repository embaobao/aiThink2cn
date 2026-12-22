//! 策略层:一段文本该不该译。
//!
//! 判定规则放在策略里(最短字符 / 英文单词数 / 连续汉字 / 单词长度),内核是权威 ——
//! 所有插件经 /config 拿同一份,不再各写一套。这里只做纯判定,不做 I/O。

use serde::{Deserialize, Serialize};

/// 翻译策略。字段名和 `config.json5` 里的键一致(serde rename_all = snake_case)。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)] // 没有 Eq:request_timeout_s 是 f64
pub struct Policy {
    /// 短于此不译:拦碎片(如 "OK")。当初设成 24 时列表项、代码引导句全被漏掉 —— 那是 bug,不是特性
    pub min_chars: usize,
    /// 至少几个英文单词才算一句话。默认 2:"Done." 这种单词碎片不译,用户可调成 1
    pub min_words: usize,
    /// 连续几个汉字 = 已是中文
    pub han_run: usize,
    /// 几个字母以上才算一个「单词」
    pub word_run: usize,
    /// 适配器调 /translate 的超时(秒)。策略只是捎带着下发,内核自己不用
    #[serde(default = "default_request_timeout_s")]
    pub request_timeout_s: f64,
    /// 元素级最短长度:给页面注入类插件(Orca / WorkBuddy)用 —— 按钮文字、标签也是短文本,
    /// 在元素这一层需要比段落更高的门槛。内核自己不用
    #[serde(default = "default_element_min_chars")]
    pub element_min_chars: usize,
    /// 单段原文上限(字符数)。超过拒绝翻译(413),不是截断
    #[serde(default = "default_max_chars")]
    pub max_chars: usize,
}

fn default_request_timeout_s() -> f64 {
    8.0
}
fn default_element_min_chars() -> usize {
    12
}
fn default_max_chars() -> usize {
    8000
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            min_chars: 6,
            min_words: 2,
            han_run: 4,
            word_run: 3,
            request_timeout_s: 8.0,
            element_min_chars: 12,
            max_chars: 8000,
        }
    }
}

/// 不译的原因。每条都具体 —— 界面和日志靠它解释「为什么这段没译」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// 太短(含空串)
    Short,
    /// 已含足够多的连续汉字
    AlreadyZh,
    /// 英文单词不够(纯代码 / 数字 / 符号 / 单词碎片)
    NoLatinWords,
    /// 超过单段上限。路由层回 413,不是 200+skip
    TooLong,
    /// 中间件脚本的 `ctx.skip`:这段不译(脚本自己处理)
    Script,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::Short => "short",
            SkipReason::TooLong => "too_long",
            SkipReason::AlreadyZh => "already_zh",
            SkipReason::NoLatinWords => "no_latin_words",
            SkipReason::Script => "script",
        }
    }
}

/// 段落在内核侧的统一判定:可译返回 None,否则返回不译的原因。
pub fn should_translate(text: &str, policy: &Policy) -> Option<SkipReason> {
    let s = text.trim();
    // 字符数(不是字节数):中文一个字算一个
    if s.chars().count() < policy.min_chars {
        return Some(SkipReason::Short);
    }
    if has_han_run(s, policy.han_run) {
        return Some(SkipReason::AlreadyZh);
    }
    if count_words(s, policy.word_run) < policy.min_words {
        return Some(SkipReason::NoLatinWords);
    }
    None
}

/// 有没有连续 n 个汉字(CJK 统一表意文字 + 兼容区 + 扩展 A,和 Python 版的 `[一-鿿]` 一致)。
fn has_han_run(s: &str, n: usize) -> bool {
    let mut run = 0usize;
    for ch in s.chars() {
        // U+4E00..=U+9FFF 是 `一-鿿`;扩展 A(U+3400..=U+4DBF)也该算汉字,Python 版的正则没覆盖,
        // 这里保持一致地只认基本区 —— 改动前先确认 37 条 skip 黄金样例仍然过
        if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            run += 1;
            if run >= n {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

/// 数一数有几个「至少 n 个连续 ASCII 字母」的单词。
fn count_words(s: &str, n: usize) -> usize {
    let n = n.max(1);
    let mut count = 0usize;
    let mut run = 0usize;
    for ch in s.chars() {
        if ch.is_ascii_alphabetic() {
            run += 1;
        } else {
            if run >= n {
                count += 1;
            }
            run = 0;
        }
    }
    if run >= n {
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_are_short() {
        let p = Policy::default();
        assert_eq!(should_translate("", &p), Some(SkipReason::Short));
        assert_eq!(should_translate("   \n  ", &p), Some(SkipReason::Short));
    }

    #[test]
    fn lengths_count_chars_not_bytes() {
        // 长度按字符数算,不按字节:「中文」是 2 个字符、6 个字节。
        // 若按字节算,两个汉字就会被当成「够长」,判定就错了
        let p = Policy::default();
        assert_eq!(
            should_translate("中文", &p),
            Some(SkipReason::Short),
            "2 个字符 < min_chars(6)"
        );
        // 6 个汉字过了长度关,然后被汉字规则拦下
        assert_eq!(
            should_translate("这是一段中文", &p),
            Some(SkipReason::AlreadyZh)
        );
    }

    #[test]
    fn han_run_tolerates_intervening_ascii() {
        // 「连续」指的是相邻汉字之间不能有别的汉字以外的字符 —— 中间夹了英文就断开
        let p = Policy::default();
        assert_eq!(
            should_translate("中文 ok now 回复好了呀", &p),
            Some(SkipReason::AlreadyZh),
            "末尾连续 5 个汉字"
        );
        // 夹开的两段各 2 个,凑不成 4 个连续
        assert_eq!(
            should_translate("中文 ok now 回复 here again more words", &p),
            None
        );
    }
}
