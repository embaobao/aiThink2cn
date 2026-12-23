use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use tcn_gateway::cache::Cache;
use tcn_gateway::config::{self, Config, ConfigError};
use tcn_gateway::http::{AppOptions, app_with_options, resolve_relative_paths};
use tcn_gateway::records::Recorder;
use tcn_gateway::registry;
use tcn_gateway::router::{Engine, Store};
use tcn_gateway::scripts::{DIR_NAME, Limits, Scripts};

fn config_path() -> PathBuf {
    std::env::var_os("TCN_CONFIG")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("config.json5"))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("tcn-gateway {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "tcn-gateway {} — tcn 翻译网关\n\n\
             用法:tcn-gateway [选项]\n\n\
             选项:\n  \
               (无)                      起服务,监听 config.json5 里的 gateway.host:port(默认 127.0.0.1:18080)\n  \
               --check                   只校验配置,不起服务\n  \
               --write-defaults <路径>   生成每个键都带注释的默认配置(不覆盖已有文件)\n  \
               mcp                       以 stdio 形态起 MCP 服务器(只会起子进程的客户端用;其余直接连 /mcp)\n  \
               --version, -V             打印版本\n  \
               --help, -h                打印这段\n\n\
             环境变量:TCN_CONFIG=<配置文件路径>(默认 ./config.json5)、TCN_PLUGINS=<插件目录>(默认配置文件旁的 plugins/)",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--check") {
        return check_cli();
    }
    if let Some(pos) = args.iter().position(|a| a == "--write-defaults") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("tcn-gateway: --write-defaults requires a path");
            return ExitCode::from(2);
        };
        return write_defaults_cli(Path::new(path));
    }
    // MCP 服务器(stdio):agent 工具拉起它,它把管理 API 包成工具。stdout 是协议通道,不打印任何东西
    if args.first().map(|a| a == "mcp").unwrap_or(false) {
        return match tcn_gateway::mcp::run().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("tcn-gateway mcp: {e}");
                ExitCode::from(1)
            }
        };
    }
    if let Some(unknown) = args.first() {
        eprintln!(
            "tcn-gateway: unknown argument {unknown:?}(可用:--check、--write-defaults <路径>、mcp、--version、--help)"
        );
        return ExitCode::from(2);
    }

    serve().await
}

/// `--check`:校验配置但不启动服务。
///
/// 直接反序列化而不走 `config::load`:后者会把非法枚举退回默认值,`validate` 就看不到了。
fn load_for_check(path: &Path) -> Result<Config, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(json5::from_str::<Config>(&text)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(config::defaults()),
        Err(e) => Err(ConfigError::Io(e)),
    }
}

