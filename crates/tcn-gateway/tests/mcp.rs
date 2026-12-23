//! `tcn-gateway mcp` 的端到端:起真实网关,用 SDK 的 stdio client 真连 MCP 服务器,把 9 个工具各调一遍。
//!
//! 配置文件必须存在(管理界面的「改了即保存」是逐行改写它);不连外网:自有模型为空、免登录关闭。

use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    transport::{ConfigureCommandExt, TokioChildProcess},
};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// 目录名带进程内计数:只靠时间戳的话,并行的测试在时钟精度内会拿到同一个名字。
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tcn-gateway-mcp-{}-{nanos}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

struct Gateway(Child);

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 起网关并等到端口应答。返回它和网关地址。
///
/// 配置用 `--write-defaults` 生成——和 app 首次启动、和用户手里的一样是多行带注释的文件。
/// `PATCH /config` 是逐行改写:一行 JSON 的配置加不了新键(网关会拒绝并提示重新生成),所以不能图省事手写。
fn start_gateway(dir: &Path) -> (Gateway, String) {
    let port = free_port();
    let config = dir.join("config.json5");
    let out = Command::new(env!("CARGO_BIN_EXE_tcn-gateway"))
        .args(["--write-defaults", config.to_str().expect("utf8 path")])
        .output()
        .expect("run --write-defaults");
    assert!(
        out.status.success(),
        "--write-defaults: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 不连外网:免登录关掉;端口换成空闲的
    let raw = fs::read_to_string(&config).expect("config");
    let raw = raw.replacen("free: true,", "free: false,", 1).replacen(
        "port: 18080,",
        &format!("port: {port},"),
        1,
    );
    assert!(
        raw.contains(&format!("port: {port},")),
        "defaults template has a port line"
    );
    fs::write(&config, raw).expect("rewrite config");

    let child = Command::new(env!("CARGO_BIN_EXE_tcn-gateway"))
        .env("TCN_CONFIG", &config)
        .env("TCN_PLUGINS", dir.join("plugins"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn gateway");
    let gw = Gateway(child);
    let base = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if Instant::now() > deadline {
            panic!("gateway not ready");
        }
        // 探活:能连上就行,不引 reqwest 的 blocking feature
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return (gw, base);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;

/// 拉起 `tcn-gateway mcp`(子进程,stdio),握手。
async fn connect(base: &str) -> Client {
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(env!("CARGO_BIN_EXE_tcn-gateway")).configure(|c| {
            c.arg("mcp")
                .env("TCN_GATEWAY_URL", base)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
        }),
    )
    .expect("spawn mcp");
    ().serve(transport).await.expect("mcp handshake")
}

fn args(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().expect("object").clone()
}

/// 调工具,返回 (is_error, structured 或 null, 文本)。
async fn call(c: &Client, name: &'static str, a: Option<Value>) -> (bool, Value, String) {
    let mut p = CallToolRequestParams::new(name);
    if let Some(a) = a {
        p = p.with_arguments(args(a));
    }
    let r = c
        .call_tool(p)
        .await
        .expect("call_tool ok at protocol level");
    let text = r
        .content
        .iter()
        .filter_map(|x| x.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    (
        r.is_error.unwrap_or(false),
        r.structured_content.clone().unwrap_or(Value::Null),
        text,
    )
}

#[tokio::test]
async fn all_nine_tools_are_listed_with_their_parameters() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect(&base).await;
    let tools = c.list_all_tools().await.expect("list_tools");
    let mut names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "tcn_config_get",
            "tcn_config_set",
            "tcn_plugin_toggle",
            "tcn_plugins",
            "tcn_records_search",
            "tcn_script_set",
            "tcn_scripts",
            "tcn_status",
            "tcn_translate",
        ]
    );
    // 每个工具都有说明(agent 靠它决定什么时候用);参数 schema 里可选字段不在 required 里
    assert!(
        tools
            .iter()
            .all(|t| t.description.as_deref().is_some_and(|d| !d.is_empty()))
    );
    let schema = |n: &str| {
        tools
            .iter()
            .find(|t| t.name == n)
            .expect("tool")
            .input_schema
            .clone()
    };
    // config_set 三种给法(单键 / 批量 / 都给)都在参数里校验,schema 层面没有必填项
    assert!(
        schema("tcn_config_set").get("required").is_none(),
        "{:?}",
        schema("tcn_config_set")
    );
    assert_eq!(
        schema("tcn_config_set")["properties"]
            .as_object()
            .map(|o| o.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["key".into(), "set".into(), "value".into()]),
        "key / value / set 三个参数"
    );
    assert_eq!(schema("tcn_script_set")["required"], json!(["name"]));
    assert!(
        schema("tcn_config_get").get("required").is_none(),
        "key 可选:required 整个省略: {:?}",
        schema("tcn_config_get")
    );
}

#[tokio::test]
async fn status_reports_chain_without_secrets() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect(&base).await;
    let (err, v, text) = call(&c, "tcn_status", None).await;
    assert!(!err, "{text}");
    assert_eq!(v["overview"]["chain"].as_array().map(Vec::len), Some(3));
    assert_eq!(
        v["overview"]["chain"][0]["configured"],
        json!(false),
        "自有模型没配"
    );
    assert_eq!(
        v["overview"]["chain"][2]["configured"],
        json!(false),
        "免登录关着"
    );
    assert_eq!(v["overview"]["engines"].as_array().map(Vec::len), Some(3));
    let raw = v.to_string();
    assert!(!raw.contains("api_key"), "status 不带 api_key 字段");
    // MCP 自己的地址和工具数:设置页照这个显示
    assert_eq!(v["mcp"]["url"], json!(format!("{base}/mcp")));
    assert_eq!(v["mcp"]["tools"], json!(9));
    let stdio = v["mcp"]["stdio"].as_str().expect("stdio command");
    assert!(stdio.ends_with("tcn-gateway mcp"), "{stdio}");
    assert!(stdio.starts_with('/'), "是绝对路径,客户端直接抄: {stdio}");
}

