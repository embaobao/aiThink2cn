//! 仓库自带的八份插件清单(`plugins/<name>/tcn-plugin.json5`):出厂适配器靠它们登记进注册表。
//! 这里对着仓库的真实目录扫一遍 —— 任何一份和网关版本 / 协议 / 适配器自己的版本号对不上都算红。

use std::fs;
use std::path::{Path, PathBuf};

use tcn_gateway::http::PROTOCOL;
use tcn_gateway::plugins::Registry;

fn repo(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative)
}

fn scan() -> Registry {
    Registry::scan(&repo("plugins")).expect("scan the repo's plugins dir")
}

#[test]
fn every_builtin_plugin_is_registered_and_ready() {
    let reg = scan();
    let names: Vec<&str> = reg.plugins().iter().map(|p| p.name()).collect();
    assert_eq!(
        names,
        [
            "claude",
            "codex",
            "dsh",
            "hermes",
            "omp",
            "orca",
            "pi",
            "workbuddy"
        ],
        "出厂八条线路一条不少,目录名就是插件名"
    );
    let gateway = tcn_gateway::semver::parse(env!("CARGO_PKG_VERSION")).expect("gateway version");
    for p in reg.plugins() {
        let m = p
            .validate_dir_name()
            .unwrap_or_else(|e| panic!("{}: {e}", p.dir_name()));
        m.check_against(&gateway, PROTOCOL)
            .unwrap_or_else(|e| panic!("{}: {e}", p.name()));
    }
}

#[test]
fn manifests_match_the_adapters_they_describe() {
    // 翻译方式 = 适配器调网关的方式(omp 逐段 /translate,回答结束型走 /translate/batch,页面注入扫 DOM)
    let reg = scan();
    let mode = |name: &str| {
        reg.plugins()
            .iter()
            .find(|p| p.name() == name)
            .expect("plugin")
            .manifest()
            .expect("manifest")
            .translate
            .mode
            .as_str()
    };
    assert_eq!(mode("omp"), "stream");
    // pi 和 omp 共用一份适配器,但 pi 里是每条消息结束后批量译(pi 没有流式渲染器可挂)
    assert_eq!(mode("pi"), "batch");
    for name in ["codex", "claude", "hermes", "dsh"] {
        assert_eq!(mode(name), "batch", "{name}");
    }
    for name in ["orca", "workbuddy"] {
        assert_eq!(mode(name), "scan", "{name}");
    }

    // 版本号跟适配器自己的包清单同步(Hermes / Codex 是纯 Python 目录,版本只写在插件清单里)
    let pkg_version = |file: &str| -> String {
        let src = fs::read_to_string(repo(file)).expect(file);
        serde_json::from_str::<serde_json::Value>(&src).expect(file)["version"]
            .as_str()
            .expect("version")
            .to_owned()
    };
    let manifest_version = |name: &str| {
        reg.plugins()
            .iter()
            .find(|p| p.name() == name)
            .expect("plugin")
            .manifest()
            .expect("manifest")
            .version
            .to_string()
    };
    assert_eq!(
        manifest_version("omp"),
        pkg_version("packages/omp-bilingual/package.json")
    );
    assert_eq!(
        manifest_version("pi"),
        pkg_version("packages/omp-bilingual/package.json"),
        "pi 清单的版本跟着同一份适配器"
    );
    assert_eq!(
        manifest_version("dsh"),
        pkg_version("packages/dsh-bilingual/package.json")
    );
    assert_eq!(
        manifest_version("claude"),
        pkg_version("packages/claude-bilingual/.claude-plugin/plugin.json")
    );
    assert_eq!(manifest_version("hermes"), "0.1.0");
    assert_eq!(manifest_version("codex"), "0.1.0");
    for name in ["orca", "workbuddy"] {
        assert_eq!(
            manifest_version(name),
            pkg_version("packages/orca-injector/package.json"),
            "{name}"
        );
    }
}
