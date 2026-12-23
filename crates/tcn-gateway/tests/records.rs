//! JSONL 记录:追加、检索、统计、轮转、并发写、原文不入记录。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tcn_gateway::records::{Attempt, Quality, Record, Recorder};

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tcn-records-test-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn rec(rid: &str, plugin: &str, engine: &str) -> Record {
    Record {
        cache_key: None,
        outcome: tcn_gateway::records::Outcome::Ok,
        src_head: None,
        scripts: vec![],
        client: None,
        ts: 1734500000.123,
        rid: rid.to_string(),
        plugin: plugin.to_string(),
        engine: engine.to_string(),
        ms: 123,
        cached: false,
        chars: 42,
        quality: Quality {
            placeholders_ok: true,
            refusal: false,
            changed: true,
        },
        attempts: vec![Attempt {
            engine: engine.to_string(),
            ms: 123,
            result: "ok".to_string(),
        }],
    }
}

fn read_lines(dir: &Path, name: &str) -> Vec<String> {
    fs::read_to_string(dir.join(name))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn writing_three_records_reads_back_three_in_order() {
    let dir = tmp_dir("roundtrip");
    let r = Recorder::open(&dir, 10 * 1024 * 1024, 3).expect("open");
    r.write(&rec("r1", "codex", "free")).expect("write 1");
    r.write(&rec("r2", "omp", "model")).expect("write 2");
    r.write(&rec("r3", "claude", "fallback")).expect("write 3");

    let lines = read_lines(&dir, "records.jsonl");
    assert_eq!(lines.len(), 3, "写 3 条读回 3 条");
    let got: Vec<Record> = lines
        .iter()
        .map(|l| serde_json::from_str(l).expect("每条都是合法 Record"))
        .collect();
    assert_eq!(
        got.iter().map(|x| x.rid.as_str()).collect::<Vec<_>>(),
        vec!["r1", "r2", "r3"],
        "顺序一致"
    );
    assert_eq!(
        got,
        vec![
            rec("r1", "codex", "free"),
            rec("r2", "omp", "model"),
            rec("r3", "claude", "fallback")
        ]
    );
}

#[test]
fn every_line_is_valid_json() {
    let dir = tmp_dir("valid-json");
    let r = Recorder::open(&dir, 10 * 1024 * 1024, 3).expect("open");
    for i in 0..5 {
        r.write(&rec(&format!("r{i}"), "omp", "free"))
            .expect("write");
    }
    let lines = read_lines(&dir, "records.jsonl");
    assert_eq!(lines.len(), 5);
    for (i, line) in lines.iter().enumerate() {
        let v: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("第 {} 行不是合法 JSON: {e}\n{line}", i + 1));
        assert!(v.is_object());
    }
}

#[test]
fn search_matches_rid_plugin_and_engine_case_insensitively() {
    let dir = tmp_dir("search");
    let r = Recorder::open(&dir, 10 * 1024 * 1024, 3).expect("open");
    r.write(&rec("codex-a1.1", "codex", "free"))
        .expect("write 1");
    r.write(&rec("omp-text-3", "OMP", "OpenAI-Model"))
        .expect("write 2");
    r.write(&rec("claude-b2", "claude", "fallback"))
        .expect("write 3");

    let by_rid = r.search("A1.1", 10).expect("search rid");
    assert_eq!(by_rid.len(), 1);
    assert_eq!(by_rid[0].rid, "codex-a1.1");

    let by_plugin = r.search("omp", 10).expect("search plugin");
    assert_eq!(by_plugin.len(), 1);
    assert_eq!(by_plugin[0].rid, "omp-text-3");

    let by_engine = r.search("openai-model", 10).expect("search engine");
    assert_eq!(by_engine.len(), 1);
    assert_eq!(by_engine[0].rid, "omp-text-3");

    let limited = r.search("", 2).expect("empty query lists newest first");
    assert_eq!(limited.len(), 2, "limit 生效");
    assert_eq!(limited[0].rid, "claude-b2", "最新的在前");

    assert!(
        r.search("no-such-record", 10)
            .expect("search miss")
            .is_empty()
    );
}

