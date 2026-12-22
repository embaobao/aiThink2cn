//! 遮罩层:把 Markdown 结构 / 代码 / 路径 / URL / 技术标识符替换成 {{n}} 占位符。
//!
//! 逐行移植自 0.1.0(Python 版网关)的遮罩实现,它又移植自 WhiteBr1ck/agy-powertools 的 `lib/translator.mjs`;
//! 与上游逐条对照的证据是 tests/mask_golden.rs 与 tests/fixtures/mask-golden.jsonl。本文件移植的 `_mask` / `mask` /
//! `unmask` / `should_skip` / `_is_target_language`。Python `re` 的 look-around 与反向引用
//! 用 fancy-regex 承载;Python `re.ASCII` 语义通过显式 ASCII 字符类与边界 look-around 还原。

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use fancy_regex::Regex;

const JS_WS: &str = r" \t\n\r\f\v\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ufeff";

const LATIN: &str = r"\u0041-\u005a\u0061-\u007a\u00aa\u00ba\u00c0-\u00d6\u00d8-\u00f6\u00f8-\u02b8\u02e0-\u02e4\u1d00-\u1d25\u1d2c-\u1d5c\u1d62-\u1d65\u1d6b-\u1d77\u1d79-\u1dbe\u1e00-\u1eff\u2071\u207f\u2090-\u209c\u212a-\u212b\u2132\u214e\u2160-\u2188\u2c60-\u2c7f\ua722-\ua787\ua78b-\ua7dc\ua7f1-\ua7ff\uab30-\uab5a\uab5c-\uab64\uab66-\uab69\ufb00-\ufb06\uff21-\uff3a\uff41-\uff5a\U00010780-\U00010785\U00010787-\U000107b0\U000107b2-\U000107ba\U0001df00-\U0001df1e\U0001df25-\U0001df2a";

