//! 免登录公共翻译:微软 Edge 与 Google GTX 两个通道,上次成功的通道优先。
//!
//! 请求格式逐字段对照 WhiteBr1ck/agy-powertools 上游 `lib/translator.mjs` 的 `_edge` / `_google_gtx`:
//! URL query、headers、body 编码、响应解析与 HTML 实体还原。不调用真实网络由测试的假上游承接。

use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::Value;

use super::http_client;
use crate::engine::AttemptResult;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";
const EDGE_URL: &str = "https://edge.microsoft.com/translate/translatetext";
const GOOGLE_GTX_URL: &str = "https://translate.googleapis.com/translate_a/single";
/// 目标语言固定简体中文(与 mask / guard 一致)。
const EDGE_LANG: &str = "zh-Hans";
const GOOGLE_LANG: &str = "zh-CN";
/// 上次成功的通道粘性 10 分钟。
const STICKY: Duration = Duration::from_secs(10 * 60);
/// 非末位通道的短超时,给下一条通道留时间。
const FALLBACK_TIMEOUT: Duration = Duration::from_millis(4_500);

/// 通道。`as_str` 与记录里的 channel 字段一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    Edge,
    GoogleGtx,
}

/// 免登录档。`timeout` 是这一档的总预算(单通道最多等这么久)。
pub struct Free {
    edge_url: String,
    google_url: String,
    timeout: Duration,
    preferred: Mutex<Option<(Channel, Instant)>>,
}

pub(crate) struct FreeReply {
    pub text: String,
    pub channel: Channel,
}

impl Free {
    /// 使用真实的公开免登录端点建一档。`timeout` 是总超时(对应 `free_timeout_s`)。
    pub fn new(timeout: Duration) -> Self {
        Self {
            edge_url: EDGE_URL.to_string(),
            google_url: GOOGLE_GTX_URL.to_string(),
            timeout,
            preferred: Mutex::new(None),
        }
    }

    /// 覆盖两个端点的地址(测试指向假上游用;生产用 [`Free::new`])。
    pub fn with_endpoints(
        mut self,
        edge_url: impl Into<String>,
        google_url: impl Into<String>,
    ) -> Self {
        self.edge_url = edge_url.into();
        self.google_url = google_url.into();
        self
    }

    fn lock_preferred(&self) -> MutexGuard<'_, Option<(Channel, Instant)>> {
        // 锁里只有一个小 Option;中毒说明别的线程 panic 过,数据仍可用,不崩
        match self.preferred.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn candidates(&self) -> [Channel; 2] {
        let preferred = {
            let guard = self.lock_preferred();
            match *guard {
                Some((channel, until)) if Instant::now() < until => Some(channel),
                _ => None,
            }
        };
        match preferred {
            Some(Channel::GoogleGtx) => [Channel::GoogleGtx, Channel::Edge],
            _ => [Channel::Edge, Channel::GoogleGtx],
        }
    }

    fn clear_if_preferred(&self, channel: Channel) {
        let mut guard = self.lock_preferred();
        if matches!(*guard, Some((c, _)) if c == channel) {
            *guard = None;
        }
    }

    pub(crate) fn note_success(&self, channel: Channel) {
        *self.lock_preferred() = Some((channel, Instant::now() + STICKY));
    }

    /// 依次试两个通道;非末位通道用短超时。返回原始译文(仍带占位符,由引擎还原与守卫)。
    pub(crate) async fn request(&self, masked: &str) -> Result<FreeReply, AttemptResult> {
        let candidates = self.candidates();
        let mut last_failure = None;
        for (i, channel) in candidates.iter().copied().enumerate() {
            let is_last = i + 1 == candidates.len();
            let limit = if is_last {
                self.timeout
            } else {
                self.timeout.min(FALLBACK_TIMEOUT)
            };
            let result = match channel {
                Channel::Edge => self.request_edge(masked, limit).await,
                Channel::GoogleGtx => self.request_google(masked, limit).await,
            };
            match result {
                Ok(text) if !text.trim().is_empty() => return Ok(FreeReply { text, channel }),
                Ok(_) => last_failure = Some(AttemptResult::Rejected("empty".to_string())),
                Err(err) => {
                    self.clear_if_preferred(channel);
                    last_failure = Some(err);
                }
            }
        }
        Err(last_failure.unwrap_or_else(|| AttemptResult::Error("no free channel".to_string())))
    }

    async fn request_edge(&self, text: &str, limit: Duration) -> Result<String, AttemptResult> {
        let normalized = text.replace("\r\n", "\n");
        let body = serde_json::to_string(&[html_escape(&normalized)])
            .map_err(|e| AttemptResult::Error(format!("encode: {e}")))?;
        let fut = async {
            let url = format!(
                "{}?from=&to={EDGE_LANG}&isEnterpriseClient=false",
                self.edge_url
            );
            let resp = http_client()
                .post(&url)
                .header("Content-Type", "application/json")
                .header("User-Agent", UA)
                .body(body)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            if resp.status() != reqwest::StatusCode::OK {
                return Err(AttemptResult::Error(format!(
                    "Microsoft Edge translate failed with HTTP {}",
                    resp.status().as_u16()
                )));
            }
            let data: Value = resp
                .json()
                .await
                .map_err(|e| AttemptResult::Error(format!("bad_response: {e}")))?;
            let raw = parse_edge(&data).ok_or_else(|| {
                AttemptResult::Error(
                    "Microsoft Edge translate returned an unexpected payload".to_string(),
                )
            })?;
            Ok(unescape_html_once(&raw))
        };
        match tokio::time::timeout(limit, fut).await {
            Err(_) => Err(AttemptResult::Timeout),
            Ok(result) => result,
        }
    }

