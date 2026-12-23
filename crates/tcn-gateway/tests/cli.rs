//! 真二进制 CLI 测试:起 `tcn-gateway`,按清单验证参数、启动、就绪、优雅退出。
//!
//! 每条测试用独立临时目录 + 随机空闲端口;配置里禁用免登录且 base_url 为空,不碰外网。

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tcn-gateway-cli-{}-{nanos}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

/// 不连外网的基础配置:自有模型为空、免登录关闭、缓存落在临时目录。
fn base_config(port: u16) -> String {
    format!(
        r#"{{
  gateway: {{ host: "127.0.0.1", port: {port} }},
  translator: {{ base_url: "", free: false, cache_path: "cache/cache.db" }},
  records: {{ dir: "records" }}
}}
"#
    )
}

fn run_cli(args: &[&str], config: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tcn-gateway"))
        .args(args)
        .env("TCN_CONFIG", config)
        .output()
        .expect("run tcn-gateway")
}

struct Running {
    child: Option<Child>,
    rx: Receiver<String>,
    stdout_handle: Option<JoinHandle<Vec<String>>>,
    stderr_handle: Option<JoinHandle<Vec<String>>>,
}

struct Finished {
    status: ExitStatus,
    stdout_lines: Vec<String>,
    stderr_lines: Vec<String>,
}

impl Finished {
    fn stdout(&self) -> String {
        self.stdout_lines.join("\n")
    }

    fn stderr(&self) -> String {
        self.stderr_lines.join("\n")
    }
}

fn spawn_gateway(config: &Path) -> Running {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tcn-gateway"))
        .env("TCN_CONFIG", config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tcn-gateway");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel();
    let stdout_handle = std::thread::spawn(move || {
        let mut lines = Vec::new();
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(line.clone());
            lines.push(line);
        }
        lines
    });
    let stderr_handle = std::thread::spawn(move || {
        BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
            .collect::<Vec<_>>()
    });
    Running {
        child: Some(child),
        rx,
        stdout_handle: Some(stdout_handle),
        stderr_handle: Some(stderr_handle),
    }
}

