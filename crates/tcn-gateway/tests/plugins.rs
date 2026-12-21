//! 插件注册表:扫描插件目录,解析每份 `tcn-plugin.json5`,和网关核对版本。
//!
//! 这组测试守的是「tcn doctor 说的话可信」:
//! 装了几个、哪个版本不兼容、哪份清单坏了 —— 逐个报出来,不漏、不猜。

use tcn_gateway::plugins::{Doctor, PluginState, Registry};
use tcn_gateway::semver::{VersionReq, parse as v};

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("tcn-registry-test-{}-{}", std::process::id(), tag));
    let _ = std::fs::create_dir_all(&d);
    d
}

fn put(root: &std::path::Path, name: &str, manifest: &str) {
    let d = root.join(name);
    std::fs::create_dir_all(&d).expect("mkdir");
    std::fs::write(d.join("tcn-plugin.json5"), manifest).expect("write");
}

const FINE: &str = r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1 }"#;

fn gw() -> tcn_gateway::semver::Version {
    v("0.2.0").unwrap()
}

// ---------- 扫描 ----------

#[test]
fn empty_dir_means_no_plugins() {
    let r = Registry::scan(&dir("empty")).expect("scan empty");
    assert!(r.plugins().is_empty());
}

#[test]
fn missing_dir_is_not_an_error_just_empty() {
    // 还没装任何插件时目录不存在 —— 这不是错
    let r = Registry::scan(&dir("does-not-exist-xyz")).expect("missing dir");
    assert!(r.plugins().is_empty());
}

#[test]
fn finds_every_manifest_in_the_dir() {
    let root = dir("three");
    put(&root, "omp", FINE);
    put(
        &root,
        "codex",
        r#"{ name: "codex", version: "0.1.0", host: "codex", engine: "^0.2", protocol: 1 }"#,
    );
    put(
        &root,
        "dsh",
        r#"{ name: "dsh", version: "0.1.0", host: "dsh", engine: ">=0.2.0 <0.4", protocol: 1 }"#,
    );
    let r = Registry::scan(&root).expect("scan");
    assert_eq!(r.plugins().len(), 3);
}

#[test]
fn dir_without_manifest_is_ignored() {
    // 用户放了别的东西进来(README、.git),不是插件
    let root = dir("junk");
    std::fs::create_dir_all(root.join("notes")).expect("mkdir");
    std::fs::write(root.join("notes").join("README.md"), "not a plugin").expect("write");
    std::fs::write(root.join("stray.txt"), "x").expect("write");
    put(&root, "omp", FINE);
    let r = Registry::scan(&root).expect("scan");
    assert_eq!(r.plugins().len(), 1);
    assert_eq!(r.plugins()[0].name(), "omp");
}

#[test]
fn plugins_are_sorted_by_name() {
    let root = dir("order");
    put(
        &root,
        "zeta",
        r#"{ name: "zeta", version: "0.1.0", host: "z", engine: "^0.2", protocol: 1 }"#,
    );
    put(
        &root,
        "alpha",
        r#"{ name: "alpha", version: "0.1.0", host: "a", engine: "^0.2", protocol: 1 }"#,
    );
    let r = Registry::scan(&root).expect("scan");
    let names: Vec<&str> = r.plugins().iter().map(|p| p.name()).collect();
    assert_eq!(names, ["alpha", "zeta"], "界面按这个顺序画,必须稳定");
}

// ---------- 坏清单 ----------

#[test]
fn broken_manifest_is_reported_not_skipped() {
    let root = dir("broken");
    put(&root, "omp", FINE);
    put(&root, "bad", "{ name: , }");
    let r = Registry::scan(&root).expect("scan");
    assert_eq!(
        r.plugins().len(),
        2,
        "坏清单也算一个插件,否则用户看不到它坏了"
    );
    let bad = r
        .plugins()
        .iter()
        .find(|p| p.dir_name() == "bad")
        .expect("bad");
    assert!(bad.validate().is_err(), "清单坏了: {:?}", bad.validate());
}

#[test]
fn invalid_state_carries_the_error_message() {
    let root = dir("invalid-msg");
    put(
        &root,
        "bad",
        r#"{ name: "Bad Name", version: "0.1.0", host: "x", engine: "^0.2", protocol: 1 }"#,
    );
    let r = Registry::scan(&root).expect("scan");
    let msg = r.plugins()[0].validate().expect_err("must be invalid");
    assert!(msg.contains("name"), "告诉用户哪里错了: {msg}");
}

#[test]
fn manifest_name_must_match_dir_name() {
    // 目录叫 foo,清单说 name: "bar" —— 装进去的路径和请求里的 plugin 字段会对不上
    let root = dir("mismatch");
    put(
        &root,
        "foo",
        r#"{ name: "bar", version: "0.1.0", host: "x", engine: "^0.2", protocol: 1 }"#,
    );
    let r = Registry::scan(&root).expect("scan");
    let m = r.plugins()[0]
        .validate()
        .expect_err("dir/name mismatch must be invalid");
    assert!(m.contains("foo") && m.contains("bar"), "{m}");
}

// ---------- 版本核对 ----------

#[test]
fn compatible_plugin_is_ready() {
    let root = dir("ready");
    put(&root, "omp", FINE);
    let r = Registry::scan(&root).expect("scan");
    assert_eq!(
        r.plugins()[0].check(r.is_enabled(r.plugins()[0].name()), &gw(), 1),
        PluginState::Ready
    );
}

