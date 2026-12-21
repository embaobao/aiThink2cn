//! 插件清单:每个插件一份 `tcn-plugin.json5`,声明名字、宿主、依赖的内核版本、协议版本。
//!
//! 这组测试守的是「tcn doctor 能信这份清单」:
//! 必填项齐、名字合规、版本范围能解析、非法清单明确报错(不猜)。

use tcn_gateway::manifest::{Manifest, ManifestError};
use tcn_gateway::semver::{Version, satisfies};

fn m(json: &str) -> Result<Manifest, ManifestError> {
    Manifest::parse(json)
}

fn gw() -> Version {
    tcn_gateway::semver::parse("0.2.0").expect("gateway version")
}

const OK: &str = r#"{
  name: "omp",
  version: "0.1.0",
  host: "omp",
  engine: "^0.2",
  protocol: 1,
  translate: { mode: "stream" },
}"#;

// ---------- 能解析 ----------

#[test]
fn parses_a_complete_manifest() {
    let m = m(OK).expect("parse");
    assert_eq!(m.name, "omp");
    assert_eq!(m.host, "omp");
    assert_eq!(m.protocol, 1);
    assert_eq!(m.translate.mode.as_str(), "stream");
}

#[test]
fn accepts_json5_comments_and_trailing_commas() {
    let r = m(r#"{
      // 这是 omp 的适配器
      name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1,
    }"#);
    assert!(r.is_ok(), "{r:?}");
}

// ---------- 必填与合规 ----------

#[test]
fn name_must_match_plugin_name_rule() {
    for bad in ["Omp", "om p", "omp.x", "-omp", "a".repeat(33).as_str(), ""] {
        let j = format!(
            r#"{{ name: "{bad}", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1 }}"#
        );
        let r = m(&j);
        assert!(
            matches!(r, Err(ManifestError::BadName(_))),
            "{bad:?} should be rejected: {r:?}"
        );
    }
}

#[test]
fn name_allows_digits_underscores_hyphens() {
    for good in ["omp", "claude_code-2", "dsh", "w_b"] {
        let j = format!(
            r#"{{ name: "{good}", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1 }}"#
        );
        assert!(m(&j).is_ok(), "{good:?} should be accepted");
    }
}

#[test]
fn each_missing_required_field_is_reported_by_its_own_name() {
    // 缺哪个报哪个(一次报第一个,和 serde 一致)
    let cases: [(&str, &str); 5] = [
        (
            "version",
            r#"{ name: "omp", host: "omp", engine: "^0.2", protocol: 1 }"#,
        ),
        (
            "host",
            r#"{ name: "omp", version: "0.1.0", engine: "^0.2", protocol: 1 }"#,
        ),
        (
            "engine",
            r#"{ name: "omp", version: "0.1.0", host: "omp", protocol: 1 }"#,
        ),
        (
            "protocol",
            r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2" }"#,
        ),
        (
            "name",
            r#"{ version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1 }"#,
        ),
    ];
    for (field, json) in cases {
        assert!(
            matches!(m(json), Err(ManifestError::Missing(f)) if f == field),
            "removing {field} must report it: {:?}",
            m(json)
        );
    }
}

#[test]
fn engine_range_must_parse() {
    let j = r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "latest", protocol: 1 }"#;
    assert!(
        matches!(m(j), Err(ManifestError::BadEngineRange(_))),
        "latest is not a range"
    );
    let j = r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "", protocol: 1 }"#;
    assert!(
        matches!(m(j), Err(ManifestError::BadEngineRange(_))),
        "empty range is not a range"
    );
}

#[test]
fn plugin_version_must_be_semver() {
    let j = r#"{ name: "omp", version: "one", host: "omp", engine: "^0.2", protocol: 1 }"#;
    assert!(matches!(m(j), Err(ManifestError::BadVersion(_))));
}

#[test]
fn protocol_must_be_a_positive_integer() {
    for bad in ["0", "-1", "1.5", "\"1\""] {
        let j = format!(
            r#"{{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: {bad} }}"#
        );
        assert!(m(&j).is_err(), "protocol {bad} should be rejected");
    }
}

#[test]
fn translate_mode_defaults_to_batch_and_rejects_unknown() {
    let j = r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1 }"#;
    assert_eq!(
        m(j).expect("no translate block is fine")
            .translate
            .mode
            .as_str(),
        "batch"
    );
    let j = r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1, translate: { mode: "telepathy" } }"#;
    assert!(
        m(j).is_err(),
        "unknown translate mode is an error, not a guess"
    );
}

#[test]
fn syntax_error_reports_line() {
    let r = m("{ name: , }");
    let msg = format!("{r:?}");
    assert!(
        msg.contains("line"),
        "syntax error must carry a line number: {msg}"
    );
}

// ---------- 与网关版本核对 ----------

#[test]
fn compatible_gateway_is_accepted() {
    let m = m(OK).expect("parse");
    assert!(m.compatible_with(&gw(), 1));
}

#[test]
fn incompatible_gateway_is_rejected_with_a_reason_a_human_can_read() {
    let m = m(OK).expect("parse");
    let r = m.check_against(&tcn_gateway::semver::parse("0.1.4").unwrap(), 1);
    let msg = r.expect_err("0.1.4 is below ^0.2");
    assert!(msg.contains("omp"), "names the plugin: {msg}");
    assert!(msg.contains("^0.2"), "names what it needs: {msg}");
    assert!(msg.contains("0.1.4"), "names what it found: {msg}");
    assert!(msg.contains("tcn"), "says what to upgrade: {msg}");
}

#[test]
fn protocol_mismatch_is_rejected() {
    let m = m(OK).expect("parse");
    let r = m.check_against(&gw(), 2);
    let msg = r.expect_err("plugin speaks protocol 1, gateway speaks 2");
    assert!(msg.contains("protocol"), "{msg}");
}

#[test]
fn future_protocol_is_rejected_not_guessed() {
    // 插件说协议 2,网关只会 1 —— 拒绝,不降级猜着跑
    let j = r#"{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 2 }"#;
    let m = m(j).expect("parse");
    assert!(m.check_against(&gw(), 1).is_err());
}

#[test]
fn satisfies_is_used_consistently() {
    // 清单的 engine 和 semver 的 satisfies 是同一套语义
    let m = m(OK).expect("parse");
    assert!(satisfies(
        &tcn_gateway::semver::parse("0.2.9").unwrap(),
        &m.engine
    ));
    assert!(!satisfies(
        &tcn_gateway::semver::parse("0.3.0").unwrap(),
        &m.engine
    ));
}