impl Running {
    fn pid(&self) -> u32 {
        self.child.as_ref().expect("child still present").id()
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("timed out waiting for readiness line");
            }
            match self.rx.recv_timeout(remaining) {
                Ok(line) if line.starts_with("tcn-gateway listening on ") => return line,
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for readiness line"),
                Err(RecvTimeoutError::Disconnected) => {
                    let mut c = self.child.take();
                    let _ = c.as_mut().map(|c| c.kill());
                    let e = self
                        .stderr_handle
                        .take()
                        .map(|h| h.join().unwrap().join("\n"))
                        .unwrap_or_default();
                    panic!("gateway exited before readiness line; stderr: {e}")
                }
            }
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            match self
                .child
                .as_mut()
                .expect("child still present")
                .try_wait()
                .expect("try_wait")
            {
                Some(status) => return status,
                None => {
                    if Instant::now() >= deadline {
                        panic!("timed out waiting for gateway exit");
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    fn sigterm(&self) {
        let status = Command::new("kill")
            .arg("-TERM")
            .arg(self.pid().to_string())
            .status()
            .expect("run kill -TERM");
        assert!(status.success(), "kill -TERM failed");
    }

    fn finish(mut self) -> Finished {
        let status = self.wait_exit(Duration::from_secs(15));
        let stdout_lines = self
            .stdout_handle
            .take()
            .expect("stdout handle")
            .join()
            .expect("join stdout reader");
        let stderr_lines = self
            .stderr_handle
            .take()
            .expect("stderr handle")
            .join()
            .expect("join stderr reader");
        Finished {
            status,
            stdout_lines,
            stderr_lines,
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn http_request(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect gateway");
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write request");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let status = raw
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("http status code");
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body)
}

// ===== --check =====

#[test]
fn version_flag_prints_the_package_version() {
    let dir = TempDir::new();
    let cfg = dir.join("config.json5"); // 不存在也没关系:--version 不读配置
    for flag in ["--version", "-V"] {
        let out = run_cli(&[flag], &cfg);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{flag}: stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            stdout.trim(),
            format!("tcn-gateway {}", env!("CARGO_PKG_VERSION")),
            "{flag}"
        );
    }
}

#[test]
fn help_flag_lists_every_subcommand_and_env_var() {
    let dir = TempDir::new();
    let cfg = dir.join("config.json5");
    for flag in ["--help", "-h"] {
        let out = run_cli(&[flag], &cfg);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{flag}: stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // 帮助是子命令的契约:新增子命令或环境变量时,这条会提醒把它写进帮助
        for needle in [
            "--check",
            "--write-defaults",
            "mcp",
            "--version",
            "--help",
            "TCN_CONFIG",
            "TCN_PLUGINS",
            "18080",
        ] {
            assert!(
                stdout.contains(needle),
                "{flag}: help is missing {needle:?}\n{stdout}"
            );
        }
    }
}

#[test]
fn check_valid_config_prints_config_ok() {
    let dir = TempDir::new();
    let cfg = dir.join("config.json5");
    fs::write(&cfg, base_config(19001)).expect("write config");
    let out = run_cli(&["--check"], &cfg);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("config ok"),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn check_syntax_error_reports_line() {
    let dir = TempDir::new();
    let cfg = dir.join("broken.json5");
    fs::write(&cfg, "{\n  gateway: {\n    port: 18080,\n").expect("write config");
    let out = run_cli(&["--check"], &cfg);
    assert_eq!(out.status.code(), Some(1), "must exit 1 on syntax error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("line"),
        "stderr should name the line: {stderr}"
    );
}

#[test]
fn check_reports_each_out_of_range_value() {
    let dir = TempDir::new();
    let cfg = dir.join("bad-values.json5");
    fs::write(
        &cfg,
        r#"{
  gateway: { host: "127.0.0.1", port: 99999 },
  translator: { base_url: "", free: false, timeout_s: 0, cache_path: "cache.db" }
}
"#,
    )
    .expect("write config");
    let out = run_cli(&["--check"], &cfg);
    assert_eq!(out.status.code(), Some(1), "must exit 1 on invalid values");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("gateway.port"), "stderr: {stderr}");
    assert!(stderr.contains("translator.timeout_s"), "stderr: {stderr}");
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(lines.len() >= 2, "each problem on its own line: {stderr}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("config ok"));
}

// ===== 启动 =====

#[test]
fn missing_config_starts_with_defaults_and_serves_healthz() {
    // 这条测的是「内置默认值」,端口只能是默认的 18080,没法换:被别的网关占着(开发机上常是装好的 tcn.app)
    // 就没法测,明确跳过并说明,不要报成失败
    if TcpListener::bind("127.0.0.1:18080").is_err() {
        eprintln!("SKIP: port 18080 is busy (another tcn-gateway / tcn.app running?)");
        return;
    }
    let dir = TempDir::new();
    let missing = dir.join("does-not-exist.json5");
    let mut gw = spawn_gateway(&missing);
    let ready = gw.wait_ready();
    assert_eq!(ready, "tcn-gateway listening on http://127.0.0.1:18080");

    let (status, body) = http_request("127.0.0.1:18080", "GET", "/healthz", None);
    assert_eq!(status, 200, "healthz body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).expect("healthz json");
    assert_eq!(v["protocol"], 1, "body: {body}");
    assert_eq!(v["ok"], true, "body: {body}");

    gw.sigterm();
    let out = gw.finish();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", out.stderr());
}

#[test]
fn tcn_config_custom_port_appears_in_ready_line() {
    let dir = TempDir::new();
    let port = free_port();
    let cfg = dir.join("custom.json5");
    fs::write(&cfg, base_config(port)).expect("write config");

    let mut gw = spawn_gateway(&cfg);
    let ready = gw.wait_ready();
    assert_eq!(
        ready,
        format!("tcn-gateway listening on http://127.0.0.1:{port}")
    );

    gw.sigterm();
    let out = gw.finish();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", out.stderr());
}

#[test]
fn readonly_cache_path_still_starts_and_translates() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let ro = dir.join("ro");
    fs::create_dir_all(&ro).expect("create ro dir");
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).expect("chmod ro");

    let port = free_port();
    let cfg = dir.join("config.json5");
    let text = format!(
        r#"{{
  gateway: {{ host: "127.0.0.1", port: {port} }},
  translator: {{ base_url: "", free: false, cache_path: "ro/cache.db" }},
  records: {{ dir: "records" }}
}}
"#
    );
    fs::write(&cfg, text).expect("write config");

    let mut gw = spawn_gateway(&cfg);
    let ready = gw.wait_ready();
    assert!(ready.contains(&port.to_string()), "ready line: {ready}");

    let addr = format!("127.0.0.1:{port}");
    let (status, body) = http_request(
        &addr,
        "POST",
        "/translate",
        Some(r#"{"plugin":"test","text":"Hello world, this is a test sentence."}"#),
    );
    assert_eq!(status, 200, "translate body: {body}");

    gw.sigterm();
    let out = gw.finish();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).ok();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", out.stderr());
    assert!(
        out.stderr().to_lowercase().contains("cache"),
        "cache failure should be warned: {}",
        out.stderr()
    );
}

#[test]
fn sigterm_exits_zero_and_reports_stopped() {
    let dir = TempDir::new();
    let port = free_port();
    let cfg = dir.join("config.json5");
    fs::write(&cfg, base_config(port)).expect("write config");

    let mut gw = spawn_gateway(&cfg);
    let _ready = gw.wait_ready();
    gw.sigterm();
    let out = gw.finish();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", out.stderr());
    assert!(out.stderr().contains("stopped"), "stderr: {}", out.stderr());
}

#[test]
fn occupied_port_fails_without_panic() {
    let dir = TempDir::new();
    let blocker = TcpListener::bind("127.0.0.1:0").expect("bind blocker");
    let port = blocker.local_addr().expect("local addr").port();
    let cfg = dir.join("config.json5");
    fs::write(&cfg, base_config(port)).expect("write config");

    let gw = spawn_gateway(&cfg);
    let out = gw.finish();
    assert_ne!(
        out.status.code(),
        Some(0),
        "must fail when port is occupied"
    );
    assert!(
        !out.stdout().contains("tcn-gateway listening on"),
        "stdout: {}",
        out.stdout()
    );
    assert!(
        out.stderr().contains("bind"),
        "stderr should explain bind failure: {}",
        out.stderr()
    );
    assert!(
        !out.stderr().contains("panicked"),
        "must not panic: {}",
        out.stderr()
    );
    drop(blocker);
}

// ===== --write-defaults =====

#[test]
fn write_defaults_creates_loadable_defaults_file() {
    let dir = TempDir::new();
    let target = dir.join("defaults.json5");
    let out = run_cli(
        &["--write-defaults", target.to_str().expect("utf8 path")],
        &dir.join("unused.json5"),
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(target.exists(), "defaults file must be created");
    let loaded = tcn_gateway::config::load(&target).expect("load written defaults");
    assert_eq!(loaded, tcn_gateway::config::defaults());
}

#[test]
fn write_defaults_refuses_to_overwrite_existing_file() {
    let dir = TempDir::new();
    let target = dir.join("exists.json5");
    fs::write(&target, "// keep me\n").expect("write existing");
    let out = run_cli(
        &["--write-defaults", target.to_str().expect("utf8 path")],
        &dir.join("unused.json5"),
    );
    assert_eq!(out.status.code(), Some(1), "must refuse existing file");
    assert_eq!(
        fs::read_to_string(&target).expect("read existing"),
        "// keep me\n"
    );
}

#[test]
fn write_defaults_includes_comment_lines_from_registry() {
    let dir = TempDir::new();
    let target = dir.join("defaults.json5");
    let out = run_cli(
        &["--write-defaults", target.to_str().expect("utf8 path")],
        &dir.join("unused.json5"),
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(&target).expect("read written defaults");
    let comments = text
        .lines()
        .filter(|l| l.trim_start().starts_with("//"))
        .count();
    assert!(
        comments >= 20,
        "expected at least 20 comment lines, got {comments}:\n{text}"
    );
}

// ===== display.dsh_form =====

#[test]
fn check_rejects_invalid_dsh_form_and_names_the_values() {
    let dir = TempDir::new();
    let cfg = dir.join("bad-dsh-form.json5");
    fs::write(
        &cfg,
        r#"{
  display: { dsh_form: "wat" },
  translator: { base_url: "", free: false, cache_path: "cache/cache.db" },
  records: { dir: "records" }
}
"#,
    )
    .expect("write config");
    let out = run_cli(&["--check"], &cfg);
    assert_eq!(
        out.status.code(),
        Some(1),
        "must exit 1 on invalid dsh_form"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("display.dsh_form"), "stderr: {stderr}");
    assert!(
        stderr.contains("card | button | both | off"),
        "must list the valid values: {stderr}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("config ok"));
}

#[test]
fn check_accepts_every_documented_dsh_form() {
    for v in ["card", "button", "both", "off"] {
        let dir = TempDir::new();
        let cfg = dir.join("dsh-form.json5");
        fs::write(
            &cfg,
            format!(
                "{{ display: {{ dsh_form: \"{v}\" }}, translator: {{ base_url: \"\", free: false, cache_path: \"cache/cache.db\" }}, records: {{ dir: \"records\" }} }}\n"
            ),
        )
        .expect("write config");
        let out = run_cli(&["--check"], &cfg);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{v}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("config ok"),
            "{v}"
        );
    }
}

#[test]
fn inject_log_dir_is_served_as_an_absolute_path() {
    // 页面注入 daemon 不知道配置文件在哪,只认自己的工作目录:/config 下发的 inject.log.dir 必须是绝对路径,
    // 配置文件本身写成相对路径(默认的 ./config.json5)时也要按网关的当前目录补全
    use tcn_gateway::config::Config;
    use tcn_gateway::http::resolve_relative_paths;
    let mut cfg = Config::default();
    resolve_relative_paths(&mut cfg, Path::new("config.json5"));
    let cwd = std::env::current_dir().expect("cwd");
    assert_eq!(cfg.inject.log.dir, cwd.join("logs").to_string_lossy());
}
