//! 版本范围匹配:插件清单里写 `engine: ">=0.2.0 <0.3"`,加载时要判断网关版本在不在里面。
//!
//! 这组测试守的是「不猜着跑」:范围说清楚的才放行,说不清楚的一律拒绝。

use tcn_gateway::semver::{Version, VersionReq, parse, satisfies};

fn v(s: &str) -> Version {
    parse(s).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn r(s: &str) -> VersionReq {
    VersionReq::parse(s).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

// ---------- 解析 ----------

#[test]
fn parses_three_parts() {
    let v = v("0.2.0");
    assert_eq!((v.major, v.minor, v.patch), (0, 2, 0));
}

#[test]
fn parses_two_parts_as_zero_patch() {
    let v = v("0.2");
    assert_eq!((v.major, v.minor, v.patch), (0, 2, 0));
}

#[test]
fn rejects_garbage() {
    assert!(parse("hello").is_err());
    assert!(parse("1.2.3.4").is_err(), "四段不是语义化版本");
    assert!(parse("").is_err());
    assert!(parse("1.2.x").is_err());
}

#[test]
fn rejects_negative() {
    assert!(parse("-1.0.0").is_err());
}

// ---------- 范围 ----------

#[test]
fn caret_matches_compatible() {
    let req = r("^0.2.3");
    assert!(satisfies(&v("0.2.3"), &req));
    assert!(satisfies(&v("0.2.9"), &req), "^0.2.3 允许 0.2.x");
    assert!(
        !satisfies(&v("0.3.0"), &req),
        "^0.2.3 不允许 0.3.0(0.x 阶段 minor 是破坏性的)"
    );
    assert!(!satisfies(&v("0.2.2"), &req), "不能低于下界");
}

#[test]
fn caret_at_zero_major_bumps_minor() {
    // 0.x 阶段:^0.2 把 minor 当破坏性边界
    let req = r("^0.2");
    assert!(satisfies(&v("0.2.0"), &req));
    assert!(!satisfies(&v("0.3.0"), &req));
}

#[test]
fn caret_at_one_major_bumps_major() {
    let req = r("^1.2");
    assert!(satisfies(&v("1.9.0"), &req), "^1.2 允许 1.x");
    assert!(!satisfies(&v("2.0.0"), &req));
}

#[test]
fn explicit_range() {
    let req = r(">=0.2.0 <0.3");
    assert!(satisfies(&v("0.2.0"), &req));
    assert!(satisfies(&v("0.2.99"), &req));
    assert!(!satisfies(&v("0.3.0"), &req), "上界是开的");
    assert!(!satisfies(&v("0.1.9"), &req));
}

#[test]
fn exact() {
    let req = r("=0.2.0");
    assert!(satisfies(&v("0.2.0"), &req));
    assert!(!satisfies(&v("0.2.1"), &req));
}

#[test]
fn wildcard_minor() {
    let req = r("0.2.*");
    assert!(satisfies(&v("0.2.5"), &req));
    assert!(!satisfies(&v("0.3.0"), &req));
}

#[test]
fn bare_version_means_caret() {
    let req = r("0.2.0");
    assert!(satisfies(&v("0.2.5"), &req), "裸版本 = ^");
    assert!(!satisfies(&v("0.3.0"), &req));
}

#[test]
fn multiple_comparators_and() {
    let req = r(">=0.2.0 <0.4.0");
    assert!(satisfies(&v("0.3.5"), &req));
    assert!(!satisfies(&v("0.4.0"), &req));
}

#[test]
fn space_separated_alternatives_or() {
    let req = VersionReq::parse("0.2 || 0.3").expect("parse");
    assert!(satisfies(&v("0.2.4"), &req));
    assert!(satisfies(&v("0.3.1"), &req));
    assert!(!satisfies(&v("0.4.0"), &req));
}

// ---------- 说不清楚的一律拒绝 ----------

#[test]
fn rejects_empty_range() {
    assert!(
        VersionReq::parse("").is_err(),
        "空范围 = 没说清楚,不能放行一切"
    );
}

#[test]
fn rejects_nonsense_range() {
    assert!(VersionReq::parse("latest").is_err());
    assert!(VersionReq::parse(">=").is_err());
    assert!(
        VersionReq::parse(">1.0.0 <0.5.0").is_err_or_unsatisfiable(),
        "下界高于上界:要么报错,要么永真为假"
    );
}

#[test]
fn rejects_non_numeric() {
    assert!(VersionReq::parse("abc").is_err());
}

trait ReqExt {
    fn is_err_or_unsatisfiable(&self) -> bool;
}

impl ReqExt for Result<VersionReq, tcn_gateway::semver::Error> {
    fn is_err_or_unsatisfiable(&self) -> bool {
        match self {
            Err(_) => true,
            Ok(req) => {
                !(satisfies(&v("1.5.0"), req)
                    || satisfies(&v("0.1.0"), req)
                    || satisfies(&v("99.0.0"), req))
            }
        }
    }
}
