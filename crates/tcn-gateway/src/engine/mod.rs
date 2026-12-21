//! 引擎链:自有模型 → 回退模型 → 免登录。逐档降级,每档的结果都记进 `attempts`。
//!
//! 每档统一走:遮罩 → 请求 → 剥拒答 → 还原 → 守卫。任何一步不过就记下原因换下一档;
//! 全败返回 `zh: None`。缓存与去重由调用方负责,这里只做翻译本身。

use std::time::Instant;

use crate::guard::{guard, strip_refusal};
use crate::mask::{mask, unmask};
use crate::policy::Policy;

pub mod free;
pub mod openai;

use free::{Channel, Free};
use openai::OpenAi;

/// 一档的尝试记录。`engine` 取值 `openai` / `fallback` / `free`;`ms` 是这一档的耗时。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub engine: String,
    pub ms: u64,
    pub result: AttemptResult,
}

/// 一档的结局。超时、传输 / 上游错误、守卫拒绝分开记,排障时一眼看出卡在哪。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptResult {
    Ok,
    Timeout,
    Error(String),
    Rejected(String),
}

/// 一次翻译的结果:译文(全败为 `None`)与每一档的尝试记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub zh: Option<String>,
    pub attempts: Vec<Attempt>,
}

/// 三档引擎。字段为 `None` 或 `base_url` 为空 = 未配置,直接跳过、不记 attempt。
pub struct Engines {
    pub openai: Option<OpenAi>,
    pub fallback: Option<OpenAi>,
    pub free: Option<Free>,
}

enum Backend<'a> {
    OpenAi(&'a OpenAi),
    Free(&'a Free),
}

struct Reply {
    text: String,
    channel: Option<Channel>,
}

impl Backend<'_> {
    async fn request(&self, masked: &str) -> Result<Reply, AttemptResult> {
        match self {
            Backend::OpenAi(engine) => engine
                .complete(masked)
                .await
                .map(|text| Reply { text, channel: None }),
            Backend::Free(free) => free
                .request(masked)
                .await
                .map(|r| Reply { text: r.text, channel: Some(r.channel) }),
        }
    }

    fn note_success(&self, channel: Option<Channel>) {
        if let (Backend::Free(free), Some(channel)) = (self, channel) {
            free.note_success(channel);
        }
    }
}

/// 一档的完整流水线。成功返回还原后的译文;失败返回要记进 `attempts` 的结果。
async fn try_tier(src: &str, backend: &Backend<'_>) -> Result<String, AttemptResult> {
    let (masked, tokens) = mask(src, false);
    let reply = backend.request(&masked).await?;

    let stripped = strip_refusal(&reply.text);
    let (restored, intact) = unmask(&stripped, &tokens);
    if !intact {
        return Err(AttemptResult::Rejected("placeholder_left".to_string()));
    }

    let verdict = guard(src, &restored, &tokens);
    if !verdict.ok {
        return Err(AttemptResult::Rejected(
            verdict.reason.unwrap_or("rejected").to_string(),
        ));
    }

    backend.note_success(reply.channel);
    Ok(restored)
}

impl Engines {
    /// 按 自有模型 → 回退模型 → 免登录 逐档降级。
    ///
    /// `policy` 目前不参与引擎内部判定:策略预筛在路由层,超时由各引擎配置给。
    pub async fn translate(&self, src: &str, _policy: &Policy) -> Outcome {
        let tiers: [(&str, Option<Backend<'_>>); 3] = [
            (
                "openai",
                self.openai
                    .as_ref()
                    .filter(|e| !e.base_url.trim().is_empty())
                    .map(Backend::OpenAi),
            ),
            (
                "fallback",
                self.fallback
                    .as_ref()
                    .filter(|e| !e.base_url.trim().is_empty())
                    .map(Backend::OpenAi),
            ),
            ("free", self.free.as_ref().map(Backend::Free)),
        ];

        let mut attempts = Vec::new();
        for (name, backend) in tiers {
            let Some(backend) = backend else { continue };
            let started = Instant::now();
            let result = try_tier(src, &backend).await;
            let ms = started.elapsed().as_millis() as u64;
            match result {
                Ok(zh) => {
                    attempts.push(Attempt { engine: name.to_string(), ms, result: AttemptResult::Ok });
                    return Outcome { zh: Some(zh), attempts };
                }
                Err(result) => attempts.push(Attempt { engine: name.to_string(), ms, result }),
            }
        }
        Outcome { zh: None, attempts }
    }
}

/// 进程级共享 HTTP 客户端(连接复用)。构建失败极少见,退化为每次新建一个。
pub(crate) fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(reqwest::Client::new);
    &CLIENT
}
