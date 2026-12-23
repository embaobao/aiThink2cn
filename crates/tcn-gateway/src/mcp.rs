//! MCP 服务器,让 agent 直接管理网关。两种传输,同一套工具:
//! - **Streamable HTTP**:`POST /mcp`(网关自己挂着)。客户端只要一个地址,和装在哪无关 ——
//!   `pi mcp add tcn --url http://127.0.0.1:18080/mcp`。
//! - **stdio**:`tcn-gateway mcp` 子命令,给只会起子进程的客户端;stdout 是协议通道,日志只能去 stderr。
//!
//! 只是管理 API 的薄封装:每个工具对应一个 HTTP 端点,管理逻辑都在端点里,这里不加。
//!
//! 零污染:这些工具管的是配置 / 插件 / 脚本 / 记录,`tcn_translate` 是试译,结果只回给调用方,
//! 不进任何对话历史(走的是 `/translate`,与适配器同一条路)。

use std::sync::Arc;

use rmcp::{
    Json, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::registry::{self, Entry, Kind};

/// 默认网关地址,与页面注入 daemon 同一约定(`TCN_GATEWAY_URL` 优先)。
pub fn gateway_url() -> String {
    std::env::var("TCN_GATEWAY_URL")
        .or_else(|_| std::env::var("BSC_GATEWAY_URL"))
        .unwrap_or_else(|_| "http://127.0.0.1:18080".to_owned())
}

/// 跑 MCP 服务器直到 stdin 关闭。返回 Err 只在协议层出错时。
pub async fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = Tcn::new(gateway_url());
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await.map(|_| ()).map_err(Into::into)
}

/// 网关进程里挂的 HTTP 传输(`http.rs` 把它接在 `/mcp`)。工具经回环打自己的管理端点。
pub(crate) type HttpMcp = Arc<StreamableHttpService<Tcn, LocalSessionManager>>;

/// 挂在网关上的 MCP 服务。`self_url` 是网关自己的地址(工具经它调管理端点)。
///
/// 和 stdio 形态不同,这个端口任何浏览器页面都够得着,所以按 MCP 规范做两道校验(rmcp 自带):
/// `Host` 只认回环(防 DNS 重绑定);带 `Origin` 的请求只认本机源 —— MCP 客户端(pi、Claude Code、
/// omp、桌面应用)不发 `Origin`,浏览器才发。
pub(crate) fn http_service(self_url: String) -> HttpMcp {
    let base = self_url.clone();
    // json_response:简单的「一问一答」工具调用直接回 JSON,不起 SSE 流(少一轮往返、少一个长连接)
    let config = StreamableHttpServerConfig::default()
        .with_allowed_origins(["http://localhost:*", "http://127.0.0.1:*", "http://[::1]:*"])
        .with_json_response(true);
    Arc::new(StreamableHttpService::new(
        move || Ok(Tcn::new(base.clone())),
        Arc::new(LocalSessionManager::default()),
        config,
    ))
}

/// 工具数(`/status` 给设置页显示「MCP:9 个工具」)。
pub fn tool_count() -> usize {
    Tcn::tool_router().list_all().len()
}

// ── 参数 ─────────────────────────────────────────────