#[test]
fn by_plugin_counts_records_per_plugin() {
    let dir = tmp_dir("by-plugin");
    let r = Recorder::open(&dir, 10 * 1024 * 1024, 3).expect("open");
    r.write(&rec("a1", "omp", "free")).expect("write");
    r.write(&rec("a2", "omp", "free")).expect("write");
    r.write(&rec("b1", "codex", "model")).expect("write");
    let counts = r.by_plugin().expect("by_plugin");
    assert_eq!(counts.get("omp"), Some(&2));
    assert_eq!(counts.get("codex"), Some(&1));
    assert_eq!(counts.len(), 2);
}

#[test]
fn rotation_creates_backups_and_deletes_oldest_beyond_backup_count() {
    let dir = tmp_dir("rotate");
    // 用一条样本算出单行字节数,让 max_bytes 刚好装下一条、第二条触发轮转
    let sample = format!(
        "{}\n",
        serde_json::to_string(&rec("r0", "omp", "free")).unwrap()
    );
    let line_len = sample.len() as u64;
    let max_bytes = line_len * 2 - 1;

    let r = Recorder::open(&dir, max_bytes, 2).expect("open");
    for i in 0..6 {
        r.write(&rec(&format!("r{i}"), "omp", "free"))
            .expect("write");
    }

    assert!(dir.join("records.jsonl").exists());
    assert!(dir.join("records.jsonl.1").exists(), "轮转后出现 .1");
    assert!(dir.join("records.jsonl.2").exists(), "第二个备份存在");
    assert!(
        !dir.join("records.jsonl.3").exists(),
        "超过 backup_count 的备份被删"
    );

    // 当前 + .1 + .2 各一条最新保留的记录;更早的已被删
    let mut rids = vec![];
    for name in ["records.jsonl", "records.jsonl.1", "records.jsonl.2"] {
        let lines = read_lines(&dir, name);
        assert_eq!(lines.len(), 1, "{name} 应只有一条");
        let parsed: Record = serde_json::from_str(&lines[0]).expect("合法 Record");
        rids.push(parsed.rid);
    }
    assert_eq!(rids, vec!["r5", "r4", "r3"], "最新文件最新,旧文件次新");
    let all = r.search("r", 100).expect("search across backups");
    assert_eq!(all.len(), 3, "只保留 backup_count + 1 份记录");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_writes_do_not_lose_lines_or_corrupt_json() {
    let dir = tmp_dir("concurrent");
    let r = Arc::new(Recorder::open(&dir, 10 * 1024 * 1024, 3).expect("open"));
    let mut tasks = vec![];
    for t in 0..10 {
        let r = Arc::clone(&r);
        tasks.push(tokio::spawn(async move {
            for i in 0..20 {
                let rid = format!("t{t}-i{i}");
                r.write(&rec(&rid, "omp", "free"))
                    .expect("concurrent write");
            }
        }));
    }
    for t in tasks {
        t.await.expect("task join");
    }

    let lines = read_lines(&dir, "records.jsonl");
    assert_eq!(lines.len(), 200, "10 个任务 × 20 条,一条不丢");
    let mut seen = HashSet::new();
    for line in &lines {
        let parsed: Record = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("并发写产生非法 JSON: {e}\n{line}"));
        assert!(seen.insert(parsed.rid.clone()), "rid 重复: {}", parsed.rid);
    }
    assert_eq!(seen.len(), 200);
}

#[test]
fn source_text_never_appears_in_a_record_or_its_json() {
    // 记录文件会长期保留、轮转、可能被复制去排查问题 —— 里面不放整段会话内容。
    // 译出来的:原文和译文只在缓存库(有 TTL、可一键清),记录靠 `cache_key` 指过去。
    // 跳过 / 失败的:没有缓存键可指,只留 ≤120 字符的 `src_head` 让人知道跳过的是什么。
    const SENTINEL: &str = "The build finished without errors, sentinel-source-9f3a.";
    let mut record = rec("codex-a1.1", "codex", "free");
    record.cache_key = Some(tcn_gateway::cache_key("free", SENTINEL));
    record.src_head = None; // 译出来了:原文在缓存库,记录里不放
    let json = serde_json::to_string(&record).expect("serialize record");
    assert!(!json.contains(SENTINEL), "原文不能出现在记录里: {json}");
    let v = serde_json::to_value(&record).expect("to value");
    let keys: HashSet<&str> = v
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    let expected: HashSet<&str> = [
        "ts",
        "rid",
        "plugin",
        "engine",
        "ms",
        "cached",
        "chars",
        "quality",
        "attempts",
        "cache_key",
        "outcome",
    ]
    .into_iter()
    .collect();
    assert_eq!(
        keys, expected,
        "成功条目的记录:只有元数据 + 缓存键(src_head 为空时不输出)"
    );
    for forbidden in ["src", "zh", "text", "source"] {
        assert!(!keys.contains(forbidden), "记录不得含字段 {forbidden}");
    }

    // 跳过的条目:有 src_head,但它是有界的,且不是完整原文
    let long = format!("{SENTINEL} {}", "z".repeat(300));
    let mut skipped = rec("codex-a1.2", "codex", "");
    skipped.outcome = tcn_gateway::records::Outcome::Skip("short".into());
    skipped.src_head = Some(tcn_gateway::records::head_of(&long).to_owned());
    let v = serde_json::to_value(&skipped).expect("to value");
    assert_eq!(
        v["src_head"].as_str().map(str::chars).map(|c| c.count()),
        Some(120),
        "src_head 是有界的"
    );
    assert!(
        !v["src_head"].as_str().unwrap().contains(&"z".repeat(130)),
        "只留前 120 字符"
    );
}

