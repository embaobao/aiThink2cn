//! JSON5 配置:默认值、缺键补齐、坏配置的容错、校验规则。
//!
//! 每条测试只守一条契约;配置坏了服务不能停 —— `load` 只对语法错误报 Err,
//! 非法枚举退回默认值,数值越界留给 `validate` 报告。

use std::fs;
use std::path::PathBuf;

use tcn_gateway::config::{Config, ConfigError, DshForm, Mode, Style, defaults, load, validate};

fn tmp_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tcn-config-test-{}-{}", std::process::id(), tag));
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("config.json5");
    let _ = fs::remove_file(&path);
    path
}

fn write_cfg(tag: &str, body: &str) -> PathBuf {
    let path = tmp_path(tag);
    fs::write(&path, body).expect("write config");
    path
}

#[test]
fn missing_file_loads_all_defaults_without_error() {
    let path = tmp_path("missing");
    assert!(!path.exists());
    let cfg = load(&path).expect("文件不存在不是错误");
    assert_eq!(cfg, defaults());
}

#[test]
fn json5_comments_trailing_commas_and_unquoted_keys_are_accepted() {
    let path = write_cfg(
        "json5-syntax",
        r#"{
            // 网关监听地址
            gateway: {
                host: '127.0.0.1',   /* 单引号也是 JSON5 */
                port: 19090,
            },
            policy: {
                min_chars: 9,       // 只改一个键,其余补默认
                // 尾逗号
            },
        }"#,
    );
    let cfg = load(&path).expect("合法 JSON5");
    assert_eq!(cfg.gateway.port, 19090);
    assert_eq!(cfg.policy.min_chars, 9);
    assert_eq!(
        cfg.policy.min_words,
        defaults().policy.min_words,
        "缺的键用默认值补"
    );
    assert_eq!(cfg.scheduler, defaults().scheduler, "整段缺省时用默认值");
}

#[test]
fn syntax_error_is_an_error_with_a_line_number() {
    let path = write_cfg(
        "syntax-error",
        "{\n  gateway: {\n    port: 18080,\n    host: \"127.0.0.1\"\n  \n",
    );
    let err = load(&path).expect_err("少一个大括号必须报错,不能静默用默认");
    let msg = err.to_string();
    assert!(msg.contains("line "), "错误信息要带行号: {msg}");
    match err {
        ConfigError::Parse { line, column, .. } => {
            assert!((1..=6).contains(&line), "行号要落在文件范围内: line {line}");
            assert!(column >= 1, "列号从一开始: column {column}");
            assert!(
                msg.contains(&format!("line {line}")),
                "Display 要带行号: {msg}"
            );
        }
        other => panic!("期望 Parse 错误,得到 {other:?}"),
    }
}

#[test]
fn invalid_enum_is_reported_by_validate_and_load_falls_back_to_default() {
    let path = write_cfg(
        "bad-enum",
        r#"{ display: { mode: "wat", style: "nope" }, policy: { min_chars: 7 } }"#,
    );
    // load 不 Err,坏枚举退回默认,其余合法键保留
    let cfg = load(&path).expect("坏枚举不能让 load 失败");
    assert_eq!(cfg.display.mode, defaults().display.mode);
    assert_eq!(cfg.display.style, defaults().display.style);
    assert_eq!(cfg.policy.min_chars, 7, "其它合法值照常生效");

    // 原始解析结果交给 validate:坏枚举逐个报警
    let raw: Config =
        json5::from_str(&fs::read_to_string(&path).expect("read")).expect("可解析为 Config");
    let problems = validate(&raw);
    assert_eq!(problems.len(), 2, "mode 和 style 各报一条: {problems:?}");
    assert!(
        problems.iter().any(|p| p.contains("display.mode")),
        "{problems:?}"
    );
    assert!(
        problems.iter().any(|p| p.contains("display.style")),
        "{problems:?}"
    );
}

#[test]
fn validate_reports_negative_zero_and_out_of_range_values() {
    let mut cfg = defaults();
    cfg.gateway.port = -1; // 负数
    cfg.scheduler.max_concurrency = 0; // 零
    cfg.scheduler.queue_max = 1_000_000; // 超范围
    cfg.translator.timeout_s = -0.5;
    cfg.display.max_chars = 0;
    cfg.records.max_bytes = -10;
    cfg.policy.min_chars = 0;
    cfg.policy.max_chars = 0;
    cfg.translator.cache_ttl_days = -1.0;
    cfg.translator.free_timeout_s = 0.0;
    cfg.records.level = "verbose".to_string();
    cfg.translator.cache_path = "  ".to_string();

    let problems = validate(&cfg);
    for field in [
        "gateway.port",
        "scheduler.max_concurrency",
        "scheduler.queue_max",
        "translator.timeout_s",
        "display.max_chars",
        "records.max_bytes",
        "policy.min_chars",
        "policy.max_chars",
        "translator.cache_ttl_days",
        "translator.free_timeout_s",
        "records.level",
        "translator.cache_path",
    ] {
        assert!(
            problems.iter().any(|p| p.contains(field)),
            "缺少对 {field} 的报错: {problems:?}"
        );
    }

    // 默认配置没有任何问题
    assert!(
        validate(&defaults()).is_empty(),
        "默认值必须全部合法: {:?}",
        validate(&defaults())
    );
}