#[derive(Deserialize, JsonSchema)]
pub struct ConfigGet {
    /// 只看这一个键(如 `translator.model`);不给就给整份配置 + 全部键的说明。
    #[serde(default)]
    pub key: Option<String>,
    /// 只看一个分组(如 `policy`、`display`、`translator`):每个键的说明和当前值,比整份配置短得多。
    /// 和 `key` 同时给时以 `key` 为准。
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ConfigSet {
    /// 改一个键:配置键,必须在注册表里,如 `translator.model`、`policy.min_words`。
    #[serde(default)]
    pub key: Option<String>,
    /// 改一个键:新值。类型要和键匹配(布尔 / 数字 / 字符串 / 选项 / 列表);`translator.api_key` 这类密钥可以写,读回来是打码的。
    #[serde(default)]
    pub value: Option<Value>,
    /// 一次改多个键:`{ "policy.min_words": 3, "policy.min_chars": 8 }`。要么全部生效,要么一个都不改。
    /// 和 `key` / `value` 可以同时给,合在一起。
    #[serde(default)]
    pub set: Option<Map<String, Value>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PluginToggle {
    /// 插件名 = `tcn-plugin.json5` 的 name = 适配器请求的 rid 前缀,如 `omp`、`codex`。
    pub name: String,
    pub enabled: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct ScriptSet {
    /// 脚本名 = 文件名去掉 `.middleware.js`。
    pub name: String,
    /// 启用 / 停用;不给就不动。
    #[serde(default)]
    pub enabled: Option<bool>,
    /// 脚本参数,一个 JSON 对象,脚本里从 `ctx.options` 读;不给就不动。
    #[serde(default)]
    pub options: Option<Map<String, Value>>,
    /// 立刻重读脚本文件(文件改动本来 1 秒内自动生效);不给 = 不重读。
    #[serde(default)]
    #[schemars(default)]
    pub reload: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct RecordsSearch {
    /// 检索词:匹配原文、译文、rid、插件名、引擎名,不分大小写。
    pub q: String,
    /// 最多几条,默认 20,上限 200。
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct Translate {
    /// 要试译的英文原文。
    pub text: String,
}

// ── 服务器 ─────────────────────────────────────────────

/// 打网关用的客户端,整个进程共用一个:连接池和 TLS 配置只建一次,回环连接 keep-alive 复用。
/// 无会话模式下每个请求都会新建一个工具实例,客户端绝不能跟着建。回环不走代理(shell 里的 http_proxy 会把本机地址也接管)。
static HTTP: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
    reqwest::Client::builder()
        .no_proxy()
        .pool_idle_timeout(std::time::Duration::from_secs(120))
        .tcp_nodelay(true)
        .build()
        .expect("reqwest client")
});

#[derive(Debug, Clone)]
pub(crate) struct Tcn {
    gw: String,
    http: reqwest::Client,
    // #[tool_handler] 生成的 list_tools / call_tool 读它;宏展开的读取 dead_code 分析看不见,SDK 自带例子同样加 allow
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

/// 网关不在 / 端点报错。`Err(String)` → MCP 工具结果 `is_error: true`,agent 能读到原因。
type R = Result<Json<Value>, String>;

impl Tcn {
    fn new(gw: String) -> Self {
        Self {
            gw,
            http: HTTP.clone(),
            tool_router: Self::tool_router(),
        }
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> R {
        let url = format!("{}{path}", self.gw);
        let mut req = self.http.request(method, &url).header("user-agent", CLIENT);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.map_err(|e| offline(&url, &e))?;
        let status = res.status();
        let text = res
            .text()
            .await
            .map_err(|e| format!("读不到网关应答: {e}"))?;
        let value = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
        // 端点自己给的错误原样给 agent(400 的 `error` 字段写得很具体),带上状态码
        if !status.is_success() {
            return Err(format!(
                "HTTP {status}: {}",
                value["error"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string())
            ));
        }
        Ok(Json(value))
    }
}

/// `User-Agent`,让 MCP 的试译在记录里和 curl 分开计。
const CLIENT: &str = "tcn-mcp";

fn offline(url: &str, e: &reqwest::Error) -> String {
    if e.is_connect() {
        format!(
            "网关不在 {url}:先起网关(`./start.sh` 或打开 tcn.app),或者用 TCN_GATEWAY_URL 指对地址"
        )
    } else {
        format!("连不上网关 {url}: {e}")
    }
}

#[tool_router]
impl Tcn {
    #[tool(
        description = "网关现状:版本、运行时长、插件计数、引擎链(每档配了什么模型、最近 100 条的 ok / 失败 / 中位耗时)、脚本计数、记录数、最近一条译文"
    )]
    async fn tcn_status(&self) -> R {
        self.call(reqwest::Method::GET, "/status", None).await
    }

    #[tool(
        description = "读配置(密钥打码)。key = 只看一个键;group = 只看一个分组里的每个键(说明、取值范围、当前值),比整份短得多,例如 group \"policy\" 就是翻译策略;都不给 = 整份配置 + 全部键的说明"
    )]
    async fn tcn_config_get(&self, Parameters(p): Parameters<ConfigGet>) -> R {
        let all = self.call(reqwest::Method::GET, "/config", None).await?;
        let reg = registry::registry();
        if let Some(key) = p.key {
            let Some(e) = reg.entries.iter().map(|v| &v.entry).find(|e| e.key == key) else {
                return Err(unknown_key(&key, &registry::entries()));
            };
            return Ok(Json(entry_view(e, &all.0["config"])));
        }
        if let Some(g) = p.group {
            let Some((_, label)) = reg.groups.iter().find(|(id, _)| *id == g) else {
                let known: Vec<&str> = reg.groups.iter().map(|(id, _)| *id).collect();
                return Err(format!("没有分组 {g:?}。可用的分组:{}", known.join(", ")));
            };
            return Ok(Json(json!({ "group": g, "label": label,
                "entries": reg.entries.iter().map(|v| &v.entry).filter(|e| e.group == g)
                    .map(|e| entry_view(e, &all.0["config"])).collect::<Vec<_>>() })));
        }
        Ok(all)
    }

    #[tool(
        description = "改配置,立即生效并写回 config.json5。一个键:key + value;多个键一次改:set { \"policy.min_words\": 3, \"policy.min_chars\": 8 }(要么全生效,要么一个都不改)。键必须在注册表里(先用 tcn_config_get 看);类型不对会被拒并说清要什么。改了 translator.* 网关会重建引擎"
    )]
    async fn tcn_config_set(&self, Parameters(p): Parameters<ConfigSet>) -> R {
        let mut changes = p.set.unwrap_or_default();
        match (p.key, p.value) {
            (Some(k), Some(v)) => {
                changes.insert(k, v);
            }
            (None, None) => {}
            _ => return Err("key 和 value 要一起给(或者用 set 一次给多个)".into()),
        }
        if changes.is_empty() {
            return Err("没给要改什么:key + value,或者 set,至少一个".into());
        }
        // 先按注册表逐个校验:key 不在表里、类型对不上,就不打网关。
        // 注册表编在二进制里,MCP 和网关同一个文件,不用拉。按键名排序,报错信息才稳定。
        let entries = registry::entries();
        let mut keys: Vec<&String> = changes.keys().collect();
        keys.sort();
        for k in keys {
            let Some(e) = entries.iter().find(|e| e.key == *k) else {
                return Err(unknown_key(k, &entries));
            };
            check_value(e, &changes[k])?;
        }
        let r = self
            .call(
                reqwest::Method::PATCH,
                "/config",
                Some(json!({ "set": changes })),
            )
            .await?;
        // 回显网关保存后的值(数字可能被规范化);密钥回显打码
        let mut applied = Map::new();
        for k in changes.keys() {
            let e = entries
                .iter()
                .find(|e| e.key == *k)
                .expect("validated above");
            let saved =
                r.0.pointer("/config")
                    .and_then(|c| c.pointer(&e.pointer))
                    .cloned();
            applied.insert(
                k.clone(),
                if e.secret {
                    json!("***")
                } else {
                    saved.unwrap_or(Value::Null)
                },
            );
        }
        Ok(Json(
            json!({ "applied": applied, "engine_rebuilt": changes.keys().any(|k| k.starts_with("translator.")) }),
        ))
    }

    #[tool(
        description = "列出插件(适配器线路):每条的名字、宿主、版本、状态(ready / incompatible / invalid / disabled)、是否启用"
    )]
    async fn tcn_plugins(&self) -> R {
        self.call(reqwest::Method::GET, "/plugins", None).await
    }

    #[tool(description = "启用或停用一个插件。停掉后它的 /translate 一律 403,直到再启用")]
    async fn tcn_plugin_toggle(&self, Parameters(p): Parameters<PluginToggle>) -> R {
        let path = format!("/plugins/{}", urlencode(&p.name));
        self.call(
            reqwest::Method::PATCH,
            &path,
            Some(json!({ "enabled": p.enabled })),
        )
        .await
    }

    #[tool(
        description = "列出网关脚本(middleware/*.middleware.js):每个的钩子、是否启用、参数、最近一次错误;以及脚本目录和限额"
    )]
    async fn tcn_scripts(&self) -> R {
        self.call(reqwest::Method::GET, "/scripts", None).await
    }

    #[tool(
        description = "改一个网关脚本:启用 / 停用、改参数(JSON 对象,脚本里 ctx.options 读)、或立刻重读文件。至少给一项"
    )]
    async fn tcn_script_set(&self, Parameters(p): Parameters<ScriptSet>) -> R {
        if p.enabled.is_none() && p.options.is_none() && !p.reload {
            return Err("没给要改什么:enabled / options / reload 至少一个".into());
        }
        let path = format!("/scripts/{}", urlencode(&p.name));
        if p.enabled.is_some() || p.options.is_some() {
            let mut body = Map::new();
            if let Some(b) = p.enabled {
                body.insert("enabled".into(), json!(b));
            }
            if let Some(o) = p.options.clone() {
                body.insert("options".into(), Value::Object(o));
            }
            self.call(reqwest::Method::PATCH, &path, Some(Value::Object(body)))
                .await?;
        }
        if p.reload {
            return self
                .call(reqwest::Method::POST, &format!("{path}/reload"), None)
                .await;
        }
        self.call(reqwest::Method::GET, "/scripts", None).await
    }

    #[tool(
        description = "在译过的原文 / 译文里检索记录(按 rid、插件、引擎也能搜),返回命中的条目:原文、译文、谁译的、耗时、经过的脚本"
    )]
    async fn tcn_records_search(&self, Parameters(p): Parameters<RecordsSearch>) -> R {
        let limit = p.limit.unwrap_or(20).min(200);
        let path = format!("/records/search?q={}&limit={limit}", urlencode(&p.q));
        self.call(reqwest::Method::GET, &path, None).await
    }

    #[tool(
        description = "试译一段英文,看网关现在怎么译:返回译文、哪一档引擎译的、耗时、是否命中缓存、每一档的尝试结果。用来验证改过的配置 / 脚本真的生效了"
    )]
    async fn tcn_translate(&self, Parameters(p): Parameters<Translate>) -> R {
        // 不带 plugin:没归到任何适配器的请求按 User-Agent 归类,记录里 client 是 tcn-mcp、和 curl 分开计。
        // 带了 plugin(哪怕是不认识的名字)网关就不再按客户端库归类。
        self.call(
            reqwest::Method::POST,
            "/translate",
            Some(json!({ "text": p.text })),
        )
        .await
    }
}