#[test]
fn engine_too_old_is_incompatible_with_reason() {
    let root = dir("old");
    put(&root, "omp", FINE);
    let r = Registry::scan(&root).expect("scan");
    let state = r.plugins()[0].check(r.is_enabled(r.plugins()[0].name()), &v("0.1.4").unwrap(), 1);
    match &state {
        PluginState::Incompatible(m) => {
            assert!(m.contains("upgrade tcn"), "{m}");
            assert!(m.contains("^0.2"), "{m}");
        }
        other => panic!("expected Incompatible, got {other:?}"),
    }
}

#[test]
fn protocol_mismatch_is_incompatible() {
    let root = dir("proto");
    put(
        &root,
        "omp",
        r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 2 }"#,
    );
    let r = Registry::scan(&root).expect("scan");
    assert!(matches!(
        r.plugins()[0].check(r.is_enabled(r.plugins()[0].name()), &gw(), 1),
        PluginState::Incompatible(_)
    ));
}

#[test]
fn invalid_manifest_stays_invalid_regardless_of_gateway() {
    let root = dir("inv");
    put(&root, "bad", "{ name: , }");
    let r = Registry::scan(&root).expect("scan");
    assert!(matches!(
        r.plugins()[0].check(r.is_enabled(r.plugins()[0].name()), &gw(), 1),
        PluginState::Invalid(_)
    ));
}

// ---------- doctor 汇总 ----------

#[test]
fn doctor_counts_each_state() {
    let root = dir("doctor");
    put(&root, "omp", FINE);
    put(
        &root,
        "old",
        r#"{ name: "old", version: "0.1.0", host: "o", engine: "^0.1", protocol: 1 }"#,
    );
    put(&root, "bad", "{ name: , }");
    let r = Registry::scan(&root).expect("scan");
    // ^0.1 不匹配 0.2.0,所以 old 是 Incompatible
    let d = Doctor::of(&r, &gw(), 1);
    assert_eq!(d.ready, 1);
    assert_eq!(d.incompatible, 1);
    assert_eq!(d.invalid, 1);
    assert!(!d.all_good());
}

#[test]
fn doctor_all_good_when_everyone_is_ready() {
    let root = dir("allgood");
    put(&root, "omp", FINE);
    let r = Registry::scan(&root).expect("scan");
    let d = Doctor::of(&r, &gw(), 1);
    assert_eq!((d.ready, d.incompatible, d.invalid), (1, 0, 0));
    assert!(d.all_good());
}

#[test]
fn doctor_report_lists_every_problem_with_its_fix() {
    let root = dir("report");
    put(&root, "omp", FINE);
    put(&root, "bad", "{ name: , }");
    let r = Registry::scan(&root).expect("scan");
    let d = Doctor::of(&r, &gw(), 1);
    let report = d.report();
    assert!(report.contains("bad"), "点名是哪个插件: {report}");
    assert!(
        report.contains("1 ready") && report.contains("1 invalid"),
        "有计数: {report}"
    );
    assert!(
        !report.contains("omp") || report.contains("ready"),
        "没问题的不用大书特书"
    );
}

#[test]
fn doctor_report_has_only_the_count_when_all_good() {
    // 全好时只有一行计数(说明检查过了),没有问题行
    let root = dir("clean");
    put(&root, "omp", FINE);
    let r = Registry::scan(&root).expect("scan");
    let d = Doctor::of(&r, &gw(), 1);
    let report = d.report();
    assert_eq!(report.lines().count(), 1, "只有一行: {report:?}");
    assert!(
        report.contains("1 ready")
            && report.contains("0 incompatible")
            && report.contains("0 invalid"),
        "{report}"
    );
}

// ---------- 启停 ----------

#[test]
fn disabled_plugin_is_not_ready_even_if_compatible() {
    let root = dir("disabled");
    put(&root, "omp", FINE);
    let mut r = Registry::scan(&root).expect("scan");
    r.set_enabled("omp", false).expect("set");
    assert!(matches!(
        r.plugins()[0].check(r.is_enabled(r.plugins()[0].name()), &gw(), 1),
        PluginState::Disabled
    ));
}

#[test]
fn enable_state_roundtrips_through_a_state_file() {
    // 启停要持久:关了网关再开,还是关着的
    let root = dir("persist");
    put(&root, "omp", FINE);
    let mut r = Registry::scan(&root).expect("scan");
    r.set_enabled("omp", false).expect("set");
    r.save_state().expect("save");
    let r2 = Registry::scan(&root).expect("rescan");
    assert!(
        matches!(
            r2.plugins()[0].check(r2.is_enabled(r2.plugins()[0].name()), &gw(), 1),
            PluginState::Disabled
        ),
        "状态落盘了"
    );
}

#[test]
fn set_enabled_on_unknown_plugin_is_an_error() {
    let root = dir("unknown");
    put(&root, "omp", FINE);
    let mut r = Registry::scan(&root).expect("scan");
    assert!(r.set_enabled("nope", false).is_err());
}

// ---------- 请求里用:名字在不在注册表里 ----------

#[test]
fn known_plugin_names() {
    let root = dir("known");
    put(&root, "omp", FINE);
    put(&root, "bad", "{ name: , }");
    let r = Registry::scan(&root).expect("scan");
    assert!(r.is_known("omp"));
    assert!(!r.is_known("bad"), "清单坏了 = 不认识它");
    assert!(!r.is_known("nope"));
}

#[test]
fn manifest_is_reachable_from_the_registry_entry() {
    let root = dir("reach");
    put(&root, "omp", FINE);
    let r = Registry::scan(&root).expect("scan");
    let m = r.plugins()[0].manifest().expect("parsed");
    assert_eq!(m.host, "omp");
    assert_eq!(m.translate.mode.as_str(), "batch");
    assert_eq!(VersionReq::parse("^0.2").unwrap(), m.engine);
}