#[tokio::test]
async fn config_set_validates_then_writes_file_and_takes_effect() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect(&base).await;

    // 未知键:列出可用键,不打网关
    let (err, _, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "key": "nope", "value": 1 })),
    )
    .await;
    assert!(
        err && text.contains("nope") && text.contains("policy.min_words"),
        "{text}"
    );

    // 类型不对:按注册表拒,说清要什么
    let (err, _, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "key": "policy.min_words", "value": "x" })),
    )
    .await;
    assert!(
        err && text.contains("policy.min_words") && text.contains("数字"),
        "{text}"
    );
    let (err, _, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "key": "display.mode", "value": "sideways" })),
    )
    .await;
    assert!(
        err && text.contains("bilingual"),
        "选项类要说清可选值: {text}"
    );

    // 越界
    let (err, _, _) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "key": "policy.min_words", "value": 99 })),
    )
    .await;
    assert!(err);

    // 正常改:文件真的写了、网关生效、返回值回显
    let (err, v, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "key": "policy.min_words", "value": 7 })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(v["applied"]["policy.min_words"], json!(7));
    assert_eq!(v["engine_rebuilt"], json!(false));
    let on_disk: Value =
        json5::from_str(&fs::read_to_string(dir.join("config.json5")).expect("config on disk"))
            .expect("json5");
    assert_eq!(on_disk["policy"]["min_words"], json!(7), "写回文件");
    let served: Value = reqwest::get(format!("{base}/config"))
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    assert_eq!(
        served["config"]["policy"]["min_words"],
        json!(7),
        "网关下发的也变了"
    );

    // 只看一个键:带说明和当前值
    let (err, v, _) = call(
        &c,
        "tcn_config_get",
        Some(json!({ "key": "policy.min_words" })),
    )
    .await;
    assert!(!err);
    assert_eq!(v["value"], json!(7));
    assert!(v["help"].as_str().is_some_and(|h| !h.is_empty()));

    // 改 translator.*:标记引擎要重建
    let (err, v, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "key": "translator.model", "value": "m-1" })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(v["engine_rebuilt"], json!(true));

    // 批量:一次改几个键,全部生效
    let (err, v, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "set": { "policy.min_chars": 9, "policy.min_words": 4 } })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(
        v["applied"],
        json!({ "policy.min_chars": 9, "policy.min_words": 4 })
    );
    assert_eq!(v["engine_rebuilt"], json!(false));
    let on_disk: Value =
        json5::from_str(&fs::read_to_string(dir.join("config.json5")).expect("config on disk"))
            .expect("json5");
    assert_eq!(on_disk["policy"]["min_chars"], json!(9));
    assert_eq!(on_disk["policy"]["min_words"], json!(4));

    // 批量里有一个不对:一个都不改(文件和之前一样)
    let (err, _, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "set": { "policy.min_chars": 12, "policy.min_words": "x" } })),
    )
    .await;
    assert!(err && text.contains("policy.min_words"), "{text}");
    let on_disk: Value =
        json5::from_str(&fs::read_to_string(dir.join("config.json5")).expect("config on disk"))
            .expect("json5");
    assert_eq!(on_disk["policy"]["min_chars"], json!(9), "批量失败不落盘");
    assert_eq!(on_disk["policy"]["min_words"], json!(4));

    // 只给 key 不给 value、什么都不给:都是参数错误,不打网关
    assert!(
        call(
            &c,
            "tcn_config_set",
            Some(json!({ "key": "policy.min_chars" }))
        )
        .await
        .0
    );
    assert!(call(&c, "tcn_config_set", Some(json!({}))).await.0);

    // 按分组看:只回这个分组的键,带说明和当前值
    let (err, v, text) = call(&c, "tcn_config_get", Some(json!({ "group": "policy" }))).await;
    assert!(!err, "{text}");
    assert_eq!(v["label"], json!("翻译策略"));
    let entries = v["entries"].as_array().expect("entries");
    assert!(entries.len() >= 4, "策略组不止一两个键: {entries:?}");
    assert!(entries.iter().all(|e| e["group"] == "policy"));
    let mw = entries
        .iter()
        .find(|e| e["key"] == "policy.min_words")
        .expect("min_words listed");
    assert_eq!(mw["value"], json!(4));
    assert!(mw["help"].as_str().is_some_and(|h| !h.is_empty()));
    let (err, _, text) = call(&c, "tcn_config_get", Some(json!({ "group": "nope" }))).await;
    assert!(
        err && text.contains("policy") && text.contains("translator"),
        "{text}"
    );
    // key 优先于 group
    let (err, v, _) = call(
        &c,
        "tcn_config_get",
        Some(json!({ "key": "translator.model", "group": "policy" })),
    )
    .await;
    assert!(!err);
    assert_eq!(v["key"], json!("translator.model"));
}