const MARK: &str = r"\u0300-\u036f\u0483-\u0489\u0591-\u05bd\u05bf\u05c1-\u05c2\u05c4-\u05c5\u05c7\u0610-\u061a\u064b-\u065f\u0670\u06d6-\u06dc\u06df-\u06e4\u06e7-\u06e8\u06ea-\u06ed\u0711\u0730-\u074a\u07a6-\u07b0\u07eb-\u07f3\u07fd\u0816-\u0819\u081b-\u0823\u0825-\u0827\u0829-\u082d\u0859-\u085b\u0897-\u089f\u08ca-\u08e1\u08e3-\u0903\u093a-\u093c\u093e-\u094f\u0951-\u0957\u0962-\u0963\u0981-\u0983\u09bc\u09be-\u09c4\u09c7-\u09c8\u09cb-\u09cd\u09d7\u09e2-\u09e3\u09fe\u0a01-\u0a03\u0a3c\u0a3e-\u0a42\u0a47-\u0a48\u0a4b-\u0a4d\u0a51\u0a70-\u0a71\u0a75\u0a81-\u0a83\u0abc\u0abe-\u0ac5\u0ac7-\u0ac9\u0acb-\u0acd\u0ae2-\u0ae3\u0afa-\u0aff\u0b01-\u0b03\u0b3c\u0b3e-\u0b44\u0b47-\u0b48\u0b4b-\u0b4d\u0b55-\u0b57\u0b62-\u0b63\u0b82\u0bbe-\u0bc2\u0bc6-\u0bc8\u0bca-\u0bcd\u0bd7\u0c00-\u0c04\u0c3c\u0c3e-\u0c44\u0c46-\u0c48\u0c4a-\u0c4d\u0c55-\u0c56\u0c62-\u0c63\u0c81-\u0c83\u0cbc\u0cbe-\u0cc4\u0cc6-\u0cc8\u0cca-\u0ccd\u0cd5-\u0cd6\u0ce2-\u0ce3\u0cf3\u0d00-\u0d03\u0d3b-\u0d3c\u0d3e-\u0d44\u0d46-\u0d48\u0d4a-\u0d4d\u0d57\u0d62-\u0d63\u0d81-\u0d83\u0dca\u0dcf-\u0dd4\u0dd6\u0dd8-\u0ddf\u0df2-\u0df3\u0e31\u0e34-\u0e3a\u0e47-\u0e4e\u0eb1\u0eb4-\u0ebc\u0ec8-\u0ece\u0f18-\u0f19\u0f35\u0f37\u0f39\u0f3e-\u0f3f\u0f71-\u0f84\u0f86-\u0f87\u0f8d-\u0f97\u0f99-\u0fbc\u0fc6\u102b-\u103e\u1056-\u1059\u105e-\u1060\u1062-\u1064\u1067-\u106d\u1071-\u1074\u1082-\u108d\u108f\u109a-\u109d\u135d-\u135f\u1712-\u1715\u1732-\u1734\u1752-\u1753\u1772-\u1773\u17b4-\u17d3\u17dd\u180b-\u180d\u180f\u1885-\u1886\u18a9\u1920-\u192b\u1930-\u193b\u1a17-\u1a1b\u1a55-\u1a5e\u1a60-\u1a7c\u1a7f\u1ab0-\u1add\u1ae0-\u1aeb\u1b00-\u1b04\u1b34-\u1b44\u1b6b-\u1b73\u1b80-\u1b82\u1ba1-\u1bad\u1be6-\u1bf3\u1c24-\u1c37\u1cd0-\u1cd2\u1cd4-\u1ce8\u1ced\u1cf4\u1cf7-\u1cf9\u1dc0-\u1dff\u20d0-\u20f0\u2cef-\u2cf1\u2d7f\u2de0-\u2dff\u302a-\u302f\u3099-\u309a\ua66f-\ua672\ua674-\ua67d\ua69e-\ua69f\ua6f0-\ua6f1\ua802\ua806\ua80b\ua823-\ua827\ua82c\ua880-\ua881\ua8b4-\ua8c5\ua8e0-\ua8f1\ua8ff\ua926-\ua92d\ua947-\ua953\ua980-\ua983\ua9b3-\ua9c0\ua9e5\uaa29-\uaa36\uaa43\uaa4c-\uaa4d\uaa7b-\uaa7d\uaab0\uaab2-\uaab4\uaab7-\uaab8\uaabe-\uaabf\uaac1\uaaeb-\uaaef\uaaf5-\uaaf6\uabe3-\uabea\uabec-\uabed\ufb1e\ufe00-\ufe0f\ufe20-\ufe2f\U000101fd\U000102e0\U00010376-\U0001037a\U00010a01-\U00010a03\U00010a05-\U00010a06\U00010a0c-\U00010a0f\U00010a38-\U00010a3a\U00010a3f\U00010ae5-\U00010ae6\U00010d24-\U00010d27\U00010d69-\U00010d6d\U00010eab-\U00010eac\U00010efa-\U00010eff\U00010f46-\U00010f50\U00010f82-\U00010f85\U00011000-\U00011002\U00011038-\U00011046\U00011070\U00011073-\U00011074\U0001107f-\U00011082\U000110b0-\U000110ba\U000110c2\U00011100-\U00011102\U00011127-\U00011134\U00011145-\U00011146\U00011173\U00011180-\U00011182\U000111b3-\U000111c0\U000111c9-\U000111cc\U000111ce-\U000111cf\U0001122c-\U00011237\U0001123e\U00011241\U000112df-\U000112ea\U00011300-\U00011303\U0001133b-\U0001133c\U0001133e-\U00011344\U00011347-\U00011348\U0001134b-\U0001134d\U00011357\U00011362-\U00011363\U00011366-\U0001136c\U00011370-\U00011374\U000113b8-\U000113c0\U000113c2\U000113c5\U000113c7-\U000113ca\U000113cc-\U000113d0\U000113d2\U000113e1-\U000113e2\U00011435-\U00011446\U0001145e\U000114b0-\U000114c3\U000115af-\U000115b5\U000115b8-\U000115c0\U000115dc-\U000115dd\U00011630-\U00011640\U000116ab-\U000116b7\U0001171d-\U0001172b\U0001182c-\U0001183a\U00011930-\U00011935\U00011937-\U00011938\U0001193b-\U0001193e\U00011940\U00011942-\U00011943\U000119d1-\U000119d7\U000119da-\U000119e0\U000119e4\U00011a01-\U00011a0a\U00011a33-\U00011a39\U00011a3b-\U00011a3e\U00011a47\U00011a51-\U00011a5b\U00011a8a-\U00011a99\U00011b60-\U00011b67\U00011c2f-\U00011c36\U00011c38-\U00011c3f\U00011c92-\U00011ca7\U00011ca9-\U00011cb6\U00011d31-\U00011d36\U00011d3a\U00011d3c-\U00011d3d\U00011d3f-\U00011d45\U00011d47\U00011d8a-\U00011d8e\U00011d90-\U00011d91\U00011d93-\U00011d97\U00011ef3-\U00011ef6\U00011f00-\U00011f01\U00011f03\U00011f34-\U00011f3a\U00011f3e-\U00011f42\U00011f5a\U00013440\U00013447-\U00013455\U0001611e-\U0001612f\U00016af0-\U00016af4\U00016b30-\U00016b36\U00016f4f\U00016f51-\U00016f87\U00016f8f-\U00016f92\U00016fe4\U00016ff0-\U00016ff1\U0001bc9d-\U0001bc9e\U0001cf00-\U0001cf2d\U0001cf30-\U0001cf46\U0001d165-\U0001d169\U0001d16d-\U0001d172\U0001d17b-\U0001d182\U0001d185-\U0001d18b\U0001d1aa-\U0001d1ad\U0001d242-\U0001d244\U0001da00-\U0001da36\U0001da3b-\U0001da6c\U0001da75\U0001da84\U0001da9b-\U0001da9f\U0001daa1-\U0001daaf\U0001e000-\U0001e006\U0001e008-\U0001e018\U0001e01b-\U0001e021\U0001e023-\U0001e024\U0001e026-\U0001e02a\U0001e08f\U0001e130-\U0001e136\U0001e2ae\U0001e2ec-\U0001e2ef\U0001e4ec-\U0001e4ef\U0001e5ee-\U0001e5ef\U0001e6e3\U0001e6e6\U0001e6ee-\U0001e6ef\U0001e6f5\U0001e8d0-\U0001e8d6\U0001e944-\U0001e94a\U000e0100-\U000e01ef";

