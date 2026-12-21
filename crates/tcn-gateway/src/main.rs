use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tcn_gateway::cache::Cache;
use tcn_gateway::config::{self, Config, ConfigError};
use tcn_gateway::engine::free::Free;
use tcn_gateway::engine::openai::OpenAi;
use tcn_gateway::engine::Engines;
use tcn_gateway::http::app_with;
use tcn_gateway::registry;
use tcn_gateway::router::{Engine, Store};

fn config_path() -> PathBuf {
    std::env::var_os("TCN_CONFIG")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("config.json5"))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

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
    if let Some(unknown) = args.first() {
        eprintln!("tcn-gateway: unknown argument {unknown:?}");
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
    Leaf { help: &'static str, value: serde_json::Value },
    Object(Vec<(String, Node)>),
}

impl Node {
    fn insert(&mut self, parts: &[&str], help: &'static str, value: serde_json::Value) {
        let Node::Object(children) = self else { return };
        let Some((head, rest)) = parts.split_first() else { return };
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
        let Some(value) = values.pointer(&entry.pointer).cloned() else { continue };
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
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!("tcn-gateway: refusing to overwrite existing file: {}", path.display());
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

/// 相对路径的 `cache_path` / `records.dir` 相对配置文件所在目录解析。
fn resolve_relative_paths(cfg: &mut Config, config_path: &Path) {
    let base = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    cfg.translator.cache_path = resolve_against(base, &cfg.translator.cache_path);
    cfg.records.dir = resolve_against(base, &cfg.records.dir);
}

fn resolve_against(base: &Path, value: &str) -> String {
    let p = Path::new(value);
    if p.is_absolute() {
        value.to_string()
    } else {
        base.join(p).to_string_lossy().into_owned()
    }
}

fn seconds_or(secs: f64, fallback: f64) -> Duration {
    Duration::try_from_secs_f64(secs).unwrap_or_else(|_| Duration::from_secs_f64(fallback))
}

fn build_engines(cfg: &Config) -> Engines {
    let openai = |base_url: &str, model: &str, api_key: &str, timeout_s: f64| -> Option<OpenAi> {
        if base_url.trim().is_empty() {
            return None;
        }
        Some(OpenAi {
            base_url: base_url.to_string(),
            model: model.to_string(),
            api_key: api_key.to_string(),
            timeout: seconds_or(timeout_s, 8.0),
        })
    };
    Engines {
        openai: openai(
            &cfg.translator.base_url,
            &cfg.translator.model,
            &cfg.translator.api_key,
            cfg.translator.timeout_s,
        ),
        fallback: openai(
            &cfg.translator.fallback.base_url,
            &cfg.translator.fallback.model,
            &cfg.translator.fallback.api_key,
            cfg.translator.timeout_s,
        ),
        free: cfg
            .translator
            .free
            .then(|| Free::new(seconds_or(cfg.translator.free_timeout_s, 8.0))),
    }
}

async fn serve() -> ExitCode {
    let path = config_path();
    let mut cfg = match config::load(&path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    resolve_relative_paths(&mut cfg, &path);

    let store = match Cache::open(Path::new(&cfg.translator.cache_path), cfg.translator.cache_ttl_days) {
        Ok(cache) => Store::persistent(cache),
        Err(e) => {
            eprintln!("tcn-gateway warning: cache disabled: {e}");
            Store::ephemeral()
        }
    };

    let cfg = Arc::new(cfg);
    let engine: Arc<dyn Engine> = Arc::new(build_engines(&cfg));
    let app = app_with(cfg.clone(), engine, store);

    let addr = format!("{}:{}", cfg.gateway.host, cfg.gateway.port);
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("tcn-gateway failed to bind {addr}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("tcn-gateway listening on http://{addr}");
    let _ = std::io::stdout().flush();

    match axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await {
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

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