#[tool_handler]
impl ServerHandler for Tcn {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "tcn 翻译网关的管理接口。常用顺序:tcn_status 看现状 → tcn_config_get 看键和说明 → tcn_config_set 改 → tcn_translate 试译验证。\
             快速配翻译策略:tcn_config_get {group: \"policy\"} 只回该改的几个键(段长 / 词数 / 汉字门 / 超时)和当前值;想好了用 tcn_config_set {set: {键: 值, …}} 一次改完,再用 tcn_translate 验证。\
             换翻译模型:tcn_config_get {group: \"translator\"} → tcn_config_set {set: {translator.base_url, translator.model, translator.api_key}}(密钥可写不可读)。\
             插件和脚本的启停同理。配置改了立即生效并写回文件,不用重启。",
        )
    }
}

/// 一个键给 agent 看的样子:说明、类型 / 取值范围、当前值。密钥永远是 `***`(网关下发的本来就打码,这里再挡一次)。
fn entry_view(e: &Entry, config: &Value) -> Value {
    let cur = config.pointer(&e.pointer).cloned().unwrap_or(Value::Null);
    json!({ "key": e.key, "label": e.label, "help": e.help, "kind": e.kind, "group": e.group,
        "value": if e.secret { json!("***") } else { cur }, "secret": e.secret })
}