const TECHNICAL_FILE_EXTENSIONS: &str = "js|mjs|cjs|ts|tsx|jsx|json|jsonc|jsonl|md|txt|yml|yaml|toml|ini|env|sh|ps1|cmd|bat|py|rb|go|mod|rs|java|kt|c|cc|cpp|h|hpp|cs|php|sql|css|scss|less|html|htm|xml|svg|vue|svelte|wasm|lock|cfg|conf|log|db|sqlite|csv|proto|gradle|cmake|mk|plist|lnk";

const SCOPED_PACKAGE: &str = r"[a-z0-9][a-z0-9._-]*/[a-z0-9](?:[a-z0-9._-]*[a-z0-9_-])?";

const HAN: &str = r"\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u3005\u3007\u3021-\u3029\u3038-\u303b\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufa6d\ufa70-\ufad9\U00016fe2-\U00016fe3\U00016ff0-\U00016ff6\U00020000-\U0002a6df\U0002a700-\U0002b81d\U0002b820-\U0002cead\U0002ceb0-\U0002ebe0\U0002ebf0-\U0002ee5d\U0002f800-\U0002fa1d\U00030000-\U0003134a\U00031350-\U00033479";
const HIRAGANA: &str =
    r"\u3041-\u3096\u309d-\u309f\U0001b001-\U0001b11f\U0001b132\U0001b150-\U0001b152\U0001f200";