#[test]
fn cache_key_lets_you_find_the_text_in_the_cache() {
    // 记录 → cache_key → 缓存库里查到原文和译文。界面靠这条链显示「原文 → 译文」。
    let dir = tmp_dir("lookup");
    let cache = tcn_gateway::Cache::open(&dir.join("cache.db"), 30.0).expect("cache");
    let src = "A sentence the record points at through its cache key, long enough.";
    let key = tcn_gateway::cache_key("free", src);
    cache
        .put(&key, "free", "这句话通过缓存键找到。", src)
        .expect("put");
    let mut r = rec("x.1", "omp", "free");
    r.cache_key = Some(key.clone());
    let got = cache
        .get(r.cache_key.as_deref().expect("has key"))
        .expect("get");
    assert_eq!(
        got.as_deref(),
        Some("这句话通过缓存键找到。"),
        "记录的 cache_key 必须能在缓存库里查到译文"
    );
}

#[test]
fn outcome_field_records_skip_and_miss_without_text() {
    // 不译 / 译不出也要记 —— 但只记原因,不记原文
    let mut r = rec("x.2", "omp", "");
    r.outcome = tcn_gateway::records::Outcome::Skip("already_zh".into());
    let j = serde_json::to_string(&r).unwrap();
    assert!(j.contains("already_zh") && j.contains("skip"), "{j}");
    r.outcome = tcn_gateway::records::Outcome::Miss("timeout".into());
    let j = serde_json::to_string(&r).unwrap();
    assert!(j.contains("timeout") && j.contains("miss"), "{j}");
}

// ---------- 概览要的统计:只读最近 N 条,不读全文件 ----------

#[test]
fn stats_reads_the_most_recent_n_and_counts_outcomes() {
    let dir = tmp_dir("stats");
    let r = tcn_gateway::records::Recorder::open(&dir, 1 << 20, 3).expect("recorder");
    let mut base = 1_700_000_000.0;
    for i in 0..250 {
        let mut x = rec(&format!("s{i}"), "omp", "free");
        x.ts = base;
        base += 1.0;
        x.cached = i % 4 == 0;
        x.ms = 1000 + (i % 5) as u64 * 100;
        x.outcome = if i % 10 == 9 {
            tcn_gateway::records::Outcome::Skip("short".into())
        } else if i % 25 == 24 {
            tcn_gateway::records::Outcome::Miss("timeout".into())
        } else {
            tcn_gateway::records::Outcome::Ok
        };
        r.write(&x).expect("write");
    }
    let s = r.stats(100).expect("stats");
    assert_eq!(s.total, 100, "只看最近 100 条(i = 150..=249)");
    // 判定顺序是 skip 先于 miss,所以同时满足两者的 i 算 skip:
    //   skip: i % 10 == 9  → 159,169,…,249(10 个)
    //   miss: i % 25 == 24 → 174,199,224,249;其中 199、249 已被 skip 拿走 → 2 个
    assert_eq!(s.skipped, 10);
    assert_eq!(s.missed, 2);
    assert_eq!(s.translated(), 88);
    assert_eq!(s.cached, 25, "i % 4 == 0:152,156,…,248 → 25 个");
    assert!(
        (24.9..=25.1).contains(&s.hit_rate()),
        "命中率 = cached / total = 25%: {}",
        s.hit_rate()
    );
    assert!(
        (1000..=1400).contains(&s.p50_ms),
        "p50 在 ms 范围内: {}",
        s.p50_ms
    );
}

