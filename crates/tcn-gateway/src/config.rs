//! JSON5 配置:读取、默认值、校验。
//!
//! 配置文件是给用户手改的(`config.json5`),所以宽容些:
//! - 文件不存在 → 全默认(首次启动不该失败);
//! - 缺的键 → 默认值补;多出的键 → 忽略;
//! - 枚举写错 → `load` 退回默认值(服务不能因为一个拼写错误停掉),
//!   但原始解析结果交给 [`validate`] 时能报出问题;
//! - 语法错误 → `Err`,错误信息带行号(用户得知道去哪一行改)。
//! - 负数 / 零 / 超范围 → 不阻止加载,由 [`validate`] 集中报告。
//!
//! 配置只在启动时读取,之后只在管理界面 / `PATCH /config` 改动时重新加载;网关不监听配置文件的变化。

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

use crate::policy::Policy;

/// 读取配置时可能遇到的错误。只有 I/O(非不存在)和解析失败会进这里。
#[derive(Debug)]
pub enum ConfigError {
    /// 读文件失败(文件不存在不算,那里返回全默认)。
    Io(std::io::Error),
    /// 语法 / 结构错误,带一基的行列号。
    Parse {
        line: usize,
        column: usize,
        message: String,
    },
    /// 解析器没给位置的错误(例如类型不匹配)。
    Deserialize(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(e) => write!(f, "config io error: {e}"),
            ConfigError::Parse {
                line,
                column,
                message,
            } => {
                write!(
                    f,
                    "config syntax error at line {line}, column {column}: {message}"
                )
            }
            ConfigError::Deserialize(message) => write!(f, "config error: {message}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<json5::Error> for ConfigError {
    fn from(err: json5::Error) -> Self {
        match err {
            json5::Error::Message { msg, location } => match location {
                Some(loc) => ConfigError::Parse {
                    line: loc.line,
                    column: loc.column,
                    message: msg,
                },
                None => ConfigError::Deserialize(msg),
            },
        }
    }
}

// ===== 配置结构 =====

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Config {
    pub gateway: Gateway,
    pub display: Display,
    pub policy: Policy,
    pub links: Links,
    pub inject: Inject,
    pub scheduler: Scheduler,
    pub translator: Translator,
    pub records: Records,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gateway {
    pub host: String,
    /// 有符号存:负数 / 超范围要能进 `validate` 报出来,而不是解析阶段就炸。
    pub port: i64,
}

/// 显示模式(每个插件按自己能力实现)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Bilingual,
    ZhOnly,
    Off,
    /// 配置文件里写了不认识的值。`load` 会把它退回默认;`validate` 会报错。
    Invalid,
}

impl Mode {
    pub fn parse(s: &str) -> Self {
        match s {
            "bilingual" => Mode::Bilingual,
            "zh_only" => Mode::ZhOnly,
            "off" => Mode::Off,
            _ => Mode::Invalid,
        }
    }
}

/// 显示样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Card,
    Inline,
    Compact,
    /// 配置文件里写了不认识的值。`load` 会把它退回默认;`validate` 会报错。
    Invalid,
}

impl Style {
    pub fn parse(s: &str) -> Self {
        match s {
            "card" => Style::Card,
            "inline" => Style::Inline,
            "compact" => Style::Compact,
            _ => Style::Invalid,
        }
    }
}

/// dsh 插件(DeepSeek Harness)的译文形态。它只能追加、不能内联。只对 dsh 生效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DshForm {
    /// 回合尾部一块译文卡。
    Card,
    /// 每条回复一个「译」按钮。
    Button,
    Both,
    Off,
    /// 配置文件里写了不认识的值。`load` 会把它退回默认;`validate` 会报错。
    Invalid,
}