const KATAKANA: &str = r"\u30a1-\u30fa\u30fd-\u30ff\u31f0-\u31ff\u32d0-\u32fe\u3300-\u3357\uff66-\uff6f\uff71-\uff9d\U0001aff0-\U0001aff3\U0001aff5-\U0001affb\U0001affd-\U0001affe\U0001b000\U0001b120-\U0001b122\U0001b155\U0001b164-\U0001b167";
const HANGUL: &str = r"\u1100-\u11ff\u302e-\u302f\u3131-\u318e\u3200-\u321e\u3260-\u327e\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uffa0-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc";
const CYRILLIC: &str = r"\u0400-\u0484\u0487-\u052f\u1c80-\u1c8a\u1d2b\u1d78\u2de0-\u2dff\ua640-\ua69f\ufe2e-\ufe2f\U0001e030-\U0001e06d\U0001e08f";
const THAI: &str = r"\u0e01-\u0e3a\u0e40-\u0e5b";

fn js(pattern: &str) -> String {
    pattern
        .replace("~S~", &format!("[{JS_WS}]"))
        .replace("~s~", JS_WS)
}

fn technical_token_pattern() -> String {
    let mut p = String::from(r"(?<![0-9A-Za-z_");
    p.push_str(LATIN);
    p.push_str(MARK);
    p.push_str(r#".$@%/\\-])(?:"#);
    p.push_str(r#"[A-Za-z_$][0-9A-Za-z_$]*\.[A-Za-z_$][0-9A-Za-z_$]*\((?:(?!\{\{~S~*[0-9]+~S~*\}\})[^()\r\n]){0,40}\)|"#);
    p.push_str(r#"[0-9A-Za-z_-]+(?:\.[0-9A-Za-z_-]+)*\.(?:"#);
    p.push_str(TECHNICAL_FILE_EXTENSIONS);
    p.push_str(r#")(?::[0-9]+(?::[0-9]+)?|#L[0-9]+(?:-L[0-9]+)?)?|"#);
    p.push_str(r#"--[A-Za-z0-9][0-9A-Za-z_-]*|\$[A-Z][A-Z0-9_]+|%[A-Z][A-Z0-9_]+%|@"#);
    p.push_str(SCOPED_PACKAGE);
    p.push_str(r#"|[A-Za-z][A-Za-z0-9]*_[0-9A-Za-z_]+|[a-z][a-z0-9]*[A-Z][A-Za-z0-9]*"#);
    p.push_str(r#")(?![0-9A-Za-z_"#);
    p.push_str(LATIN);
    p.push_str(MARK);
    p.push_str(r#"$@%/\\-]|\.+[0-9A-Za-z_])"#);
    p
}

static USED_PLACEHOLDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*(\d+)\s*\}\}").unwrap());
static HR_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t]*(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})[ \t]*\r?$").unwrap()
});
static FENCE_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([ \t]*)(`{3,}|~{3,})([^\n]*)$").unwrap());
static CODE_COMMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t]*(#|//|--)[ \t]?[^!\[=:]").unwrap());
static INLINE_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(`+)([^\n]*?)\1").unwrap());
static URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&js(r#"https?://[^~s~<>"'`\])]+"#)).unwrap());
static WIN_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&js(
        r#"(?<![0-9A-Za-z_])[A-Za-z]:\\(?:[^~s~"'`<>|*?]+\\)*[^~s~"'`<>|*?]+|(?<![0-9A-Za-z_])[A-Za-z]:/(?:[^~s~"'`<>|*?]+/)+[^~s~"'`<>|*?]+"#,
    ))
    .unwrap()
});
static POSIX_OR_REL_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&js(concat!(
        r#"(?<![A-Za-z0-9_.:])(?:(?:\.\.?|~)/[^~s~"'`<>),;:!?]+"#,
        r#"|/(?:Users|home|etc|var|tmp|opt|usr|bin|lib|src|app|mnt|proc|dev|Applications|Library|System|Volumes)(?:/[^~s~"'`<>),;:!?]+)+"#,
        r#"|(?:[A-Za-z0-9_.-]+/)+[A-Za-z0-9_.-]+\.[A-Za-z][A-Za-z0-9]{0,7}(?::[0-9]+(?::[0-9]+)?|#L[0-9]+(?:-L[0-9]+)?)?)(?![A-Za-z0-9_/-])"#,
    )))
    .unwrap()
});
static ISSUE_REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&js(r"(?:^|(?<=[~s~(]))#[0-9]{1,5}(?![0-9A-Za-z_])")).unwrap());
static SCOPED_PACKAGE_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^{SCOPED_PACKAGE}$")).unwrap());
static TECHNICAL_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&js(&technical_token_pattern())).unwrap());
static PLACEHOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&js(
        r#"(?:\{|｛)~S~*(?:\{|｛)~S~*([0-9０-９]+)~S~*(?:\}|｝)~S~*(?:\}|｝)"#,
    ))
    .unwrap()
});
static PLACEHOLDER_PLAIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&js(r"\{\{[0-9]+\}\}")).unwrap());

