//! 配置注册表:每个配置项登记一份元数据,界面照着它自动渲染。
//! 加一个配置项 = 注册一行;界面不用改。
//!
//! 这组测试守的是「注册表能撑起一个界面」:
//! 分组完整、顺序稳定、每个键在 Config 里真的存在、默认值能序列化。

use serde_json::Value;
use tcn_gateway::config::{Config, defaults};
use tcn_gateway::registry::{Entry, Kind, control_for, entries};

#[test]
fn every_entry_points_at_a_real_config_key() {
    // 注册表说"这个键是 display.mode" —— Config 里就真的得有它,否则界面渲染出来是空的
    let cfg = defaults();
    let json = serde_json::to_value(&cfg).expect("serialize defaults");
    for e in entries() {
        let v = json.pointer(&e.pointer);
        assert!(
            v.is_some(),
            "entry {} points at {} which does not exist in Config",
            e.key,
            e.pointer
        );
    }
}

#[test]
fn every_leaf_of_config_has_an_entry() {
    // 反过来:Config 里每个叶子都要有注册项,否则用户在界面上看不到、也改不了它
    let cfg = defaults();
    let json = serde_json::to_value(&cfg).expect("serialize defaults");
    let es = entries();
    let registered: std::collections::BTreeSet<String> =
        es.iter().map(|e| e.pointer.to_owned()).collect();
    let mut leaves = Vec::new();
    collect_leaves(&json, "", &mut leaves);
    let missing: Vec<&String> = leaves.iter().filter(|l| !registered.contains(*l)).collect();
    assert!(
        missing.is_empty(),
        "config keys without a registry entry (invisible in UI): {missing:?}"
    );
}

fn collect_leaves(v: &Value, path: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, child) in m {
                collect_leaves(child, &format!("{path}/{k}"), out);
            }
        }
        Value::Array(_) => out.push(path.to_owned()), // 数组当一个叶子(整体编辑)
        _ => out.push(path.to_owned()),
    }
}

#[test]
fn entries_are_stably_ordered_by_group_then_rank() {
    // 界面按这个顺序画。顺序抖动 = 每次打开界面控件位置变
    let a: Vec<String> = entries().iter().map(|e| e.key.clone()).collect();
    let b: Vec<String> = entries().iter().map(|e| e.key.clone()).collect();
    assert_eq!(a, b);
    let groups: Vec<&'static str> = entries().iter().map(|e| e.group).collect();
    // 去相邻重复后不应再有重复:同一组的条目必须连在一起
    let mut runs = groups.clone();
    runs.dedup();
    let unique: std::collections::BTreeSet<&str> = runs.iter().copied().collect();
    assert_eq!(
        runs.len(),
        unique.len(),
        "同一组的条目必须连在一起: {groups:?}"
    );
}

#[test]
fn keys_are_unique() {
    let keys: Vec<String> = entries().iter().map(|e| e.key.clone()).collect();
    let set: std::collections::BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    assert_eq!(keys.len(), set.len(), "duplicate keys: {keys:?}");
}

#[test]
fn each_entry_has_what_a_control_needs() {
    for e in entries() {
        assert!(!e.label.is_empty(), "{} has no label", e.key);
        assert!(!e.help.is_empty(), "{} has no help text", e.key);
        assert!(!e.pointer.is_empty(), "{} has no pointer", e.key);
        assert!(
            matches!(
                e.kind,
                Kind::Bool
                    | Kind::Number { .. }
                    | Kind::Choice(_)
                    | Kind::Text
                    | Kind::List
                    | Kind::FileOnly
            ),
            "{} has unknown kind",
            e.key
        );
    }
}

#[test]
fn number_entries_declare_min_max_and_default_is_inside() {
    for e in entries() {
        if let Kind::Number { min, max, step: _ } = e.kind {
            assert!(min < max, "{}: min must be < max", e.key);
            let cfg = defaults();
            let json = serde_json::to_value(&cfg).expect("serialize");
            let v = json
                .pointer(&e.pointer)
                .expect("exists")
                .as_f64()
                .expect("number");
            assert!(
                v >= min && v <= max,
                "{} default {v} outside [{min},{max}]",
                e.key
            );
        }
    }
}