fn unknown_key(key: &str, entries: &[Entry]) -> String {
    let mut known: Vec<&str> = entries.iter().map(|e| e.key.as_str()).collect();
    known.sort_unstable();
    format!("没有配置键 {key:?}。可用的键:{}", known.join(", "))
}

/// 注册表侧的类型校验(和 `PATCH /config` 同一规则,提前在这里拒掉,错误更直接)。
fn check_value(e: &Entry, v: &Value) -> Result<(), String> {
    if matches!(e.kind, Kind::FileOnly) {
        return Err(format!("{} 只能在配置文件里改:{}", e.key, e.help));
    }
    let ok = match &e.kind {
        Kind::Bool => v.is_boolean(),
        Kind::Number { min, max, .. } => v
            .as_f64()
            .is_some_and(|n| n.is_finite() && n >= *min && n <= *max),
        Kind::Choice(opts) => v
            .as_str()
            .is_some_and(|s| opts.iter().any(|o| o.value == s)),
        Kind::Text => v.is_string(),
        Kind::List => v.is_array() || v.is_string(),
        Kind::FileOnly => unreachable!("handled above"),
    };
    if ok {
        Ok(())
    } else {
        Err(format!("{} 的值类型不对:{}", e.key, expect(e)))
    }
}

fn expect(e: &Entry) -> String {
    match &e.kind {
        Kind::Bool => "要 true / false".into(),
        Kind::Number { min, max, .. } => format!("要 {min} 到 {max} 之间的数字"),
        Kind::Choice(opts) => format!(
            "要其中一个:{}",
            opts.iter()
                .map(|o| o.value.as_str())
                .collect::<Vec<_>>()
                .join(" | ")
        ),
        Kind::Text => "要字符串".into(),
        Kind::List => "要字符串数组(或逗号分隔的字符串)".into(),
        Kind::FileOnly => "只能在配置文件里改".into(),
    }
}