static ENGLISH_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?<![0-9A-Za-z_])(?:the|and|that|with|this|from|have|will|should|would|could|into|about|check|need|using|there|their|which|when|where|because|before|after)(?![0-9A-Za-z_])").unwrap()
});
static FRENCH_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Python re.ASCII 下 `\bêtre` 的 ê 不是 ASCII 词字符,左边界只在前一个字符是 ASCII 词字符时成立
    Regex::new(r"(?i:(?<![0-9A-Za-z_])(?:les|des|une|pour|dans|avec|nous|vous|est|sont|mais|comme|aussi|cette|chez)(?![0-9A-Za-z_])|(?<=[0-9A-Za-z_])être(?![0-9A-Za-z_]))|[àâæçéèêëîïôœùûüÿ]").unwrap()
});
static GERMAN_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    // 同上:`\büber` 在 Python re.ASCII 下要求前一个字符是 ASCII 词字符
    Regex::new(r"(?i:(?<![0-9A-Za-z_])(?:der|die|das|und|ist|nicht|mit|auf|für|eine|einen|einem|werden|kann|auch|oder)(?![0-9A-Za-z_])|(?<=[0-9A-Za-z_])über(?![0-9A-Za-z_]))|[äöüß]").unwrap()
});
static SPANISH_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i:(?<![0-9A-Za-z_])(?:los|las|una|para|por|con|como|pero|más|este|esta|entre|sobre|desde|está|son)(?![0-9A-Za-z_]))|[áéíóúñ¿¡]").unwrap()
});
static PORTUGUESE_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i:(?<![0-9A-Za-z_])(?:para|como|mais|uma|isso|este|esta|entre|sobre|desde|pelo|pela|dos|das|nos|nas|sem|mas|porque|quando|onde|pode|aqui|fazer|agora|muito|tudo|cada|outro|outra|ainda)(?![0-9A-Za-z_])|(?<![0-9A-Za-z_.])com(?![0-9A-Za-z_]))|[ãõçáéíóúâêôà]").unwrap()
});
static VIETNAMESE_UNIQUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ăâđơưĂÂĐƠƯằắẳẵặầấẩẫậềếểễệồốổỗộờớởỡợừứửữự]").unwrap());
static TURKISH_UNIQUE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ğĞıİşŞ]").unwrap());
static TURKISH_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?<!\p{L})(?:ve|ile|bir|bu|için|gibi|olarak|daha|olan|veya|ancak|fakat|çünkü|eğer|değil|üzerinde|sonra|önce|hata|dosya|komut|işlem|kontrol|tamamlandı|güncelleme|ayarlar|başarılı|çalışıyor|bekleniyor|yapılandırma|sonuç)(?!\p{L})").unwrap()
});
static SCRIPTS: LazyLock<[Regex; 6]> = LazyLock::new(|| {
    [
        Regex::new(&format!("[{HAN}]")).unwrap(),
        Regex::new(&format!("[{HIRAGANA}{KATAKANA}]")).unwrap(),
        Regex::new(&format!("[{HANGUL}]")).unwrap(),
        Regex::new(&format!("[{CYRILLIC}]")).unwrap(),
        Regex::new(&format!("[{THAI}]")).unwrap(),
        Regex::new(&format!("[{LATIN}]")).unwrap(),
    ]
});
static NON_LETTER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\P{L}+").unwrap());
static ANY_LETTER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{L}").unwrap());
static ASCII_LETTER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]").unwrap());
static ACRONYM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<![0-9A-Za-z_])[A-Z]{2,6}(?![0-9A-Za-z_])").unwrap());