impl DshForm {
    pub fn parse(s: &str) -> Self {
        match s {
            "card" => DshForm::Card,
            "button" => DshForm::Button,
            "both" => DshForm::Both,
            "off" => DshForm::Off,
            _ => DshForm::Invalid,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Display {
    pub mode: Mode,
    pub style: Style,
    pub translate_code: bool,
    pub translate_thinking: bool,
    pub max_chars: i64,
    pub dsh_form: DshForm,
}

/// 快速跳转:页面注入类插件(Orca / WorkBuddy)在译文卡片上提供哪些跳转。
/// 可插拔清单 —— 新增一种跳转只需在插件里加一项,再在这里列出来。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Links {
    pub enabled: bool,
    pub providers: Vec<String>,
}

/// 页面注入守护进程(orca-injector 的 daemon.js)的配置。
/// daemon 不读配置文件,只向网关要 `/config`,所以它的配置住在网关这里。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Inject {
    /// 要注入的宿主清单。每个宿主一个 CDP 端点。
    pub hosts: Vec<Host>,
    /// 轮询宿主的间隔(秒)。
    pub poll_interval_s: f64,
    /// daemon 自己的日志设置。
    pub log: DaemonLog,
}

/// 一个要注入的宿主。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Host {
    /// 短名,也是日志里的 `host=`:`orca`、`workbuddy`。
    pub name: String,
    /// 该宿主的 Chrome DevTools 端点。
    pub cdp_url: String,
    /// 认领页面的正则:页面的 URL 匹配它才注入。`.` = 任何页面。
    pub url_match: String,
}