/// 路径段编码:只处理会破坏 URL 的字符,保持可读。
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pointer: &'static str, kind: Kind) -> Entry {
        Entry::new(pointer, "g", "label", "help", kind)
    }

    #[test]
    fn urlencode_keeps_readable_and_escapes_the_rest() {
        assert_eq!(urlencode("omp"), "omp");
        assert_eq!(urlencode("a b/c?d"), "a%20b%2Fc%3Fd");
        assert_eq!(urlencode("中"), "%E4%B8%AD");
    }

    #[test]
    fn check_value_follows_registry_kind() {
        let b = entry("/x", Kind::Bool);
        assert!(check_value(&b, &json!(true)).is_ok());
        assert!(check_value(&b, &json!("true")).is_err());
        let n = entry(
            "/x",
            Kind::Number {
                min: 0.0,
                max: 10.0,
                step: 1.0,
            },
        );
        assert!(check_value(&n, &json!(5)).is_ok());
        assert!(check_value(&n, &json!(11)).is_err());
        let c = entry(
            "/x",
            Kind::Choice(vec![registry::ChoiceOpt {
                value: "a".into(),
                label: String::new(),
            }]),
        );
        assert!(check_value(&c, &json!("a")).is_ok());
        assert!(check_value(&c, &json!("z")).is_err());
        let t = entry("/x", Kind::Text);
        assert!(check_value(&t, &json!("s")).is_ok());
        assert!(check_value(&t, &json!(1)).is_err());
    }

    #[test]
    fn unknown_key_lists_what_exists() {
        let es = vec![entry("/b/x", Kind::Bool), entry("/a/y", Kind::Bool)];
        let m = unknown_key("nope", &es);
        assert!(m.contains("nope") && m.contains("a.y, b.x"), "{m}");
    }
}
