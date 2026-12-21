//! translator 段序列化再读回,必须和原来相等。
//! 热重载靠「translator 变没变」决定要不要重建引擎 —— 往返不等 = 每次都重建。

use tcn_gateway::config::Config;

#[test]
fn config_roundtrips_through_json() {
    let a = Config::default();
    let b: Config = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        a.translator, b.translator,
        "translator must round-trip: A={:?} B={:?}",
        a.translator, b.translator
    );
}

#[test]
fn config_roundtrips_through_json5() {
    let a = Config::default();
    let src = json5::to_string(&a).unwrap();
    let b: Config = json5::from_str(&src).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        a.translator, b.translator,
        "translator must round-trip through json5: A={:?} B={:?} src={src}",
        a.translator, b.translator
    );
}