/// daemon 的日志:JSON 行,按大小轮转。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DaemonLog {
    /// 日志目录(相对路径相对配置文件所在目录;经 `/config` 下发时已解析成绝对路径)。
    pub dir: String,
    /// `debug` / `info` / `warning` / `error`。
    pub level: String,
    /// 单文件轮转阈值(字节)。
    pub max_bytes: i64,
    /// 保留几份轮转文件。
    pub backup_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Scheduler {
    pub max_concurrency: i64,
    pub max_inflight_per_plugin: i64,
    pub queue_max: i64,
    pub debounce_ms: i64,
    pub single_flight: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Translator {
    pub base_url: String,
    pub model: String,
    /// 自有模型密钥(只存本机;界面 / 下发打码)。
    pub api_key: String,
    pub timeout_s: f64,
    /// 是否启用最后一档免登录通道(Edge / Google)。
    pub free: bool,
    pub free_timeout_s: f64,
    /// 译文缓存保留天数。
    pub cache_ttl_days: f64,
    /// SQLite 缓存库路径(相对路径相对配置文件所在目录)。
    pub cache_path: String,
    pub fallback: Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fallback {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Records {
    /// JSONL 记录与日志目录。
    pub dir: String,
    /// 记录级别:debug | info | warning | error。
    pub level: String,
    /// 单文件轮转阈值(字节)。
    pub max_bytes: i64,
    /// 保留几份轮转文件。
    pub backup_count: i64,
}

// ===== 默认值 =====

pub fn defaults() -> Config {
    Config {
        gateway: Gateway {
            host: "127.0.0.1".to_string(),
            port: 18080,
        },
        display: Display {
            mode: Mode::Bilingual,
            style: Style::Card,
            translate_code: false,
            translate_thinking: true,
            max_chars: 2000,
            dsh_form: DshForm::Card,
        },
        policy: Policy::default(),
        links: Links {
            enabled: true,
            providers: vec!["jump".to_string()],
        },
        inject: Inject {
            hosts: vec![
                Host {
                    name: "orca".to_string(),
                    cdp_url: "http://127.0.0.1:9222".to_string(),
                    url_match: ".".to_string(),
                },
                Host {
                    name: "workbuddy".to_string(),
                    cdp_url: "http://127.0.0.1:9333".to_string(),
                    url_match: ".".to_string(),
                },
            ],
            poll_interval_s: 2.0,
            log: DaemonLog {
                dir: "logs".to_string(),
                level: "info".to_string(),
                max_bytes: 2_000_000,
                backup_count: 5,
            },
        },
        scheduler: Scheduler {
            max_concurrency: 8,
            max_inflight_per_plugin: 4,
            queue_max: 256,
            debounce_ms: 400,
            single_flight: true,
        },
        translator: Translator {
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            timeout_s: 8.0,
            free: true,
            free_timeout_s: 8.0,
            cache_ttl_days: 30.0,
            cache_path: "data/translate-cache.db".to_string(),
            fallback: Fallback {
                base_url: String::new(),
                model: String::new(),
                api_key: String::new(),
            },
        },
        records: Records {
            dir: "records".to_string(),
            level: "info".to_string(),
            max_bytes: 10 * 1024 * 1024,
            backup_count: 3,
        },
    }
}

impl Default for Config {
    fn default() -> Self {
        defaults()
    }
}

// ===== 解析:Raw 层负责「缺的键补默认、枚举宽容」 =====

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    gateway: RawGateway,
    display: RawDisplay,
    policy: RawPolicy,
    links: RawLinks,
    inject: RawInject,
    scheduler: RawScheduler,
    translator: RawTranslator,
    records: RawRecords,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawInject {
    hosts: Option<Vec<RawHost>>,
    poll_interval_s: Option<f64>,
    log: RawDaemonLog,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawHost {
    name: Option<String>,
    cdp_url: Option<String>,
    url_match: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawDaemonLog {
    dir: Option<String>,
    level: Option<String>,
    max_bytes: Option<i64>,
    backup_count: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawLinks {
    enabled: Option<bool>,
    providers: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawGateway {
    host: Option<String>,
    port: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawDisplay {
    mode: Option<String>,
    style: Option<String>,
    translate_code: Option<bool>,
    translate_thinking: Option<bool>,
    max_chars: Option<i64>,
    dsh_form: Option<String>,
}

/// Policy 在 policy.rs 里字段没有全量 `serde(default)`,这里用 Option 补全。
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawPolicy {
    min_chars: Option<usize>,
    min_words: Option<usize>,
    han_run: Option<usize>,
    word_run: Option<usize>,
    request_timeout_s: Option<f64>,
    element_min_chars: Option<usize>,
    max_chars: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawScheduler {
    max_concurrency: Option<i64>,
    max_inflight_per_plugin: Option<i64>,
    queue_max: Option<i64>,
    debounce_ms: Option<i64>,
    single_flight: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawTranslator {
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    timeout_s: Option<f64>,
    free: Option<bool>,
    free_timeout_s: Option<f64>,
    cache_ttl_days: Option<f64>,
    cache_path: Option<String>,
    fallback: RawFallback,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawFallback {
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawRecords {
    dir: Option<String>,
    level: Option<String>,
    max_bytes: Option<i64>,
    backup_count: Option<i64>,
}

impl RawConfig {
    fn into_config(self) -> Config {
        let d = defaults();
        Config {
            gateway: Gateway {
                host: self.gateway.host.unwrap_or(d.gateway.host),
                port: self.gateway.port.unwrap_or(d.gateway.port),
            },
            display: Display {
                mode: self
                    .display
                    .mode
                    .as_deref()
                    .map(Mode::parse)
                    .unwrap_or(d.display.mode),
                style: self
                    .display
                    .style
                    .as_deref()
                    .map(Style::parse)
                    .unwrap_or(d.display.style),
                translate_code: self
                    .display
                    .translate_code
                    .unwrap_or(d.display.translate_code),
                translate_thinking: self
                    .display
                    .translate_thinking
                    .unwrap_or(d.display.translate_thinking),
                max_chars: self.display.max_chars.unwrap_or(d.display.max_chars),
                dsh_form: self
                    .display
                    .dsh_form
                    .as_deref()
                    .map(DshForm::parse)
                    .unwrap_or(d.display.dsh_form),
            },
            policy: Policy {
                min_chars: self.policy.min_chars.unwrap_or(d.policy.min_chars),
                min_words: self.policy.min_words.unwrap_or(d.policy.min_words),
                han_run: self.policy.han_run.unwrap_or(d.policy.han_run),
                word_run: self.policy.word_run.unwrap_or(d.policy.word_run),
                request_timeout_s: self
                    .policy
                    .request_timeout_s
                    .unwrap_or(d.policy.request_timeout_s),
                element_min_chars: self
                    .policy
                    .element_min_chars
                    .unwrap_or(d.policy.element_min_chars),
                max_chars: self.policy.max_chars.unwrap_or(d.policy.max_chars),
            },
            links: Links {
                enabled: self.links.enabled.unwrap_or(d.links.enabled),
                providers: self.links.providers.unwrap_or(d.links.providers),
            },
            inject: Inject {
                hosts: match self.inject.hosts {
                    Some(hs) if !hs.is_empty() => hs
                        .into_iter()
                        .filter_map(|h| {
                            Some(Host {
                                name: h.name?,
                                cdp_url: h.cdp_url?,
                                url_match: h.url_match.unwrap_or_else(|| ".".to_string()),
                            })
                        })
                        .collect(),
                    _ => d.inject.hosts,
                },
                poll_interval_s: self
                    .inject
                    .poll_interval_s
                    .unwrap_or(d.inject.poll_interval_s),
                log: DaemonLog {
                    dir: self.inject.log.dir.unwrap_or(d.inject.log.dir),
                    level: self.inject.log.level.unwrap_or(d.inject.log.level),
                    max_bytes: self.inject.log.max_bytes.unwrap_or(d.inject.log.max_bytes),
                    backup_count: self
                        .inject
                        .log
                        .backup_count
                        .unwrap_or(d.inject.log.backup_count),
                },
            },
            scheduler: Scheduler {
                max_concurrency: self
                    .scheduler
                    .max_concurrency
                    .unwrap_or(d.scheduler.max_concurrency),
                max_inflight_per_plugin: self
                    .scheduler
                    .max_inflight_per_plugin
                    .unwrap_or(d.scheduler.max_inflight_per_plugin),
                queue_max: self.scheduler.queue_max.unwrap_or(d.scheduler.queue_max),
                debounce_ms: self
                    .scheduler
                    .debounce_ms
                    .unwrap_or(d.scheduler.debounce_ms),
                single_flight: self
                    .scheduler
                    .single_flight
                    .unwrap_or(d.scheduler.single_flight),
            },
            translator: Translator {
                base_url: self.translator.base_url.unwrap_or(d.translator.base_url),
                model: self.translator.model.unwrap_or(d.translator.model),
                api_key: self.translator.api_key.unwrap_or(d.translator.api_key),
                timeout_s: self.translator.timeout_s.unwrap_or(d.translator.timeout_s),
                free: self.translator.free.unwrap_or(d.translator.free),
                free_timeout_s: self
                    .translator
                    .free_timeout_s
                    .unwrap_or(d.translator.free_timeout_s),
                cache_ttl_days: self
                    .translator
                    .cache_ttl_days
                    .unwrap_or(d.translator.cache_ttl_days),
                cache_path: self
                    .translator
                    .cache_path
                    .unwrap_or(d.translator.cache_path),
                fallback: Fallback {
                    base_url: self
                        .translator
                        .fallback
                        .base_url
                        .unwrap_or(d.translator.fallback.base_url),
                    model: self
                        .translator
                        .fallback
                        .model
                        .unwrap_or(d.translator.fallback.model),
                    api_key: self
                        .translator
                        .fallback
                        .api_key
                        .unwrap_or(d.translator.fallback.api_key),
                },
            },
            records: Records {
                dir: self.records.dir.unwrap_or(d.records.dir),
                level: self.records.level.unwrap_or(d.records.level),
                max_bytes: self.records.max_bytes.unwrap_or(d.records.max_bytes),
                backup_count: self.records.backup_count.unwrap_or(d.records.backup_count),
            },
        }
    }
}

/// 与 `Serialize` 对称:作为 JSON5 读回时,缺键补默认、未知枚举保留为 `Invalid`(由 `load` 归一)。
impl<'de> Deserialize<'de> for Config {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        RawConfig::deserialize(deserializer).map(RawConfig::into_config)
    }
}

// ===== 加载与校验 =====

/// 读取 `config.json5`。
///
/// - 文件不存在 → 全默认,`Ok`;
/// - 语法 / 类型错误 → `Err`;
/// - 枚举值非法 → 该字段退回默认值,`Ok`(配合 [`validate`] 可单独发现原始问题)。
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(defaults()),
        Err(e) => return Err(ConfigError::Io(e)),
    };
    let mut cfg: Config = json5::from_str(&text)?;
    sanitize(&mut cfg);
    Ok(cfg)
}

/// 把非法枚举退回默认值。数值不在这里修:越界值要留给 `validate` 报告。
fn sanitize(cfg: &mut Config) {
    let d = defaults();
    if cfg.display.mode == Mode::Invalid {
        cfg.display.mode = d.display.mode;
    }
    if cfg.display.style == Style::Invalid {
        cfg.display.style = d.display.style;
    }
    if cfg.display.dsh_form == DshForm::Invalid {
        cfg.display.dsh_form = d.display.dsh_form;
    }
}

/// 校验所有字段,返回全部问题(不短路)。空 Vec = 合法。
pub fn validate(cfg: &Config) -> Vec<String> {
    let mut errs = Vec::new();

    if cfg.gateway.host.trim().is_empty() {
        errs.push("gateway.host: must not be empty".to_string());
    }
    if !(1..=65535).contains(&cfg.gateway.port) {
        errs.push(format!(
            "gateway.port: must be in 1..=65535, got {}",
            cfg.gateway.port
        ));
    }

    if cfg.display.mode == Mode::Invalid {
        errs.push("display.mode: invalid value (expected bilingual | zh_only | off)".to_string());
    }
    if cfg.display.style == Style::Invalid {
        errs.push("display.style: invalid value (expected card | inline | compact)".to_string());
    }
    if cfg.display.dsh_form == DshForm::Invalid {
        errs.push(
            "display.dsh_form: invalid value (expected card | button | both | off)".to_string(),
        );
    }
    if !(1..=100_000).contains(&cfg.display.max_chars) {
        errs.push(format!(
            "display.max_chars: must be in 1..=100000, got {}",
            cfg.display.max_chars
        ));
    }

    if cfg.policy.min_chars == 0 {
        errs.push("policy.min_chars: must be >= 1".to_string());
    }
    if cfg.policy.min_words == 0 {
        errs.push("policy.min_words: must be >= 1".to_string());
    }
    if cfg.policy.han_run == 0 {
        errs.push("policy.han_run: must be >= 1".to_string());
    }
    if cfg.policy.word_run == 0 {
        errs.push("policy.word_run: must be >= 1".to_string());
    }
    if !cfg.policy.request_timeout_s.is_finite() || cfg.policy.request_timeout_s <= 0.0 {
        errs.push(format!(
            "policy.request_timeout_s: must be > 0, got {}",
            cfg.policy.request_timeout_s
        ));
    }
    if cfg.policy.element_min_chars == 0 {
        errs.push("policy.element_min_chars: must be >= 1".to_string());
    }
    if !(1..=100_000).contains(&cfg.policy.max_chars) {
        errs.push(format!(
            "policy.max_chars: must be in 1..=100000, got {}",
            cfg.policy.max_chars
        ));
    }

    if !(1..=1024).contains(&cfg.scheduler.max_concurrency) {
        errs.push(format!(
            "scheduler.max_concurrency: must be in 1..=1024, got {}",
            cfg.scheduler.max_concurrency
        ));
    }
    if !(1..=1024).contains(&cfg.scheduler.max_inflight_per_plugin) {
        errs.push(format!(
            "scheduler.max_inflight_per_plugin: must be in 1..=1024, got {}",
            cfg.scheduler.max_inflight_per_plugin
        ));
    }
    if !(1..=65_536).contains(&cfg.scheduler.queue_max) {
        errs.push(format!(
            "scheduler.queue_max: must be in 1..=65536, got {}",
            cfg.scheduler.queue_max
        ));
    }
    if !(0..=60_000).contains(&cfg.scheduler.debounce_ms) {
        errs.push(format!(
            "scheduler.debounce_ms: must be in 0..=60000, got {}",
            cfg.scheduler.debounce_ms
        ));
    }

    if !cfg.translator.timeout_s.is_finite()
        || cfg.translator.timeout_s <= 0.0
        || cfg.translator.timeout_s > 300.0
    {
        errs.push(format!(
            "translator.timeout_s: must be in (0, 300], got {}",
            cfg.translator.timeout_s
        ));
    }
    if !cfg.translator.free_timeout_s.is_finite()
        || cfg.translator.free_timeout_s <= 0.0
        || cfg.translator.free_timeout_s > 300.0
    {
        errs.push(format!(
            "translator.free_timeout_s: must be in (0, 300], got {}",
            cfg.translator.free_timeout_s
        ));
    }
    if !cfg.translator.cache_ttl_days.is_finite()
        || cfg.translator.cache_ttl_days <= 0.0
        || cfg.translator.cache_ttl_days > 3650.0
    {
        errs.push(format!(
            "translator.cache_ttl_days: must be in (0, 3650], got {}",
            cfg.translator.cache_ttl_days
        ));
    }
    if cfg.translator.cache_path.trim().is_empty() {
        errs.push("translator.cache_path: must not be empty".to_string());
    }

    if cfg.records.dir.trim().is_empty() {
        errs.push("records.dir: must not be empty".to_string());
    }
    if !matches!(
        cfg.records.level.as_str(),
        "debug" | "info" | "warning" | "error"
    ) {
        errs.push(format!(
            "records.level: invalid value {:?} (expected debug | info | warning | error)",
            cfg.records.level
        ));
    }
    if !(1..=(1 << 30)).contains(&cfg.records.max_bytes) {
        errs.push(format!(
            "records.max_bytes: must be in 1..=1073741824, got {}",
            cfg.records.max_bytes
        ));
    }
    if !(0..=100).contains(&cfg.records.backup_count) {
        errs.push(format!(
            "records.backup_count: must be in 0..=100, got {}",
            cfg.records.backup_count
        ));
    }

    if !(0.1..=60.0).contains(&cfg.inject.poll_interval_s) {
        errs.push(format!(
            "inject.poll_interval_s: must be in 0.1..=60, got {}",
            cfg.inject.poll_interval_s
        ));
    }
    if cfg.inject.hosts.is_empty() {
        errs.push("inject.hosts: must list at least one host".to_string());
    }
    for (i, h) in cfg.inject.hosts.iter().enumerate() {
        let at = format!("inject.hosts[{i}]");
        if h.name.trim().is_empty() {
            errs.push(format!("{at}: name must not be empty"));
        }
        if h.cdp_url.trim().is_empty() {
            errs.push(format!("{at}: cdp_url must not be empty ({})", h.name));
        }
        // url_match 是正则:坏正则到 daemon 那边才会跳过这个宿主,不如在这里就报出来
        if regex::Regex::new(&h.url_match).is_err() {
            errs.push(format!(
                "{at}: url_match is not a valid regex: {:?} ({})",
                h.url_match, h.name
            ));
        }
    }
    if !matches!(
        cfg.inject.log.level.as_str(),
        "debug" | "info" | "warning" | "error"
    ) {
        errs.push(format!(
            "inject.log.level: expected debug | info | warning | error, got {}",
            cfg.inject.log.level
        ));
    }
    if !(1..=(1 << 30)).contains(&cfg.inject.log.max_bytes) {
        errs.push(format!(
            "inject.log.max_bytes: must be in 1..=1073741824, got {}",
            cfg.inject.log.max_bytes
        ));
    }
    if !(0..=100).contains(&cfg.inject.log.backup_count) {
        errs.push(format!(
            "inject.log.backup_count: must be in 0..=100, got {}",
            cfg.inject.log.backup_count
        ));
    }

    errs
}
