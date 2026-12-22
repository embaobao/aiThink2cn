//! 缓存读写。键算法、过期判断、检索、清空 —— 每条都是独立可跑的断言。

use std::path::PathBuf;

use tcn_gateway::Cache;
use tcn_gateway::cache_key;

fn tmp_db(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tcn-cache-test-{}-{}", std::process::id(), tag));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("translate-cache.db")
}

#[test]
fn put_then_get_roundtrip() {
    let db = tmp_db("roundtrip");
    let c = Cache::open(&db, 30.0).expect("open");
    let k = cache_key("free", "A sentence long enough to be cached here.");
    assert_eq!(c.get(&k).expect("get"), None, "空缓存:查不到");
    c.put(
        &k,
        "free",
        "一句足够长、可以缓存的话。",
        "A sentence long enough to be cached here.",
    )
    .expect("put");
    assert_eq!(
        c.get(&k).expect("get").as_deref(),
        Some("一句足够长、可以缓存的话。")
    );
}

#[test]
fn legacy_schema_without_src_column_is_migrated_on_open() {
    // 0.1.0(Python 版网关)留下的库只有 key / model / zh / created 四列。打开时必须自动补上 src:
    // 否则每次写入都报「no column」并被路由层静默吞掉,缓存永远落不了盘
    let db = tmp_db("legacy");
    let text = "A legacy entry written by the old gateway version.";
    let k = cache_key("free", text);
    {
        let conn = rusqlite::Connection::open(&db).expect("open raw");
        conn.execute_batch(
            "CREATE TABLE cache (
                key     TEXT PRIMARY KEY,
                model   TEXT NOT NULL,
                zh      TEXT NOT NULL,
                created REAL NOT NULL
            );",
        )
        .expect("legacy schema");
        conn.execute(
            "INSERT INTO cache (key, model, zh, created) VALUES (?1, 'free', '旧条目的译文。', strftime('%s', 'now'))",
            [&k],
        )
        .expect("legacy row");
    }

    let c = Cache::open(&db, 30.0).expect("open legacy db");
    assert_eq!(
        c.get(&k).expect("get legacy row").as_deref(),
        Some("旧条目的译文。"),
        "旧行照常命中"
    );
    c.put(&k, "free", "迁移后写入的译文。", text)
        .expect("put after migration");
    assert_eq!(
        c.get(&k).expect("get after put").as_deref(),
        Some("迁移后写入的译文。"),
        "补上 src 之后写入落盘"
    );
    assert_eq!(
        c.get_both(&k).expect("both").map(|(src, _)| src),
        Some(text.to_string()),
        "新写入的条目带原文"
    );
}

#[test]
fn same_text_same_key_hits_across_instances() {
    // 关掉重开(模拟网关重启)仍然命中 —— 缓存是持久的,不是内存里的
    let db = tmp_db("reopen");
    let text = "The build finished and every single check passed cleanly.";
    let k = cache_key("free", text);
    {
        let c = Cache::open(&db, 30.0).expect("open");
        c.put(&k, "free", "构建完成,所有检查都通过了。", text)
            .expect("put");
    }
    let c2 = Cache::open(&db, 30.0).expect("reopen");
    assert_eq!(
        c2.get(&k).expect("get").as_deref(),
        Some("构建完成,所有检查都通过了。")
    );
}

#[test]
fn different_models_do_not_collide() {
    // 同一句话、不同模型 → 两条独立缓存
    let db = tmp_db("models");
    let c = Cache::open(&db, 30.0).expect("open");
    let text = "Translate this sentence with two different engines please.";
    let kf = cache_key("free", text);
    let kq = cache_key("qwen", text);
    c.put(&kf, "free", "免登录译文。", text).expect("put");
    c.put(&kq, "qwen", "模型译文。", text).expect("put");
    assert_eq!(c.get(&kf).expect("get").as_deref(), Some("免登录译文。"));
    assert_eq!(c.get(&kq).expect("get").as_deref(), Some("模型译文。"));
}