fn check_cli() -> ExitCode {
    let path = config_path();
    let cfg = match load_for_check(&path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let errs = config::validate(&cfg);
    if errs.is_empty() {
        println!("config ok");
        ExitCode::SUCCESS
    } else {
        for err in errs {
            eprintln!("{err}");
        }
        ExitCode::FAILURE
    }
}

// ===== --write-defaults:带注册表 help 注释的默认 JSON5 =====

enum Node {
    Leaf {
        help: &'static str,
        value: serde_json::Value,
    },
    Object(Vec<(String, Node)>),
}

impl Node {
    fn insert(&mut self, parts: &[&str], help: &'static str, value: serde_json::Value) {
        let Node::Object(children) = self else { return };
        let Some((head, rest)) = parts.split_first() else {
            return;
        };
        if rest.is_empty() {
            children.push(((*head).to_string(), Node::Leaf { help, value }));
            return;
        }
        let idx = match children.iter().position(|(k, _)| k == head) {
            Some(i) => i,
            None => {
                children.push(((*head).to_string(), Node::Object(Vec::new())));
                children.len() - 1
            }
        };
        let child = &mut children[idx].1;
        if matches!(child, Node::Object(_)) {
            child.insert(rest, help, value);
        }
    }

    fn render(&self, indent: usize, out: &mut String) {
        let pad = "  ".repeat(indent);
        let Node::Object(children) = self else { return };
        for (key, child) in children {
            match child {
                Node::Leaf { help, value } => {
                    out.push_str(&format!("{pad}// {help}\n"));
                    out.push_str(&format!("{pad}{key}: {value},\n"));
                }
                Node::Object(_) => {
                    out.push_str(&format!("{pad}{key}: {{\n"));
                    child.render(indent + 1, out);
                    out.push_str(&format!("{pad}}},\n"));
                }
            }
        }
    }
}

fn defaults_json5() -> Option<String> {
    let values = serde_json::to_value(config::defaults()).ok()?;
    let mut root = Node::Object(Vec::new());
    for entry in registry::entries() {
        let Some(value) = values.pointer(&entry.pointer).cloned() else {
            continue;
        };
        let parts: Vec<&str> = entry.pointer.trim_start_matches('/').split('/').collect();
        root.insert(&parts, entry.help, value);
    }
    let mut out = String::from("{\n");
    root.render(1, &mut out);
    out.push_str("}\n");
    Some(out)
}

fn write_defaults_cli(path: &Path) -> ExitCode {
    let Some(text) = defaults_json5() else {
        eprintln!("tcn-gateway: failed to serialize default config");
        return ExitCode::FAILURE;
    };
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!(
                "tcn-gateway: refusing to overwrite existing file: {}",
                path.display()
            );
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("tcn-gateway: cannot write {}: {e}", path.display());
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = file.write_all(text.as_bytes()) {
        eprintln!("tcn-gateway: cannot write {}: {e}", path.display());
        return ExitCode::FAILURE;
    }
    println!("wrote default config to {}", path.display());
    ExitCode::SUCCESS
}

// ===== 服务启动 =====

async fn serve() -> ExitCode {
    // 日志(JSON 行,stderr):脚本钩子的 ctx.log / script.error 和既有的 tracing::warn! 都靠它落盘;
    // 不装 subscriber 的话 tracing 的所有宏都是空操作。级别默认 info,RUST_LOG 可覆盖。
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        // rmcp 每建一个会话都打 INFO,agent 一多就刷屏:它只留 warn
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,rmcp=warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .json()
        .with_writer(std::io::stderr)
        .try_init();
    let path = config_path();
    let mut cfg = match config::load(&path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    resolve_relative_paths(&mut cfg, &path);

    let (store, cache_path) = match Cache::open(
        Path::new(&cfg.translator.cache_path),
        cfg.translator.cache_ttl_days,
    ) {
        Ok(cache) => {
            // 过期条目只在读时被忽略,不会自己消失:启动时清一遍,库才不会无限长
            if let Err(e) = cache.prune() {
                eprintln!("tcn-gateway warning: cache prune failed: {e}");
            }
            (
                Store::persistent(cache),
                Some(PathBuf::from(&cfg.translator.cache_path)),
            )
        }
        Err(e) => {
            eprintln!("tcn-gateway warning: cache disabled: {e}");
            (Store::ephemeral(), None)
        }
    };

    let records_dir = Path::new(&cfg.records.dir);
    let (records, records_unavailable) = match Recorder::open(
        records_dir,
        cfg.records.max_bytes.max(0) as u64,
        cfg.records.backup_count.max(0) as u32,
    ) {
        Ok(r) => (Some(Arc::new(r)), None),
        Err(e) => (
            None,
            Some(format!(
                "cannot open records dir {}: {e}",
                records_dir.display()
            )),
        ),
    };

    let plugins_dir = std::env::var_os("TCN_PLUGINS")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| {
            let base = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            base.join("plugins")
        });

    // 中间件脚本目录:配置文件所在目录下的 middleware/。建不出来就没有脚本功能(不影响翻译)。
    let config_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let scripts_dir = config_dir.join(DIR_NAME);
    let scripts_dir = match std::fs::create_dir_all(&scripts_dir) {
        Ok(()) => Some(scripts_dir),
        Err(e) => {
            eprintln!(
                "tcn-gateway warning: scripts disabled, cannot create {}: {e}",
                scripts_dir.display()
            );
            None
        }
    };
    let scripts = Arc::new(Scripts::new(scripts_dir, Limits::default()));
    // 热重载:文件改动最迟一秒后被下一次请求看到
    {
        let scripts = scripts.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            tick.tick().await; // 第一个 tick 立刻到,跳过(启动时 app_with_options 已扫过)
            loop {
                tick.tick().await;
                let r = scripts.refresh();
                scripts.log_refresh(&r);
            }
        });
    }

    let cfg = Arc::new(cfg);
    let engine: Arc<dyn Engine> = Arc::new(tcn_gateway::engine::engines_for(&cfg));
    let opts = AppOptions {
        config_path: Some(path.clone()),
        plugins_dir: Some(plugins_dir),
        records,
        records_unavailable,
        cache_path,
        // 改了 translator.* 后按新配置重建引擎
        engine_factory: Some(Arc::new(|c: &Config| {
            Arc::new(tcn_gateway::engine::engines_for(c)) as Arc<dyn Engine>
        })),
        scripts: Some(scripts),
    };
    let app = app_with_options(cfg.clone(), engine, store, opts);

    let addr = format!("{}:{}", cfg.gateway.host, cfg.gateway.port);
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("tcn-gateway failed to bind {addr}: {e}");
            return ExitCode::FAILURE;
        }
    };
    // 信号处理器要在 ready 行之前注册好:测试(和运维脚本)读到 ready 行就发 SIGTERM,
    // 等第一次 poll 才注册的话,机器一忙就有信号落空、进程被默认动作直接杀掉的窗口
    let shutdown = shutdown_signal();
    println!("tcn-gateway listening on http://{addr}");
    let _ = std::io::stdout().flush();

    match axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
    {
        Ok(()) => {
            eprintln!("tcn-gateway stopped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("tcn-gateway server error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Ctrl+C(SIGINT)或 SIGTERM。两个处理器在调用这个函数时就注册(不是等第一次 poll)。
fn shutdown_signal() -> impl Future<Output = ()> + Send {
    #[cfg(unix)]
    let (interrupt, terminate) = {
        use tokio::signal::unix::SignalKind;
        (
            tokio::signal::unix::signal(SignalKind::interrupt()),
            tokio::signal::unix::signal(SignalKind::terminate()),
        )
    };
    async move {
        #[cfg(unix)]
        {
            let interrupt = async {
                match interrupt {
                    Ok(mut signal) => {
                        signal.recv().await;
                    }
                    Err(_) => std::future::pending::<()>().await,
                }
            };
            let terminate = async {
                match terminate {
                    Ok(mut signal) => {
                        signal.recv().await;
                    }
                    Err(_) => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                _ = interrupt => {}
                _ = terminate => {}
            }
        }
        #[cfg(not(unix))]
        {
            // 没有 unix 信号模块的平台至少还认 Ctrl+C
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}