#[tokio::test]
async fn secret_is_write_only() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect(&base).await;
    // 一个合成的测试密钥(不是任何真凭据):断言「回显里不出现它」才有意义——写进去的和查的必须是同一个串
    const KEY: &str = "sk-test-synthetic-not-a-real-key-0001";
    // 写密钥:回显打码
    let (err, v, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "key": "translator.api_key", "value": KEY })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(v["applied"]["translator.api_key"], json!("***"));
    assert!(!text.contains(KEY), "写密钥的回显不能带明文: {text}");
    // 读密钥:打码
    let (_, v, text) = call(
        &c,
        "tcn_config_get",
        Some(json!({ "key": "translator.api_key" })),
    )
    .await;
    assert_eq!(v["value"], json!("***"));
    assert!(!text.contains(KEY), "读密钥不能带明文: {text}");
    // 整份配置:也打码
    let (_, _, text) = call(&c, "tcn_config_get", None).await;
    assert!(!text.contains(KEY), "整份配置里也不能有明文密钥");
    // 网关下发的 /status 同样不能带
    let status: Value = reqwest::get(format!("{base}/status"))
        .await
        .expect("status")
        .json()
        .await
        .expect("json");
    assert!(!status.to_string().contains(KEY));
    // 文件里是真的(网关要用)
    let raw = fs::read_to_string(dir.join("config.json5")).expect("config");
    assert!(raw.contains(KEY), "文件里要是真值");
}