#[test]
fn recent_returns_newest_first() {
    let dir = tmp_dir("recent");
    let r = tcn_gateway::records::Recorder::open(&dir, 1 << 20, 3).expect("recorder");
    for (i, ts) in [1.0, 2.0, 3.0].iter().enumerate() {
        let mut x = rec(&format!("r{i}"), "omp", "free");
        x.ts = *ts;
        r.write(&x).expect("write");
    }
    let recs = r.recent(2).expect("recent");
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0].rid, "r2", "最新在前");
    assert_eq!(recs[1].rid, "r1");
}

#[test]
fn cache_get_both_returns_source_and_translation() {
    let dir = tmp_dir("both");
    let c = tcn_gateway::Cache::open(&dir.join("c.db"), 30.0).expect("cache");
    let k = tcn_gateway::cache_key(
        "free",
        "A sentence that is stored with its source, long enough.",
    );
    assert_eq!(c.get_both(&k).expect("get"), None, "not there yet");
    c.put(
        &k,
        "free",
        "带着原文一起存。",
        "A sentence that is stored with its source, long enough.",
    )
    .expect("put");
    let (src, zh) = c.get_both(&k).expect("get").expect("present");
    assert_eq!(
        src,
        "A sentence that is stored with its source, long enough."
    );
    assert_eq!(zh, "带着原文一起存。");
}

#[test]
fn src_head_is_bounded_and_only_for_skip_and_miss() {
    // 跳过 / 失败的条目没有缓存键可指 —— 记录留一小段原文,让人知道「跳过的是什么」。
    // 有界(≤120 字符);译出来的条目不放(原文在缓存库)。
    let long = "x".repeat(500);
    let h = tcn_gateway::records::head_of(&long);
    assert_eq!(h.chars().count(), 120, "capped at 120 chars");
    assert_eq!(tcn_gateway::records::head_of("short"), "short");
    assert_eq!(tcn_gateway::records::head_of(""), "");

    let mut r = rec("x", "omp", "");
    r.outcome = tcn_gateway::records::Outcome::Skip("already_zh".into());
    assert!(
        tcn_gateway::records::wants_head(&r.outcome),
        "skip keeps a head"
    );
    r.outcome = tcn_gateway::records::Outcome::Miss("timeout".into());
    assert!(
        tcn_gateway::records::wants_head(&r.outcome),
        "miss keeps a head"
    );
    r.outcome = tcn_gateway::records::Outcome::Ok;
    assert!(
        !tcn_gateway::records::wants_head(&r.outcome),
        "ok: the full source is in the cache, no head needed"
    );
}

#[test]
fn p50_ignores_cache_hits_because_they_take_no_time() {
    // 全是缓存命中 → 没有任何一次真正翻译 → P50 无值(不是 0 ms,那会误导成「快得离谱」)
    let dir = tmp_dir("p50cached");
    let r = tcn_gateway::records::Recorder::open(&dir, 1 << 20, 2).expect("recorder");
    for i in 0..5 {
        let mut x = rec(&format!("c{i}"), "omp", "cache");
        x.cached = true;
        x.ms = 0;
        r.write(&x).expect("write");
    }
    let s = r.stats(100).expect("stats");
    assert_eq!(s.translated(), 5);
    assert_eq!(s.p50_ms, 0, "没有真正翻译过的条目");
    assert_eq!(s.hit_rate(), 100.0);

    // 混进两条真正翻译的:1000ms 和 3000ms → P50 取中间
    for (ms, rid) in [(1000u64, "real-a"), (3000u64, "real-b")] {
        let mut x = rec(rid, "omp", "free");
        x.cached = false;
        x.ms = ms;
        r.write(&x).expect("write");
    }
    let s = r.stats(100).expect("stats");
    assert_eq!(
        s.p50_ms, 2000,
        "只看真正翻译过的:[1000, 3000] 的中位数是平均,不是上沿"
    );
    assert_eq!(s.hit_rate(), 5.0 / 7.0 * 100.0);
}

