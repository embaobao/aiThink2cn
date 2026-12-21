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
        ts: 1734500000.123,
        rid: rid.to_string(),
        plugin: plugin.to_string(),
        engine: engine.to_string(),
        ms: 123,
        cached: false,
        chars: 42,
        quality: Quality { placeholders_ok: true, refusal: false, changed: true },
        attempts: vec![Attempt { engine: engine.to_string(), ms: 123, result: "ok".to_string() }],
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
    let got: Vec<Record> = lines.iter().map(|l| serde_json::from_str(l).expect("每条都是合法 Record")).collect();
    assert_eq!(got.iter().map(|x| x.rid.as_str()).collect::<Vec<_>>(), vec!["r1", "r2", "r3"], "顺序一致");
    assert_eq!(got, vec![rec("r1", "codex", "free"), rec("r2", "omp", "model"), rec("r3", "claude", "fallback")]);
}

#[test]
fn every_line_is_valid_json() {
    let dir = tmp_dir("valid-json");
    let r = Recorder::open(&dir, 10 * 1024 * 1024, 3).expect("open");
    for i in 0..5 {
        r.write(&rec(&format!("r{i}"), "omp", "free")).expect("write");
    }
    let lines = read_lines(&dir, "records.jsonl");
    assert_eq!(lines.len(), 5);
    for (i, line) in lines.iter().enumerate() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("第 {} 行不是合法 JSON: {e}\n{line}", i + 1));
        assert!(v.is_object());
    }
}

#[test]
fn search_matches_rid_plugin_and_engine_case_insensitively() {
    let dir = tmp_dir("search");
    let r = Recorder::open(&dir, 10 * 1024 * 1024, 3).expect("open");
    r.write(&rec("codex-a1.1", "codex", "free")).expect("write 1");
    r.write(&rec("omp-text-3", "OMP", "OpenAI-Model")).expect("write 2");
    r.write(&rec("claude-b2", "claude", "fallback")).expect("write 3");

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

    assert!(r.search("no-such-record", 10).expect("search miss").is_empty());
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
    let sample = format!("{}\n", serde_json::to_string(&rec("r0", "omp", "free")).unwrap());
    let line_len = sample.len() as u64;
    let max_bytes = line_len * 2 - 1;

    let r = Recorder::open(&dir, max_bytes, 2).expect("open");
    for i in 0..6 {
        r.write(&rec(&format!("r{i}"), "omp", "free")).expect("write");
    }

    assert!(dir.join("records.jsonl").exists());
    assert!(dir.join("records.jsonl.1").exists(), "轮转后出现 .1");
    assert!(dir.join("records.jsonl.2").exists(), "第二个备份存在");
    assert!(!dir.join("records.jsonl.3").exists(), "超过 backup_count 的备份被删");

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
                r.write(&rec(&rid, "omp", "free")).expect("concurrent write");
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
        let parsed: Record = serde_json::from_str(line).unwrap_or_else(|e| panic!("并发写产生非法 JSON: {e}\n{line}"));
        assert!(seen.insert(parsed.rid.clone()), "rid 重复: {}", parsed.rid);
    }
    assert_eq!(seen.len(), 200);
}

#[test]
fn source_text_never_appears_in_a_record_or_its_json() {
    // 哨兵模拟「原文」:Record 里没有任何字段能承载它,序列化后必须查不到
    const SENTINEL: &str = "The build finished without errors, sentinel-source-9f3a.";
    let record = rec("codex-a1.1", "codex", "free");
    let json = serde_json::to_string(&record).expect("serialize record");
    assert!(!json.contains(SENTINEL), "原文不能出现在记录里: {json}");
    let v = serde_json::to_value(&record).expect("to value");
    let keys: HashSet<&str> = v.as_object().expect("object").keys().map(String::as_str).collect();
    let expected: HashSet<&str> = [
        "ts", "rid", "plugin", "engine", "ms", "cached", "chars", "quality", "attempts",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected, "记录字段只有元数据,没有 src / zh / text");
    for forbidden in ["src", "zh", "text", "source"] {
        assert!(!keys.contains(forbidden), "记录不得含字段 {forbidden}");
    }
}