#[tokio::test]
async fn plugins_toggle_round_trip_and_unknown_is_an_error() {
    let dir = TempDir::new();
    // 插件目录:一份能用的清单,才能启停
    let plug = dir.0.join("plugins").join("demo");
    fs::create_dir_all(&plug).expect("mkdir");
    fs::write(
        plug.join("tcn-plugin.json5"),
        r#"{ name: "demo", version: "0.1.0", host: "demo", engine: "^0.2", protocol: 1 }"#,
    )
    .expect("manifest");
    // start_gateway 写的配置没指定插件目录:默认在配置文件旁边的 plugins/,正好是上面那份
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect(&base).await;
    let (err, v, text) = call(&c, "tcn_plugins", None).await;
    assert!(!err, "{text}");
    let demo = v["plugins"]
        .as_array()
        .expect("plugins")
        .iter()
        .find(|p| p["name"] == "demo")
        .expect("demo listed");
    assert_eq!(demo["enabled"], json!(true));

    let (err, v, text) = call(
        &c,
        "tcn_plugin_toggle",
        Some(json!({ "name": "demo", "enabled": false })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(v["enabled"], json!(false));
    // 真的生效:停掉的插件翻译被 403
    let r = reqwest::Client::new()
        .post(format!("{base}/translate"))
        .json(&json!({ "text": "The build finished without errors, and all three checks passed.", "plugin": "demo" }))
        .send()
        .await
        .expect("translate");
    assert_eq!(r.status().as_u16(), 403, "停掉的插件要 403");

    let (err, _, _) = call(
        &c,
        "tcn_plugin_toggle",
        Some(json!({ "name": "demo", "enabled": true })),
    )
    .await;
    assert!(!err);

    let (err, _, text) = call(
        &c,
        "tcn_plugin_toggle",
        Some(json!({ "name": "nope", "enabled": true })),
    )
    .await;
    assert!(
        err && text.contains("404") && text.contains("nope"),
        "{text}"
    );
}

#[tokio::test]
async fn scripts_list_set_and_errors() {
    let dir = TempDir::new();
    fs::create_dir_all(dir.0.join("middleware")).expect("mkdir");
    fs::write(
        dir.0.join("middleware").join("g.middleware.js"),
        "export function onRequest(t, ctx) { return t.replace(/LLM/g, ctx.options.word || 'X') }\n",
    )
    .expect("script");
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect(&base).await;

    let (err, v, text) = call(&c, "tcn_scripts", None).await;
    assert!(!err, "{text}");
    let g = v["scripts"]
        .as_array()
        .expect("scripts")
        .iter()
        .find(|s| s["name"] == "g")
        .expect("g listed");
    assert_eq!(g["enabled"], json!(true));

    // 什么都没给:拒绝
    let (err, _, text) = call(&c, "tcn_script_set", Some(json!({ "name": "g" }))).await;
    assert!(err && text.contains("至少一个"), "{text}");
    // 不存在的脚本:404 透传
    let (err, _, text) = call(
        &c,
        "tcn_script_set",
        Some(json!({ "name": "nope", "enabled": false })),
    )
    .await;
    assert!(err && text.contains("404"), "{text}");

    // 改参数:脚本真的读到
    let (err, _, text) = call(
        &c,
        "tcn_script_set",
        Some(json!({ "name": "g", "options": { "word": "大模型" } })),
    )
    .await;
    assert!(!err, "{text}");
    let (_, v, _) = call(&c, "tcn_scripts", None).await;
    let g = v["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "g")
        .unwrap();
    assert_eq!(g["options"], json!({ "word": "大模型" }));

    // 停用 + 重载
    let (err, _, text) = call(
        &c,
        "tcn_script_set",
        Some(json!({ "name": "g", "enabled": false, "reload": true })),
    )
    .await;
    assert!(!err, "{text}");
    let (_, v, _) = call(&c, "tcn_scripts", None).await;
    assert_eq!(
        v["scripts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "g")
            .unwrap()["enabled"],
        json!(false)
    );
}

#[tokio::test]
async fn translate_and_records_search() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect(&base).await;
    // 没有可用引擎(自有模型空、免登录关):这一段没译出来。工具本身不报错——原样给网关的应答,agent 读 zh / miss
    let (err, v, text) = call(
        &c,
        "tcn_translate",
        Some(json!({ "text": "The build finished without errors, and all three checks passed." })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(v["zh"], Value::Null);
    assert_eq!(v["miss"], json!("no_engine"));
    // 记录里能搜到它,客户端归为 tcn-mcp(和 curl 分开计)
    let (err, v, text) = call(
        &c,
        "tcn_records_search",
        Some(json!({ "q": "build finished", "limit": 5 })),
    )
    .await;
    assert!(!err, "{text}");
    let hits = v["hits"].as_array().expect("hits");
    let hit = hits
        .iter()
        .find(|h| h["client"] == "tcn-mcp")
        .expect("MCP 的试译记为 tcn-mcp");
    // 它不是适配器:plugin 是空串,靠 client(User-Agent)归类
    assert_eq!(hit["plugin"], json!(""));
}

#[tokio::test]
async fn gateway_down_is_a_clear_tool_error_not_a_crash() {
    // 18999 上没人监听
    let c = connect("http://127.0.0.1:18999").await;
    let (err, _, text) = call(&c, "tcn_status", None).await;
    assert!(err, "网关不在要报错");
    assert!(
        text.contains("网关不在") && text.contains("TCN_GATEWAY_URL"),
        "要说清怎么办: {text}"
    );
}

// ── Streamable HTTP 传输:客户端只要一个地址,和网关装在哪无关 ───────────────

use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};

async fn connect_http(base: &str) -> Client {
    let transport = StreamableHttpClientTransport::with_client(
        reqwest::Client::new(),
        StreamableHttpClientTransportConfig::with_uri(format!("{base}/mcp")),
    );
    ().serve(transport).await.expect("http mcp handshake")
}

#[tokio::test]
async fn http_transport_serves_the_same_tools_as_stdio() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect_http(&base).await;
    let tools = c.list_all_tools().await.expect("list_tools");
    let mut names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(names.len(), 9, "{names:?}");
    // 一条完整的 agent 流程全走 HTTP:看策略分组 → 批量改 → 试译 → 看现状
    let (err, v, text) = call(&c, "tcn_config_get", Some(json!({ "group": "policy" }))).await;
    assert!(!err, "{text}");
    assert!(v["entries"].as_array().is_some_and(|e| !e.is_empty()));
    let (err, v, text) = call(
        &c,
        "tcn_config_set",
        Some(json!({ "set": { "policy.min_words": 3, "policy.min_chars": 8 } })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(v["applied"]["policy.min_words"], json!(3));
    let (err, v, text) = call(
        &c,
        "tcn_translate",
        Some(json!({ "text": "The build finished without errors." })),
    )
    .await;
    assert!(!err, "{text}");
    assert_eq!(
        v["zh"],
        Value::Null,
        "没有可用引擎,这一段没译出来,但工具是通的"
    );
    let (err, v, text) = call(&c, "tcn_status", None).await;
    assert!(!err, "{text}");
    assert_eq!(v["gateway"]["version"], json!(env!("CARGO_PKG_VERSION")));
}

#[tokio::test]
async fn http_transport_tool_call_latency() {
    // 性能基线(打印,不卡死上限):MCP 服务挂在网关进程里,工具经回环 keep-alive 调自己的端点。
    // 每次调用是一次 HTTP 往返 + 一次回环往返,毫秒级;要是退化成几十毫秒,说明连接没复用。
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let c = connect_http(&base).await;
    let mut samples = Vec::new();
    for _ in 0..30 {
        let t = Instant::now();
        let (err, _, text) = call(&c, "tcn_status", None).await;
        assert!(!err, "{text}");
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = samples[samples.len() / 2];
    let p90 = samples[samples.len() * 9 / 10];
    eprintln!("tcn_status over HTTP: p50 {p50:.2} ms, p90 {p90:.2} ms (n=30)");
    assert!(
        p50 < 50.0,
        "中位耗时 {p50:.1} ms,高得不像回环:连接池没复用?"
    );
}

#[tokio::test]
async fn http_transport_rejects_foreign_origins() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }
    });
    let post = |origin: Option<&str>| {
        let mut r = reqwest::Client::new()
            .post(format!("{base}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&init);
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        r
    };
    // MCP 客户端不发 Origin:照常
    assert_eq!(
        post(None).send().await.expect("send").status().as_u16(),
        200
    );
    // 浏览器页面发的 Origin:不是本机源就拒(DNS 重绑定 / 跨站驱动 agent 的工具)
    for bad in [
        "https://evil.example",
        "http://127.0.0.1.evil.example:8080",
        "null",
    ] {
        let code = post(Some(bad))
            .send()
            .await
            .expect("send")
            .status()
            .as_u16();
        assert_eq!(code, 403, "Origin {bad:?} 要被拒,得到 {code}");
    }
    // 本机的页面(比如跑在 localhost 上的别的工具)可以
    assert_eq!(
        post(Some("http://localhost:3000"))
            .send()
            .await
            .expect("send")
            .status()
            .as_u16(),
        200
    );
    assert_eq!(
        post(Some("http://127.0.0.1:5173"))
            .send()
            .await
            .expect("send")
            .status()
            .as_u16(),
        200
    );
    // Host 校验:只认回环(防 DNS 重绑定)
    let code = reqwest::Client::new()
        .post(format!("{base}/mcp"))
        .header("host", "rebind.attacker.example:18080")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .json(&init)
        .send()
        .await
        .expect("send")
        .status()
        .as_u16();
    assert_eq!(code, 403, "非回环的 Host 要被拒,得到 {code}");
}

// ── 本地网关检测 ──────────────────────────────────────────

#[tokio::test]
async fn discovery_lists_models_and_only_sends_the_key_to_its_own_url() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    for p in ["/v1/models", "/other/models"] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "data": [{ "id": "m-a" }, { "id": "m-b" }] })),
            )
            .mount(&server)
            .await;
    }
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let client = reqwest::Client::new();
    // 这台假网关收到的 /models 请求数:每一步只看这之后新进来的(wiremock 的 reset 连 mock 一起清,不能用)
    async fn hits(server: &MockServer) -> usize {
        server
            .received_requests()
            .await
            .expect("requests recorded")
            .iter()
            .filter(|r| r.url.path().ends_with("/models"))
            .count()
    }
    // 第 `since` 个之后收到的 /models 请求带的 Authorization(按顺序;None = 没带)
    async fn auth_headers_since(server: &MockServer, since: usize) -> Vec<Option<String>> {
        server
            .received_requests()
            .await
            .expect("requests recorded")
            .into_iter()
            .filter(|r| r.url.path().ends_with("/models"))
            .skip(since)
            .map(|r| {
                r.headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap_or("").to_owned())
            })
            .collect()
    }

    // 没配过的地址:不带任何密钥
    let n0 = hits(&server).await;
    let v: Value = client
        .get(format!("{base}/engines/models?url={}/v1", server.uri()))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(v["up"], json!(true), "{v}");
    assert_eq!(v["models"], json!(["m-a", "m-b"]));
    assert_eq!(
        auth_headers_since(&server, n0).await,
        vec![None],
        "没配过的地址不带密钥"
    );

    // 把这一档配成这个地址 + 密钥:同一个地址(末尾斜杠也算同一个)列模型时带上密钥
    let r: Value = client
        .patch(format!("{base}/config"))
        .json(&json!({ "set": { "translator.base_url": format!("{}/v1/", server.uri()), "translator.api_key": "sk-test-synthetic-0002" } }))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert!(r["error"].is_null(), "{r}");
    let n1 = hits(&server).await;
    let v: Value = client
        .get(format!(
            "{base}/engines/models?url={}/v1&key=translator",
            server.uri()
        ))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(v["models"], json!(["m-a", "m-b"]));
    assert_eq!(
        auth_headers_since(&server, n1).await,
        vec![Some("Bearer sk-test-synthetic-0002".to_owned())],
        "配了密钥的那一档,列自己的地址时带密钥"
    );

    // 同一台机器上的另一个路径:不是配置里的那个地址,密钥不发
    let n2 = hits(&server).await;
    let v: Value = client
        .get(format!(
            "{base}/engines/models?url={}/other&key=translator",
            server.uri()
        ))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(v["up"], json!(true));
    assert_eq!(
        auth_headers_since(&server, n2).await,
        vec![None],
        "别的地址不带密钥"
    );

    // 不是本机地址:直接拒,不出发
    for u in [
        "http://10.0.0.1:1/v1",
        "http://example.com/v1",
        "file:///etc/passwd",
        "ftp://127.0.0.1/v1",
    ] {
        let r = client
            .get(format!("{base}/engines/models?url={u}"))
            .send()
            .await
            .expect("send");
        assert_eq!(r.status().as_u16(), 400, "{u} 要被拒");
    }
    // 没在跑的地址:说清楚是没起,不是报错
    let dead_port = free_port();
    let v: Value = client
        .get(format!(
            "{base}/engines/models?url=http://127.0.0.1:{dead_port}/v1"
        ))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(v["up"], json!(false));
    assert_eq!(v["error"], json!("not_running"));
}