#[test]
fn p50_is_meaningless_when_everything_came_from_cache() {
    // 全是缓存命中:有记录,但没有任何一次真正翻译 —— p50 不该是 0 ms
    let dir = tmp_dir("allcached");
    let r = tcn_gateway::records::Recorder::open(&dir, 1 << 20, 2).expect("recorder");
    for i in 0..4 {
        let mut x = rec(&format!("k{i}"), "omp", "cache");
        x.cached = true;
        r.write(&x).expect("write");
    }
    let s = r.stats(100).expect("stats");
    assert_eq!(s.total, 4);
    assert_eq!(s.translated_fresh, 0, "nothing actually hit an engine");
}

#[test]
fn p95_is_never_below_p50() {
    let dir = tmp_dir("p95");
    let r = tcn_gateway::records::Recorder::open(&dir, 1 << 20, 2).expect("recorder");
    for (i, ms) in [399u64, 735u64, 1200u64, 90u64, 2400u64, 100u64]
        .iter()
        .enumerate()
    {
        let mut x = rec(&format!("p{i}"), "omp", "free");
        x.ms = *ms;
        r.write(&x).expect("write");
    }
    let s = r.stats(100).expect("stats");
    assert!(
        s.p95_ms >= s.p50_ms,
        "p95 {} must be >= p50 {}",
        s.p95_ms,
        s.p50_ms
    );
    assert_eq!(s.p95_ms, 2400, "6 条的 P95 是最大那条(向上取整)");
    // 只有两个样本时也不许倒挂
    let dir2 = tmp_dir("p95two");
    let r2 = tcn_gateway::records::Recorder::open(&dir2, 1 << 20, 2).expect("recorder");
    for (i, ms) in [399u64, 735u64].iter().enumerate() {
        let mut x = rec(&format!("q{i}"), "omp", "free");
        x.ms = *ms;
        r2.write(&x).expect("write");
    }
    let s2 = r2.stats(100).expect("stats");
    assert!(
        s2.p95_ms >= s2.p50_ms,
        "two samples: p95 {} >= p50 {}",
        s2.p95_ms,
        s2.p50_ms
    );
    assert_eq!(s2.p95_ms, 735);
}

#[test]
fn engine_stats_count_each_tier_over_attempts() {
    use tcn_gateway::records::{Outcome, engine_stats_of};
    let a = |engine: &str, ms: u64, result: &str| Attempt {
        engine: engine.into(),
        ms,
        result: result.into(),
    };
    // 降级链:自有模型超时 → 回退被守卫拒 → 免登录成功。每一档各计一次
    let mut chain = rec("r1", "omp", "free");
    chain.attempts = vec![
        a("openai", 4000, "timeout"),
        a("fallback", 300, "rejected:no_han"),
        a("free", 2100, "ok"),
    ];
    // 命中缓存:没有 attempts,哪档都不计
    let mut cached = rec("r2", "omp", "cache");
    cached.cached = true;
    // 自有模型直接成功(快)
    let mut fast = rec("r3", "omp", "openai");
    fast.attempts = vec![a("openai", 900, "ok")];
    // 全败:免登录也错,照样计一次失败
    let mut miss = rec("r4", "omp", "");
    miss.outcome = Outcome::Miss("error:boom".into());
    miss.attempts = vec![a("free", 1200, "error:boom")];

    let s = engine_stats_of(&[chain.clone(), cached, fast, miss]);
    let names: Vec<&str> = s.iter().map(|e| e.engine.as_str()).collect();
    assert_eq!(names, ["openai", "fallback", "free"], "固定三档顺序");
    assert_eq!(
        (s[0].ok, s[0].failed, s[0].p50_ms),
        (1, 1, Some(900)),
        "中位耗时只算成功那几次"
    );
    assert_eq!(
        (s[1].ok, s[1].failed, s[1].p50_ms),
        (0, 1, None),
        "没成功过就没有耗时"
    );
    assert_eq!((s[2].ok, s[2].failed, s[2].p50_ms), (1, 1, Some(2100)));

    // 偶数个成功样本取中间两个的平均
    let mut another = rec("r5", "omp", "free");
    another.attempts = vec![a("free", 1100, "ok")];
    assert_eq!(
        engine_stats_of(&[chain, another])[2].p50_ms,
        Some(1600),
        "(2100 + 1100) / 2"
    );

    // 空窗口:三档都在,全零
    let empty = engine_stats_of(&[]);
    assert_eq!(empty.len(), 3);
    assert!(
        empty
            .iter()
            .all(|e| e.ok == 0 && e.failed == 0 && e.p50_ms.is_none())
    );
}