    async fn request_google(&self, text: &str, limit: Duration) -> Result<String, AttemptResult> {
        let normalized = text.replace("\r\n", "\n");
        let body = format!("q={}", quote(&normalized));
        let fut = async {
            let url = format!(
                "{}?client=gtx&sl=auto&tl={GOOGLE_LANG}&dt=t",
                self.google_url
            );
            let resp = http_client()
                .post(&url)
                .header(
                    "Content-Type",
                    "application/x-www-form-urlencoded;charset=UTF-8",
                )
                .header("User-Agent", UA)
                .body(body)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            if resp.status() != reqwest::StatusCode::OK {
                return Err(AttemptResult::Error(format!(
                    "Google GTX translate failed with HTTP {}",
                    resp.status().as_u16()
                )));
            }
            let data: Value = resp
                .json()
                .await
                .map_err(|e| AttemptResult::Error(format!("bad_response: {e}")))?;
            parse_google(&data).ok_or_else(|| {
                AttemptResult::Error(
                    "Google GTX translate returned an unexpected payload".to_string(),
                )
            })
        };
        match tokio::time::timeout(limit, fut).await {
            Err(_) => Err(AttemptResult::Timeout),
            Ok(result) => result,
        }
    }
}

fn map_reqwest_error(e: reqwest::Error) -> AttemptResult {
    if e.is_timeout() {
        AttemptResult::Timeout
    } else {
        AttemptResult::Error(e.to_string())
    }
}

/// 与 Python `html.escape(s, quote=True)` 一致。
fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

/// 与 Python `urllib.parse.quote(s, safe="")` 一致:仅字母数字与 `_.-~` 不编码。
fn quote(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Edge 响应:首元素是字符串,或带 `translations[0].text` 的对象。
fn parse_edge(data: &Value) -> Option<String> {
    let first = data.as_array()?.first()?;
    if let Some(text) = first.as_str() {
        return Some(text.to_string());
    }
    first
        .get("translations")?
        .as_array()?
        .first()?
        .get("text")?
        .as_str()
        .map(str::to_string)
}

/// Google GTX 响应:`[[["译文", ...], ...]]`,拼所有段的首元素。
fn parse_google(data: &Value) -> Option<String> {
    let first = data.as_array()?.first()?.as_array()?;
    let mut out = String::new();
    for segment in first {
        if let Some(pair) = segment.as_array()
            && let Some(piece) = pair.first().and_then(Value::as_str)
        {
            out.push_str(piece);
        }
    }
    Some(out)
}

/// 与 Python `_unescape_html_once` 一致:只认具名实体与数字实体,只还原一次。
static ENTITY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)&(amp|lt|gt|quot|apos|nbsp|#([0-9]+)|#x([0-9a-f]+));").ok());

fn unescape_html_once(text: &str) -> String {
    let Some(re) = ENTITY_RE.as_ref() else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in re.captures_iter(text) {
        let Some(full) = caps.get(0) else { continue };
        out.push_str(&text[last..full.start()]);
        let named = caps.get(1).map(|m| m.as_str()).unwrap_or_default();
        let decoded = if let Some(dec) = caps.get(2) {
            dec.as_str().parse::<u32>().ok().and_then(char::from_u32)
        } else if let Some(hex) = caps.get(3) {
            u32::from_str_radix(hex.as_str(), 16)
                .ok()
                .and_then(char::from_u32)
        } else {
            match named.to_ascii_lowercase().as_str() {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => None,
            }
        };
        match decoded {
            Some(c) => out.push(c),
            None => out.push_str(full.as_str()),
        }
        last = full.end();
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escape_matches_python_quote_true() {
        assert_eq!(
            html_escape("a & <b> \"c\" 'd'"),
            "a &amp; &lt;b&gt; &quot;c&quot; &#x27;d&#x27;"
        );
    }

    #[test]
    fn quote_encodes_like_python_quote_safe_empty() {
        assert_eq!(
            quote("Build {{0}} / 中文!"),
            "Build%20%7B%7B0%7D%7D%20%2F%20%E4%B8%AD%E6%96%87%21"
        );
    }

    #[test]
    fn unescape_html_once_decodes_named_and_numeric_entities_only_once() {
        assert_eq!(
            unescape_html_once("a &amp;lt;b&amp;gt; &#20013; &#x6587; &nbsp; &unknown;"),
            "a &lt;b&gt; 中 文   &unknown;"
        );
    }
}