const SKIP_TARGETS: &[&str] = &["zh-CN", "zh-TW", "en", "ja", "ko"];

struct Masker {
    used: HashSet<usize>,
    tokens: Vec<(usize, String)>,
    next_idx: usize,
}

impl Masker {
    fn new(text: &str) -> Self {
        let mut used = HashSet::new();
        for caps in USED_PLACEHOLDER_RE.captures_iter(text) {
            let caps = caps.unwrap();
            if let Some(m) = caps.get(1)
                && let Ok(n) = m.as_str().parse::<usize>()
            {
                used.insert(n);
            }
        }
        Self {
            used,
            tokens: Vec::new(),
            next_idx: 0,
        }
    }

    fn register(&mut self, value: &str) -> String {
        while self.used.contains(&self.next_idx) {
            self.next_idx += 1;
        }
        self.used.insert(self.next_idx);
        self.tokens.push((self.next_idx, value.to_string()));
        self.next_idx += 1;
        format!("{{{{{}}}}}", self.next_idx - 1)
    }
}

fn replace_matches<F>(text: &str, re: &Regex, mut f: F) -> String
where
    F: FnMut(&str) -> String,
{
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for m in re.find_iter(text) {
        let m = m.unwrap();
        out.push_str(&text[last..m.start()]);
        out.push_str(&f(m.as_str()));
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

fn is_close_fence(line: &str, fence_char: char, fence_len: usize) -> bool {
    let s = line.trim_start_matches([' ', '\t']);
    let count = s.chars().take_while(|&c| c == fence_char).count();
    if count < fence_len {
        return false;
    }
    let rest = &s[count..];
    let rest = rest.trim_start_matches([' ', '\t']);
    let rest = rest.strip_suffix('\r').unwrap_or(rest);
    rest.is_empty()
}

fn trim_url_trailing_punctuation(raw_url: &str) -> (&str, &str) {
    let mut split = raw_url.len();
    loop {
        if split == 0 {
            break;
        }
        let url = &raw_url[..split];
        let last = url.chars().last().unwrap();
        let last_len = last.len_utf8();
        let trim = matches!(last, '.' | ',' | ';' | ':' | '!' | '?')
            || (last == ')' && url.matches('(').count() < url.matches(')').count());
        if trim {
            split -= last_len;
        } else {
            break;
        }
    }
    (&raw_url[..split], &raw_url[split..])
}

fn mask_core(
    text: &str,
    translate_comments: bool,
) -> (String, Vec<(usize, String)>, HashSet<usize>) {
    let mut masker = Masker::new(text);

    // Pass 1: 围栏代码块与独立水平线(逐行状态机)
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out_lines: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Ok(Some(open)) = FENCE_OPEN_RE.captures(line) {
            let fence = open.get(2).unwrap().as_str();
            let fence_char = fence.chars().next().unwrap();
            let fence_len = fence.chars().count();
            let mut block_lines: Vec<&str> = vec![line];
            i += 1;
            while i < lines.len() {
                block_lines.push(lines[i]);
                if is_close_fence(lines[i], fence_char, fence_len) {
                    i += 1;
                    break;
                }
                i += 1;
            }
            if !translate_comments {
                let joined = block_lines.join("\n");
                let token = masker.register(&joined);
                out_lines.push(token);
            } else {
                let open_token = masker.register(block_lines[0]);
                out_lines.push(open_token);
                let inner: &[&str] = if block_lines.len() > 1 {
                    &block_lines[1..block_lines.len() - 1]
                } else {
                    &[]
                };
                for inner_line in inner {
                    if let Ok(Some(cap)) = CODE_COMMENT_RE.captures(inner_line) {
                        let end = cap.get(1).unwrap().end();
                        let prefix = masker.register(&inner_line[..end]);
                        out_lines.push(format!("{prefix}{}", &inner_line[end..]));
                    } else {
                        let token = masker.register(inner_line);
                        out_lines.push(token);
                    }
                }
                if block_lines.len() > 1 {
                    let token = masker.register(block_lines[block_lines.len() - 1]);
                    out_lines.push(token);
                }
            }
            continue;
        }
        if HR_LINE_RE.is_match(line).unwrap() {
            let token = masker.register(line);
            out_lines.push(token);
            i += 1;
            continue;
        }
        out_lines.push(line.to_string());
        i += 1;
    }
    let mut masked = out_lines.join("\n");

    // Pass 2: 行内代码
    let next = replace_matches(&masked, &INLINE_CODE_RE, |m| masker.register(m));
    masked = next;

    // Pass 3: URL
    let next = replace_matches(&masked, &URL_RE, |raw| {
        let (url, suffix) = trim_url_trailing_punctuation(raw);
        if url.is_empty() {
            raw.to_string()
        } else {
            format!("{}{}", masker.register(url), suffix)
        }
    });
    masked = next;

    // Pass 4: Windows 路径 / POSIX 绝对路径 / 相对路径 / 工程文件路径
    let next = replace_matches(&masked, &WIN_PATH_RE, |m| masker.register(m));
    masked = next;
    let mut pieces = String::with_capacity(masked.len());
    let mut pos = 0;
    for m in POSIX_OR_REL_PATH_RE.find_iter(&masked) {
        let m = m.unwrap();
        let start = m.start();
        let end = m.end();
        let matched = m.as_str();
        if start > 0
            && masked.as_bytes()[start - 1] == b'@'
            && SCOPED_PACKAGE_PATH_RE.is_match(matched).unwrap()
        {
            continue;
        }
        pieces.push_str(&masked[pos..start]);
        let token = masker.register(matched);
        pieces.push_str(&token);
        pos = end;
    }
    pieces.push_str(&masked[pos..]);
    masked = pieces;

    // Pass 5: 裸文件名与无歧义的代码标识符
    let tech_from = masker.tokens.len();
    let next = replace_matches(&masked, &TECHNICAL_TOKEN_RE, |m| masker.register(m));
    masked = next;
    // Pass 6: issue / PR 引用
    let next = replace_matches(&masked, &ISSUE_REF_RE, |m| masker.register(m));
    masked = next;

    let technical: HashSet<usize> = masker.tokens[tech_from..]
        .iter()
        .map(|(index, _)| *index)
        .collect();
    (masked, masker.tokens, technical)
}

pub fn mask(text: &str, translate_comments: bool) -> (String, Vec<(usize, String)>) {
    let (masked, tokens, _) = mask_core(text, translate_comments);
    (masked, tokens)
}

fn normalize_fullwidth_digits(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap(),
            _ => c,
        })
        .collect()
}

