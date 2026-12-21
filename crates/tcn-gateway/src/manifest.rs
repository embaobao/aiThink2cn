//! 插件清单:每个插件一份 `tcn-plugin.json5`。
//!
//! 插件在清单里**声明自己要什么**(内核版本范围、协议版本);加载时 [`Manifest::check_against`]
//! 拿网关的实际版本核对 —— 不匹配就拒绝,不猜着跑。`tcn doctor` 用同一张表扫全部插件。
//!
//! ```json5
//! { name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1,
//!   translate: { mode: "stream" } }
//! ```

use std::fmt;

use serde::Deserialize;

use crate::semver::{self, Version, VersionReq};

#[derive(Debug, Clone, PartialEq)]
pub enum ManifestError {
    Syntax { line: usize, message: String },
    Missing(&'static str),
    BadName(String),
    BadVersion(String),
    BadEngineRange(String),
    BadProtocol(String),
    BadTranslateMode(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Syntax { line, message } => {
                write!(f, "syntax error at line {line}: {message}")
            }
            ManifestError::Missing(k) => write!(f, "missing required field `{k}`"),
            ManifestError::BadName(n) => write!(f, "bad name {n:?}: must match [a-z0-9_-]{{1,32}}"),
            ManifestError::BadVersion(v) => {
                write!(f, "bad version {v:?}: expected major.minor.patch")
            }
            ManifestError::BadEngineRange(r) => write!(
                f,
                "bad engine range {r:?}: write e.g. \"^0.2\" or \">=0.2.0 <0.3\""
            ),
            ManifestError::BadProtocol(p) => {
                write!(f, "bad protocol {p:?}: expected a positive integer")
            }
            ManifestError::BadTranslateMode(m) => write!(
                f,
                "bad translate.mode {m:?}: expected batch | stream | scan"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslateMode {
    Batch,
    Stream,
    Scan,
}

impl TranslateMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            TranslateMode::Batch => "batch",
            TranslateMode::Stream => "stream",
            TranslateMode::Scan => "scan",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Translate {
    #[serde(default = "default_mode")]
    pub mode: TranslateMode,
}

fn default_mode() -> TranslateMode {
    TranslateMode::Batch
}

impl Default for Translate {
    fn default() -> Self {
        Self {
            mode: TranslateMode::Batch,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: Version,
    pub host: String,
    pub engine: VersionReq,
    pub protocol: u32,
    pub translate: Translate,
}

/// 小写字母或数字开头,后面可以有小写字母、数字、下划线、连字符;1–32 字符。
/// 首字符不许是 `-` / `_`:名字会进 CLI 参数(`tcn plugin enable <name>`)和 URL 路径,
/// 以 `-` 开头会被当成选项。这也是请求里 `plugin` 字段的规则。
pub fn name_is_valid(n: &str) -> bool {
    let b = n.as_bytes();
    match b.first() {
        Some(f) if f.is_ascii_lowercase() || f.is_ascii_digit() => {}
        _ => return false,
    }
    b.len() <= 32
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}

impl Manifest {
    pub fn parse(src: &str) -> Result<Self, ManifestError> {
        #[derive(Deserialize)]
        struct Raw {
            name: Option<String>,
            version: Option<String>,
            host: Option<String>,
            engine: Option<String>,
            protocol: Option<serde_json::Value>,
            #[serde(default)]
            translate: Option<serde_json::Value>,
        }
        let raw: Raw = json5::from_str(src).map_err(|e| match e {
            json5::Error::Message { msg, location } => ManifestError::Syntax {
                line: location.map(|l| l.line).unwrap_or(0),
                message: msg,
            },
        })?;

        let name = raw.name.ok_or(ManifestError::Missing("name"))?;
        if !name_is_valid(&name) {
            return Err(ManifestError::BadName(name));
        }
        let version = raw.version.ok_or(ManifestError::Missing("version"))?;
        let version = semver::parse(&version).map_err(|_| ManifestError::BadVersion(version))?;
        let host = raw.host.ok_or(ManifestError::Missing("host"))?;
        let engine = raw.engine.ok_or(ManifestError::Missing("engine"))?;
        let engine =
            VersionReq::parse(&engine).map_err(|_| ManifestError::BadEngineRange(engine))?;
        let protocol = raw.protocol.ok_or(ManifestError::Missing("protocol"))?;
        let protocol = protocol
            .as_u64()
            .filter(|p| *p > 0)
            .ok_or_else(|| ManifestError::BadProtocol(protocol.to_string()))?
            as u32;
        let translate = match raw.translate {
            None => Translate::default(),
            Some(v) => {
                // 未知 mode 是错,不是猜 —— 让 serde 报,报出来的就是原值
                serde_json::from_value(v)
                    .map_err(|e| ManifestError::BadTranslateMode(e.to_string()))?
            }
        };
        Ok(Self {
            name,
            version,
            host,
            engine,
            protocol,
            translate,
        })
    }

    /// 和网关核对。不匹配 → `Err(人能读的原因)`。
    pub fn check_against(&self, gateway: &Version, protocol: u32) -> Result<(), String> {
        if self.protocol != protocol {
            let fix = if self.protocol > protocol {
                "upgrade"
            } else {
                "downgrade"
            };
            return Err(format!(
                "plugin \"{}\" speaks protocol {}, this tcn speaks {protocol} — {fix} tcn",
                self.name, self.protocol
            ));
        }
        if !semver::satisfies(gateway, &self.engine) {
            return Err(format!(
                "plugin \"{}\" needs engine {}, this tcn is {gateway} — upgrade tcn",
                self.name, self.engine
            ));
        }
        Ok(())
    }

    pub fn compatible_with(&self, gateway: &Version, protocol: u32) -> bool {
        self.check_against(gateway, protocol).is_ok()
    }
}