#[test]
fn records_level_accepts_only_the_four_documented_values() {
    for level in ["debug", "info", "warning", "error"] {
        let mut cfg = defaults();
        cfg.records.level = level.to_string();
        assert!(
            validate(&cfg).is_empty(),
            "{level} 应合法: {:?}",
            validate(&cfg)
        );
    }
    let mut cfg = defaults();
    cfg.records.level = "trace".to_string();
    assert!(
        validate(&cfg).iter().any(|p| p.contains("records.level")),
        "未知级别要报"
    );
}

#[test]
fn unknown_keys_are_ignored() {
    let path = write_cfg(
        "extra-keys",
        r#"{
            gateway: { host: "127.0.0.1", port: 18080, future_flag: true },
            plugins: { omp: { timeout_s: 6 } },
            totally_new_section: [1, 2, 3],
            scheduler: { max_concurrency: 3, something_odd: "x" },
        }"#,
    );
    let cfg = load(&path).expect("多出的键照常加载");
    assert_eq!(cfg.gateway.port, 18080);
    assert_eq!(cfg.scheduler.max_concurrency, 3);
    assert!(validate(&cfg).is_empty());
}

#[test]
fn defaults_roundtrip_through_json5_equal_themselves() {
    // JSON 是 JSON5 的子集;再在头部加注释、尾部加尾逗号,确保走的是 JSON5 解析路径
    let json = serde_json::to_string_pretty(&defaults()).expect("serialize defaults");
    let text = format!("// 默认配置黄金对照\n{}\n", json.replace("}\n}", "},\n}"));
    let back: Config = json5::from_str(&text).expect("默认值必须能读回来");
    assert_eq!(back, defaults(), "读回来的默认配置必须和 defaults() 相等");
}

#[test]
fn enum_values_roundtrip_through_their_names() {
    let path = write_cfg(
        "enum-values",
        r#"{ display: { mode: "zh_only", style: "inline" } }"#,
    );
    let cfg = load(&path).expect("合法枚举");
    assert_eq!(cfg.display.mode, Mode::ZhOnly);
    assert_eq!(cfg.display.style, Style::Inline);
    let rendered = serde_json::to_value(&cfg).expect("serialize");
    assert_eq!(rendered["display"]["mode"], "zh_only");
    assert_eq!(rendered["display"]["style"], "inline");
}

#[test]
fn dsh_form_defaults_to_card_when_the_key_is_absent() {
    let path = write_cfg("dsh-form-default", r#"{ display: { style: "inline" } }"#);
    let cfg = load(&path).expect("缺 dsh_form 不是错误");
    assert_eq!(cfg.display.dsh_form, DshForm::Card);
    assert_eq!(defaults().display.dsh_form, DshForm::Card);
    assert!(validate(&cfg).is_empty(), "{:?}", validate(&cfg));
}

#[test]
fn dsh_form_roundtrips_through_all_four_values() {
    for (name, want) in [
        ("card", DshForm::Card),
        ("button", DshForm::Button),
        ("both", DshForm::Both),
        ("off", DshForm::Off),
    ] {
        let path = write_cfg(
            &format!("dsh-form-{name}"),
            &format!(r#"{{ display: {{ dsh_form: "{name}" }} }}"#),
        );
        let cfg = load(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(cfg.display.dsh_form, want, "{name}");
        assert!(validate(&cfg).is_empty(), "{name}: {:?}", validate(&cfg));
        let rendered = serde_json::to_value(&cfg).expect("serialize");
        assert_eq!(rendered["display"]["dsh_form"], name, "下发给插件的名字");
    }
}

#[test]
fn invalid_dsh_form_is_reported_by_validate_and_load_falls_back_to_default() {
    let path = write_cfg(
        "dsh-form-bad",
        r#"{ display: { dsh_form: "wat", translate_code: true } }"#,
    );
    let cfg = load(&path).expect("坏枚举不能让 load 失败");
    assert_eq!(cfg.display.dsh_form, DshForm::Card, "退回默认");
    assert!(cfg.display.translate_code, "其它合法值照常生效");

    let raw: Config =
        json5::from_str(&fs::read_to_string(&path).expect("read")).expect("可解析为 Config");
    let problems = validate(&raw);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("display.dsh_form") && p.contains("card | button | both | off")),
        "要指出键和合法值: {problems:?}"
    );
}