pub fn unmask(text: &str, tokens: &[(usize, String)]) -> (String, bool) {
    if tokens.is_empty() {
        return (text.to_string(), true);
    }
    let by_index: HashMap<usize, &str> = tokens
        .iter()
        .map(|(index, value)| (*index, value.as_str()))
        .collect();
    let mut restored = String::with_capacity(text.len());
    let mut found: HashSet<usize> = HashSet::new();
    let mut last = 0;
    for caps in PLACEHOLDER_RE.captures_iter(text) {
        let caps = caps.unwrap();
        let full = caps.get(0).unwrap();
        restored.push_str(&text[last..full.start()]);
        let digits = normalize_fullwidth_digits(caps.get(1).unwrap().as_str());
        match digits.parse::<usize>() {
            Ok(index) => {
                found.insert(index);
                match by_index.get(&index) {
                    Some(value) => restored.push_str(value),
                    None => restored.push_str(full.as_str()),
                }
            }
            Err(_) => restored.push_str(full.as_str()),
        }
        last = full.end();
    }
    restored.push_str(&text[last..]);
    let intact = by_index.keys().all(|index| found.contains(index));
    (restored, intact)
}

fn count_matches(re: &Regex, text: &str) -> usize {
    re.find_iter(text).flatten().count()
}