#[tokio::test]
async fn discovery_reports_the_known_local_gateways() {
    let dir = TempDir::new();
    let (_gw, base) = start_gateway(&dir.0);
    let v: Value = reqwest::get(format!("{base}/engines/discover"))
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    let local = v["local"].as_array().expect("local");
    let by_id = |id: &str| {
        local
            .iter()
            .find(|g| g["id"] == id)
            .unwrap_or_else(|| panic!("{id} listed: {local:?}"))
            .clone()
    };
    // 两个都列出来,在不在跑都列(页面要显示「没检测到」)
    assert_eq!(
        by_id("ollama")["base_url"],
        json!("http://127.0.0.1:11434/v1")
    );
    assert_eq!(by_id("ollama")["api_key"], Value::Null, "Ollama 不要密钥");
    assert_eq!(
        by_id("magpie")["base_url"],
        json!("http://127.0.0.1:3425/v1")
    );
    assert_eq!(by_id("magpie")["api_key"], json!("magpie"));
    for g in local {
        // up / error / models 三者一致:要么在跑且有模型,要么给了原因
        if g["up"] == json!(true) {
            assert!(
                g["error"].is_null() && g["models"].as_array().is_some_and(|m| !m.is_empty()),
                "{g}"
            );
        } else {
            assert!(!g["error"].is_null() && g["models"] == json!([]), "{g}");
        }
    }
}

