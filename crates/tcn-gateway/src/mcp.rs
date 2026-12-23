//! `tcn-gateway mcp`:stdio 的 MCP 服务器,让 agent 直接管理网关。
//!
//! 只是管理 API 的薄封装:每个工具对应一个 HTTP 端点,管理逻辑都在端点里,这里不加。
//! stdout 是协议通道,任何日志只能去 stderr。不新开端口、不常驻——agent 工具拉起它,它退出即结束。
//!
//! 零污染:这些工具管的是配置 / 插件 / 脚本 / 记录,`tcn_translate` 是试译,结果只回给调用方,
//! 不进任何对话历史(走的是 `/translate`,与适配器同一条路)。

use rmcp::{
    Json, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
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

// ── 参数 ─────────────────────────────────────────────

#[derive(Deserialize, JsonSchema)]
pub struct ConfigGet {
    /// 只看这一个键(如 `translator.model`);不给就给整份配置 + 全部键的说明。
    #[serde(default)]
    pub key: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ConfigSet {
    /// 配置键,必须在注册表里,如 `translator.model`、`display.mode`、`policy.min_words`。
    pub key: String,
    /// 新值。类型要和键匹配(布尔 / 数字 / 字符串 / 选项 / 列表);`translator.api_key` 这类密钥可以写,读回来是打码的。
    pub value: Value,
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

#[derive(Debug, Clone)]
struct Tcn {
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
            http: reqwest::Client::new(),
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

    #[tool(description = "读配置:整份配置(密钥打码)+ 每个键的说明、类型、取值范围;或只看一个键")]
    async fn tcn_config_get(&self, Parameters(p): Parameters<ConfigGet>) -> R {
        let all = self.call(reqwest::Method::GET, "/config", None).await?;
        let Some(key) = p.key else { return Ok(all) };
        let entries = registry::entries();
        let Some(e) = entries.iter().find(|e| e.key == key) else {
            return Err(unknown_key(&key, &entries));
        };
        let cur = all.0.pointer(&e.pointer).cloned().unwrap_or(Value::Null);
        Ok(Json(
            json!({ "key": e.key, "label": e.label, "help": e.help, "kind": e.kind, "group": e.group,
            // 网关下发的配置本来就打码;这里再挡一次,密钥的回显不依赖上游
            "value": if e.secret { json!("***") } else { cur }, "secret": e.secret }),
        ))
    }

    #[tool(
        description = "改一个配置键,立即生效并写回 config.json5。key 必须在注册表里(先用 tcn_config_get 看有哪些键);类型不对会被拒。改了 translator.* 网关会重建引擎"
    )]
    async fn tcn_config_set(&self, Parameters(p): Parameters<ConfigSet>) -> R {
        // 先按注册表校验:key 不在表里、类型对不上,就不打网关。注册表编在二进制里,MCP 和网关同一个文件,不用拉
        let entries = registry::entries();
        let Some(e) = entries.iter().find(|e| e.key == p.key) else {
            return Err(unknown_key(&p.key, &entries));
        };
        check_value(e, &p.value)?;
        let r = self
            .call(
                reqwest::Method::PATCH,
                "/config",
                Some(json!({ "set": { p.key.clone(): p.value } })),
            )
            .await?;
        let saved =
            r.0.pointer("/config")
                .and_then(|c| c.pointer(&e.pointer))
                .cloned();
        Ok(Json(json!({
            "key": e.key,
            // 密钥回显打码;其余回显网关保存后的值(数字可能被规范化)
            "value": if e.secret { json!("***") } else { saved.unwrap_or(Value::Null) },
            "engine_rebuilt": e.key.starts_with("translator."),
        })))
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
            "tcn 翻译网关的管理接口。常用顺序:tcn_status 看现状 → tcn_config_get 看键和说明 → tcn_config_set 逐键改 → tcn_translate 试译验证。插件和脚本的启停同理。配置改了立即生效并写回文件,不用重启。",
        )
    }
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