fn is_target_language(unmasked_prose: &str, target: &str) -> bool {
    let prose_owned = NON_LETTER_RE.replace_all(unmasked_prose, " ");
    let prose = prose_owned.trim();
    let han = count_matches(&SCRIPTS[0], prose);
    let kana = count_matches(&SCRIPTS[1], prose);
    let hangul = count_matches(&SCRIPTS[2], prose);
    let cyrillic = count_matches(&SCRIPTS[3], prose);
    let thai = count_matches(&SCRIPTS[4], prose);
    let latin = count_matches(&SCRIPTS[5], prose);
    let total_letters = han + kana + hangul + cyrillic + thai + latin;
    if total_letters == 0 {
        return false;
    }

    let no_acronyms = ACRONYM_RE.replace_all(unmasked_prose, " ");
    let no_acronyms = NON_LETTER_RE.replace_all(&no_acronyms, " ");
    let prose_no_acronyms = no_acronyms.trim();
    let non_acronym_latin = count_matches(&SCRIPTS[5], prose_no_acronyms);
    let effective_total_for_non_latin = han + kana + hangul + cyrillic + thai + non_acronym_latin;

    match target {
        "zh-CN" | "zh-TW" => {
            if kana > 0 && kana as f64 / (han + kana) as f64 >= 0.1 {
                return false;
            }
            if hangul > 0 && hangul as f64 / (han + hangul) as f64 >= 0.1 {
                return false;
            }
            han >= 2
                && effective_total_for_non_latin > 0
                && han as f64 / effective_total_for_non_latin as f64 >= 0.4
        }
        "ja" => {
            kana >= 2
                && effective_total_for_non_latin > 0
                && (kana + han) as f64 / effective_total_for_non_latin as f64 >= 0.5
        }
        "ko" => {
            hangul >= 2
                && effective_total_for_non_latin > 0
                && hangul as f64 / effective_total_for_non_latin as f64 >= 0.45
        }
        "en" => {
            if latin < 4 || latin as f64 / (total_letters as f64) < 0.85 {
                return false;
            }
            if count_matches(&ASCII_LETTER_RE, prose) as f64 / (latin as f64) < 0.97 {
                return false;
            }
            if VIETNAMESE_UNIQUE_RE.is_match(prose).unwrap()
                || TURKISH_UNIQUE_RE.is_match(unmasked_prose).unwrap()
            {
                return false;
            }
            if ENGLISH_HINT_RE.is_match(unmasked_prose).unwrap() {
                return true;
            }
            !(FRENCH_HINT_RE.is_match(unmasked_prose).unwrap()
                || GERMAN_HINT_RE.is_match(unmasked_prose).unwrap()
                || SPANISH_HINT_RE.is_match(unmasked_prose).unwrap()
                || PORTUGUESE_HINT_RE.is_match(unmasked_prose).unwrap()
                || TURKISH_HINT_RE.is_match(unmasked_prose).unwrap())
        }
        _ => false,
    }
}

/// `translate_code` = `display.translate_code`:开了围栏按行遮罩,注释行的字母算「可译文字」——
/// 否则只含注释行的代码块会被当成纯代码直接跳过。
pub fn should_skip(text: &str, target: &str, translate_code: bool) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let (masked, tokens, technical) = mask_core(trimmed, translate_code);
    let unmasked_prose = PLACEHOLDER_PLAIN_RE.replace_all(&masked, " ");
    if !ANY_LETTER_RE.is_match(unmasked_prose.as_ref()).unwrap() {
        return true;
    }
    let key = if SKIP_TARGETS.contains(&target) {
        target
    } else {
        "zh-CN"
    };
    if !is_target_language(&unmasked_prose, key) {
        return false;
    }
    let technical_tokens: Vec<(usize, String)> = tokens
        .iter()
        .filter(|(index, _)| technical.contains(index))
        .cloned()
        .collect();
    if technical_tokens.is_empty() {
        return true;
    }
    let (restored, _) = unmask(&masked, &technical_tokens);
    is_target_language(&restored, key)
}
