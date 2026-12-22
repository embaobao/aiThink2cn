//! 遮罩层的黄金测试:21 个 mask 样例 + 37 个 skip 样例,期望值来自上游 agy-powertools 实测。
//!
//! 这组 fixture 是「移植没走样」的唯一证据:期望值来自 WhiteBr1ck/agy-powertools 上游的遮罩实现
//! (0.1.0 的 Python 版对照上游 58/58 后固定下来),Rust 版必须逐字节一致。改遮罩逻辑前先看这里红在哪一行。

use std::fs;

fn fixtures() -> Vec<serde_json::Value> {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/mask-golden.jsonl"
    ))
    .expect("fixtures/mask-golden.jsonl");
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("每行都是合法 JSON"))
        .collect()
}

#[test]
fn mask_matches_upstream_golden() {
    let rows = fixtures();
    let mut checked = 0;
    let mut mismatches: Vec<String> = vec![];
    for (i, row) in rows.iter().enumerate() {
        if row["op"] != "mask" {
            continue;
        }
        checked += 1;
        let text = row["text"].as_str().expect("text");
        let want_masked = row["masked"].as_str().expect("masked");
        let want_tokens: Vec<(usize, String)> = row["tokens"]
            .as_array()
            .expect("tokens 数组")
            .iter()
            .map(|t| {
                (
                    t[0].as_u64().expect("序号") as usize,
                    t[1].as_str().expect("原文").to_owned(),
                )
            })
            .collect();

        let (got_masked, got_tokens) = tcn_gateway::mask(text, false);
        // 遮罩后只允许出现原文里已有的编号占位符,所以编号可能不同 —— 但 token 集合和遮罩形状必须一致
        if got_tokens != want_tokens || got_masked != want_masked {
            mismatches.push(format!(
                "  #{} text={text:?}\n    want masked={want_masked:?}\n     got masked={got_masked:?}\n    want tokens={want_tokens:?}\n     got tokens={got_tokens:?}",
                i + 1
            ));
        }
    }
    assert_eq!(checked, 21, "fixture 里应有 21 个 mask 样例");
    assert!(
        mismatches.is_empty(),
        "{} / {checked} 个 mask 样例与上游不一致:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

#[test]
fn should_skip_matches_upstream_golden() {
    let rows = fixtures();
    let mut checked = 0;
    let mut mismatches: Vec<String> = vec![];
    for (i, row) in rows.iter().enumerate() {
        if row["op"] != "skip" {
            continue;
        }
        checked += 1;
        let text = row["text"].as_str().expect("text");
        let target = row["target"].as_str().unwrap_or("zh-CN");
        let want = row["skip"].as_bool().expect("skip");
        // 黄金样例来自上游的整块遮罩模式(translate_code 关)
        let got = tcn_gateway::should_skip(text, target, false);
        if got != want {
            mismatches.push(format!(
                "  #{} text={text:?} target={target} want={want} got={got}",
                i + 1
            ));
        }
    }
    assert_eq!(checked, 37, "fixture 里应有 37 个 skip 样例");
    assert!(
        mismatches.is_empty(),
        "{} / {checked} 个 skip 样例与上游不一致:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

#[test]
fn mask_unmask_roundtrip_on_every_fixture() {
    // 遮罩再还原必须逐字还原 —— 这是「译文里的代码/路径/链接不会被机翻破坏」的保证
    for (i, row) in fixtures().iter().enumerate() {
        if row["op"] != "mask" {
            continue;
        }
        let text = row["text"].as_str().expect("text");
        let (masked, tokens) = tcn_gateway::mask(text, false);
        let (restored, intact) = tcn_gateway::unmask(&masked, &tokens);
        assert_eq!(
            (restored.as_str(), intact),
            (text, true),
            "样例 #{} 往返不一致",
            i + 1
        );
    }
}

#[test]
fn unmask_detects_lost_placeholder() {
    // 机翻吃掉一个占位符 → 完整性标志必须是 false(内核据此丢弃这次译文,不缓存)
    let text = "See https://example.com/x for details about the migration path.";
    let (masked, tokens) = tcn_gateway::mask(text, false);
    let dropped = masked.replace("{{0}}", "");
    let (_, intact) = tcn_gateway::unmask(&dropped, &tokens);
    assert!(!intact, "丢了一个占位符,intact 必须是 false");
}

#[test]
fn unmask_tolerates_mt_mangling() {
    // 机翻常见的小动作:占位符里加空格、花括号变全角、数字变全角 —— 都要能还原
    let text = "Run `npm ci` then open packages/omp-bilingual/index.ts:12 to continue.";
    let (masked, tokens) = tcn_gateway::mask(text, false);
    let mangled = masked
        .replace("{{0}}", "{{ 0 }}")
        .replace("{{1}}", "｛｛1｝｝")
        .replace("{{2}}", "{｛２｝}");
    let (restored, intact) = tcn_gateway::unmask(&mangled, &tokens);
    assert!(intact, "被机翻加工过的占位符仍应视为完整");
    assert_eq!(restored, text);
}

#[test]
fn translate_code_on_masks_the_fence_line_by_line() {
    let src = "```bash\n# Verify the build before you commit anything.\nbsc-proxy --selfcheck   # keep_me_intact\n```";
    let (masked, tokens) = tcn_gateway::mask(src, true);
    assert_eq!(
        masked, "{{0}}\n{{1}} Verify the build before you commit anything.\n{{2}}\n{{3}}",
        "开 / 关围栏行、代码行各一个占位符;注释行只遮住 # 前缀"
    );
    assert_eq!(
        tokens,
        vec![
            (0, "```bash".to_string()),
            (1, "#".to_string()),
            (2, "bsc-proxy --selfcheck   # keep_me_intact".to_string()),
            (3, "```".to_string()),
        ]
    );
    let (restored, intact) = tcn_gateway::unmask(&masked, &tokens);
    assert_eq!(
        (restored.as_str(), intact),
        (src, true),
        "按行遮罩也能逐字还原"
    );
}

#[test]
fn should_skip_follows_the_translate_code_switch_for_fenced_comments() {
    // 只含注释行的代码块:整块遮罩时注释一起被「保护」掉,一个字母都不剩 → 当成纯代码跳过;
    // 按行遮罩时注释行的字母留着 → 不跳过
    let src = "```bash\n# Verify the build before you commit anything.\n```";
    assert!(
        tcn_gateway::should_skip(src, "zh-CN", false),
        "translate_code=false:纯代码"
    );
    assert!(
        !tcn_gateway::should_skip(src, "zh-CN", true),
        "translate_code=true:注释可译"
    );
}
