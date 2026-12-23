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
    assert_eq!(
        schema("tcn_config_set")["required"],
        json!(["key", "value"])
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
    assert_eq!(v["key"], json!("policy.min_words"));
    assert_eq!(v["value"], json!(7));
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
    assert_eq!(v["value"], json!("***"));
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
