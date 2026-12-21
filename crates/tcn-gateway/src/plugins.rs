//! 插件注册表:扫描插件目录,解析每份 `tcn-plugin.json5`,和网关核对版本。
//!
//! 核心层**不加载插件代码**(宿主加载)。这里只做:登记、发现、核对、启停。
//! `tcn doctor` 和管理界面的「插件页」都读这张表。
//!
//! 每个插件一个目录,目录名 = 清单里的 `name`:
//! ```text
//! <plugins_dir>/
//! ├── omp/tcn-plugin.json5
//! ├── codex/tcn-plugin.json5
//! └── plugins.state.json      ← 启停状态(落盘,重启后仍是关着的)
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::manifest::Manifest;
use crate::semver::Version;

/// 清单文件名。
pub const MANIFEST_FILE: &str = "tcn-plugin.json5";
/// 启停状态文件名。
pub const STATE_FILE: &str = "plugins.state.json";

/// 一个已发现的插件。清单坏了也在这里(`manifest` 是 `Err`),否则用户看不到它坏了。
#[derive(Debug, Clone)]
pub struct Plugin {
    dir_name: String,
    manifest: Result<Manifest, String>,
    path: PathBuf,
}

impl Plugin {
    pub fn dir_name(&self) -> &str {
        &self.dir_name
    }

    /// 清单里的名字。清单坏了时用目录名。
    pub fn name(&self) -> &str {
        self.manifest
            .as_ref()
            .map(|m| m.name.as_str())
            .unwrap_or(&self.dir_name)
    }

    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref().ok()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 只看清单本身:解析得了、目录名对得上。不看网关版本,不看启停。
    pub fn validate(&self) -> Result<&Manifest, String> {
        self.validate_dir_name()
    }

    /// 和网关核对。先看启停,再看清单,最后看版本。
    pub fn check(&self, enabled: bool, gateway: &Version, protocol: u32) -> PluginState {
        if !enabled {
            return PluginState::Disabled;
        }
        let m = match self.validate_dir_name() {
            Ok(m) => m,
            Err(e) => return PluginState::Invalid(e),
        };
        match m.check_against(gateway, protocol) {
            Ok(()) => PluginState::Ready,
            Err(e) => PluginState::Incompatible(e),
        }
    }

    /// 目录名必须等于清单里的 name:装进去的路径和请求里的 `plugin` 字段要对得上。
    pub fn validate_dir_name(&self) -> Result<&Manifest, String> {
        let m = self.manifest.as_ref().map_err(|e| e.clone())?;
        if m.name != self.dir_name {
            return Err(format!(
                "dir is \"{}\", but manifest name is \"{}\" — they must match",
                self.dir_name, m.name
            ));
        }
        Ok(m)
    }
}

/// 插件相对网关的状态。
#[derive(Debug, Clone, PartialEq)]
pub enum PluginState {
    Ready,
    /// 版本 / 协议对不上。带人能读的原因。
    Incompatible(String),
    /// 清单解析不了或自相矛盾。带原因。
    Invalid(String),
    Disabled,
}

/// 注册表。
#[derive(Debug, Clone)]
pub struct Registry {
    plugins: Vec<Plugin>,
    /// `name → enabled`。只存被显式关掉的;没有记录 = 开着。
    state: BTreeMap<String, bool>,
    state_path: PathBuf,
}

impl Registry {
    /// 扫描目录。目录不存在 = 没装任何插件(不是错)。
    pub fn scan(dir: &Path) -> std::io::Result<Self> {
        let mut plugins = Vec::new();
        if dir.is_dir() {
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let mf = path.join(MANIFEST_FILE);
                if !mf.is_file() {
                    continue; // 放了别的东西进来,不是插件
                }
                let dir_name = entry.file_name().to_string_lossy().into_owned();
                let manifest = std::fs::read_to_string(&mf)
                    .map_err(|e| format!("{MANIFEST_FILE}: {e}"))
                    .and_then(|src| {
                        Manifest::parse(&src).map_err(|e| format!("{MANIFEST_FILE}: {e}"))
                    });
                plugins.push(Plugin {
                    dir_name,
                    manifest,
                    path,
                });
            }
        }
        // 界面按这个顺序画,必须稳定
        plugins.sort_by(|a, b| a.dir_name.cmp(&b.dir_name));
        let state_path = dir.join(STATE_FILE);
        let state = read_state(&state_path);
        Ok(Self {
            plugins,
            state,
            state_path,
        })
    }

    pub fn plugins(&self) -> &[Plugin] {
        &self.plugins
    }

    pub fn is_known(&self, name: &str) -> bool {
        self.plugins
            .iter()
            .any(|p| p.name() == name && p.manifest().is_some())
    }

    /// 这个插件开着吗(没被显式关掉就是开着)。
    pub fn is_enabled(&self, name: &str) -> bool {
        self.state.get(name) != Some(&false)
    }

    /// 启停。不认识的插件 → Err(别把拼写错当成成功)。
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> Result<(), String> {
        if !self.plugins.iter().any(|p| p.name() == name) {
            return Err(format!("unknown plugin {name:?}"));
        }
        if enabled {
            self.state.remove(name);
        } else {
            self.state.insert(name.to_owned(), false);
        }
        Ok(())
    }

    /// 启停状态落盘。写失败只影响「重启后还在不在」,不影响这次。
    pub fn save_state(&self) -> std::io::Result<()> {
        if self.state.is_empty() {
            // 没有关掉的插件:状态文件不该存在
            if self.state_path.exists() {
                std::fs::remove_file(&self.state_path)?;
            }
            return Ok(());
        }
        let obj: serde_json::Map<String, serde_json::Value> = self
            .state
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::json!(v)))
            .collect();
        std::fs::write(&self.state_path, serde_json::to_string_pretty(&obj)?)?;
        Ok(())
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }
}

fn read_state(path: &Path) -> BTreeMap<String, bool> {
    let Ok(src) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    // 状态文件坏了 = 全开(不因为一个坏文件把所有插件都关掉)
    serde_json::from_str(&src).unwrap_or_default()
}

/// `tcn doctor` 的汇总。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Doctor {
    pub ready: usize,
    pub incompatible: usize,
    pub invalid: usize,
    pub disabled: usize,
    /// 每个有问题的插件一行:名字 + 原因。
    pub problems: Vec<String>,
}

impl Doctor {
    pub fn of(registry: &Registry, gateway: &Version, protocol: u32) -> Self {
        let mut d = Doctor::default();
        for p in registry.plugins() {
            match p.check(registry.is_enabled(p.name()), gateway, protocol) {
                PluginState::Ready => d.ready += 1,
                PluginState::Disabled => d.disabled += 1,
                PluginState::Incompatible(m) => {
                    d.incompatible += 1;
                    d.problems.push(format!("{}: {m}", p.name()));
                }
                PluginState::Invalid(m) => {
                    d.invalid += 1;
                    d.problems.push(format!("{}: {m}", p.name()));
                }
            }
        }
        d
    }

    pub fn all_good(&self) -> bool {
        self.incompatible == 0 && self.invalid == 0
    }

    /// 人读的报告。全好就不啰嗦。
    pub fn report(&self) -> String {
        let mut s = format!(
            "{} ready, {} incompatible, {} invalid, {} disabled",
            self.ready, self.incompatible, self.invalid, self.disabled
        );
        if !self.problems.is_empty() {
            s.push('\n');
            s.push_str(&self.problems.join("\n"));
        }
        s
    }
}