#[test]
fn choice_entries_declare_the_valid_values_and_default_is_one() {
    for e in entries() {
        if let Kind::Choice(opts) = &e.kind {
            assert!(opts.len() >= 2, "{} choice needs at least 2 options", e.key);
            let cfg = defaults();
            let json = serde_json::to_value(&cfg).expect("serialize");
            let v = json
                .pointer(&e.pointer)
                .expect("exists")
                .as_str()
                .expect("string")
                .to_owned();
            assert!(
                opts.iter().any(|o| o.value == v),
                "{} default {v:?} not in choices {opts:?}",
                e.key
            );
        }
    }
}

#[test]
fn control_for_maps_kind_to_widget() {
    let bool_entry = Entry::new("x.y", "gateway", "bool", "", Kind::Bool);
    assert_eq!(control_for(&bool_entry), "toggle");
    let num = Entry::new(
        "x.n",
        "gateway",
        "num",
        "",
        Kind::Number {
            min: 0.0,
            max: 10.0,
            step: 1.0,
        },
    );
    assert_eq!(control_for(&num), "number");
    let choice = Entry::new(
        "x.c",
        "gateway",
        "choice",
        "",
        Kind::Choice(vec![tcn_gateway::registry::ChoiceOpt {
            value: "a".into(),
            label: "A".into(),
        }]),
    );
    assert_eq!(control_for(&choice), "select");
    let text = Entry::new("x.t", "gateway", "text", "", Kind::Text);
    assert_eq!(control_for(&text), "text");
}

#[test]
fn secret_entries_are_marked() {
    // api_key 这类在界面上必须是密码框,且 /config 下发时要打码 —— 靠这个标志
    let es = entries();
    let secrets: Vec<&str> = es
        .iter()
        .filter(|e| e.secret)
        .map(|e| e.key.as_str())
        .collect();
    assert!(
        secrets.contains(&"translator.api_key"),
        "api_key must be marked secret: {secrets:?}"
    );
    assert!(
        secrets.contains(&"translator.fallback.api_key"),
        "fallback api_key must be marked secret"
    );
    let non: Vec<&str> = es
        .iter()
        .filter(|e| !e.secret)
        .map(|e| e.key.as_str())
        .collect();
    assert!(
        non.contains(&"policy.min_chars"),
        "ordinary keys must not be secret"
    );
}

#[test]
fn groups_have_labels() {
    // 左侧导航按组画,每组要有人话名字
    for e in entries() {
        let g = tcn_gateway::registry::group_label(e.group);
        assert!(
            !g.is_empty() && g != e.group,
            "group {} has no label",
            e.group
        );
    }
}

#[test]
fn defaults_roundtrip_through_registry() {
    // 界面改了值写回 → 再读 → 必须相等
    let cfg = defaults();
    let s = serde_json::to_string(&cfg).expect("ser");
    let back: Config = serde_json::from_str(&s).expect("de");
    assert_eq!(
        serde_json::to_value(&cfg).unwrap(),
        serde_json::to_value(&back).unwrap()
    );
}

#[test]
fn dsh_form_is_a_display_choice_right_after_max_chars() {
    let es = entries();
    let keys: Vec<&str> = es.iter().map(|e| e.key.as_str()).collect();
    let i = keys
        .iter()
        .position(|k| *k == "display.dsh_form")
        .expect("注册表里有 display.dsh_form");
    assert_eq!(
        keys[i - 1],
        "display.max_chars",
        "挨着 /display/max_chars: {keys:?}"
    );
    let e = &es[i];
    assert_eq!(e.pointer, "/display/dsh_form");
    assert_eq!(e.group, "display");
    let Kind::Choice(opts) = &e.kind else {
        panic!("dsh_form 是字符串枚举,不是 {:?}", e.kind)
    };
    let values: Vec<&str> = opts.iter().map(|o| o.value.as_str()).collect();
    assert_eq!(values, ["card", "button", "both", "off"]);
    assert!(
        e.help.contains("dsh"),
        "help 要说明只对 dsh 生效: {}",
        e.help
    );
}