#[test]
fn expired_entries_are_not_returned() {
    let db = tmp_db("expire");
    let c = Cache::open(&db, 30.0).expect("open");
    let k = cache_key("free", "An old entry that should expire after its ttl.");
    c.put(
        &k,
        "free",
        "旧条目。",
        "An old entry that should expire after its ttl.",
    )
    .expect("put");
    // 把 created 改到 31 天前
    c.conn_execute_for_test("UPDATE cache SET created = created - 31 * 86400")
        .expect("age");
    assert_eq!(c.get(&k).expect("get"), None, "过期条目不该返回");
    assert_eq!(c.count().expect("count"), 0, "过期条目不计入有效数");
    assert_eq!(c.prune().expect("prune"), 1, "prune 清掉过期条目");
    assert_eq!(c.count().expect("count"), 0);
}

#[test]
fn search_finds_in_source_and_translation() {
    let db = tmp_db("search");
    let c = Cache::open(&db, 30.0).expect("open");
    let k1 = cache_key(
        "free",
        "Run the browser check on a real page before committing.",
    );
    let k2 = cache_key(
        "free",
        "The cache is keyed by the SHA-256 of the source text.",
    );
    c.put(
        &k1,
        "free",
        "提交前先在真实页面上跑浏览器检查。",
        "Run the browser check on a real page before committing.",
    )
    .expect("put");
    c.put(
        &k2,
        "free",
        "缓存以原文的 SHA-256 为键。",
        "The cache is keyed by the SHA-256 of the source text.",
    )
    .expect("put");
    let en = c.search("browser", 20).expect("search");
    assert_eq!(en.len(), 1);
    assert_eq!(en[0].1, "提交前先在真实页面上跑浏览器检查。");
    let zh = c.search("浏览器", 20).expect("search");
    assert_eq!(zh.len(), 1, "中文关键词在译文里也能找到");
    assert!(
        c.search("sha-256", 20).expect("search").len() == 1,
        "不分大小写"
    );
    assert!(
        c.search("nothing-matches-this", 20)
            .expect("search")
            .is_empty()
    );
}

#[test]
fn search_treats_wildcards_as_literal() {
    // 用户搜 "%" 或 "_" 时,LIKE 的通配符必须当普通字符 —— 否则 "%" 会匹配全部
    let db = tmp_db("wildcard");
    let c = Cache::open(&db, 30.0).expect("open");
    let text = "A sentence containing an underscore_like_this and a percent%sign.";
    let k = cache_key("free", text);
    c.put(&k, "free", "译文。", text).expect("put");
    let other = cache_key(
        "free",
        "A completely unrelated sentence with no special chars.",
    );
    c.put(
        &other,
        "free",
        "另一条。",
        "A completely unrelated sentence with no special chars.",
    )
    .expect("put");
    assert_eq!(
        c.search("%", 20).expect("search").len(),
        1,
        "'%' 只匹配真的含 % 的那条"
    );
    assert_eq!(
        c.search("_like_", 20).expect("search").len(),
        1,
        "'_' 不充当单字符通配"
    );
}

#[test]
fn clear_removes_everything() {
    let db = tmp_db("clear");
    let c = Cache::open(&db, 30.0).expect("open");
    c.put(
        &cache_key("free", "First sentence that will be cleared entirely."),
        "free",
        "一。",
        "First sentence that will be cleared entirely.",
    )
    .expect("put");
    c.put(
        &cache_key("free", "Second sentence that will be cleared entirely."),
        "free",
        "二。",
        "Second sentence that will be cleared entirely.",
    )
    .expect("put");
    assert_eq!(c.count().expect("count"), 2);
    assert_eq!(c.clear().expect("clear"), 2);
    assert_eq!(c.count().expect("count"), 0);
}