// ── tcn.app 的状态桥 ──────────────────────────────────────

#[tokio::test]
async fn app_bridge_reports_management_and_queues_login_item_changes() {
    let dir = TempDir::new();
    let (gw, base) = start_gateway(&dir.0);
    let gateway_pid = gw.0.id();
    let client = reqwest::Client::new();
    let status = || async {
        reqwest::get(format!("{base}/status"))
            .await
            .expect("send")
            .json::<Value>()
            .await
            .expect("json")["app"]
            .clone()
    };

    // 没有 app.json:这个网关不是 app 带的,改不了登录项
    assert_eq!(
        status().await,
        json!({ "managed": false, "launchAtLogin": null })
    );
    let r = client
        .patch(format!("{base}/app"))
        .json(&json!({ "launchAtLogin": true }))
        .send()
        .await
        .expect("send");
    assert_eq!(r.status().as_u16(), 409);
    assert!(!dir.join("app.request").exists(), "被拒的请求不落盘");

    // app 写了状态,但 gatewayPid 不是本进程(别的网关):仍不算
    fs::write(
        dir.join("app.json"),
        json!({ "gatewayPid": gateway_pid + 1, "launchAtLogin": true }).to_string(),
    )
    .expect("write");
    assert_eq!(status().await["managed"], json!(false));

    // 对上了:受管,设置页可以改
    fs::write(
        dir.join("app.json"),
        json!({ "gatewayPid": gateway_pid, "launchAtLogin": false, "supported": true }).to_string(),
    )
    .expect("write");
    assert_eq!(
        status().await,
        json!({ "managed": true, "launchAtLogin": false, "supported": true })
    );
    let r = client
        .patch(format!("{base}/app"))
        .json(&json!({ "launchAtLogin": true }))
        .send()
        .await
        .expect("send");
    assert_eq!(
        r.status().as_u16(),
        202,
        "排队成功就是 202:真正生效要等 app 应用心跳"
    );
    let req: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("app.request")).expect("request file"))
            .expect("json");
    assert_eq!(req["launchAtLogin"], json!(true));
    assert!(req["id"].as_u64().is_some(), "带 id,app 应用后回写: {req}");
    // 状态在 app 改写 app.json 之前不变
    assert_eq!(
        status().await["launchAtLogin"],
        json!(false),
        "网关不替 app 认为已经改了"
    );

    // 系统不支持:说清楚
    fs::write(
        dir.join("app.json"),
        json!({ "gatewayPid": gateway_pid, "launchAtLogin": false, "supported": false })
            .to_string(),
    )
    .expect("write");
    let r = client
        .patch(format!("{base}/app"))
        .json(&json!({ "launchAtLogin": true }))
        .send()
        .await
        .expect("send");
    assert_eq!(r.status().as_u16(), 409);

    // 没说要改成什么
    fs::write(
        dir.join("app.json"),
        json!({ "gatewayPid": gateway_pid, "launchAtLogin": false }).to_string(),
    )
    .expect("write");
    let r = client
        .patch(format!("{base}/app"))
        .json(&json!({}))
        .send()
        .await
        .expect("send");
    assert_eq!(r.status().as_u16(), 400);
}
