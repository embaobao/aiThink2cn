//! 缓存读写 + **跨实现共用同一个库文件**。
//!
//! 这是「换成 Rust 网关,用户已有的译文不用重译」的证明:Python 网关写的条目 Rust 读得到,
//! Rust 写的 Python 也读得到 —— 表结构、时间戳单位、过期判断、键算法,缺一样就对不上。
//!
//! 跨语言的部分需要 Python 参照实现( packages/translator-core )。设了 `TCN_PYTHON` 环境变量
//! (指向仓库 .venv 的 python)才跑那几条;CI 上会设,本地没设就跳过 —— 跳过是显式的,不是静默通过。

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use tcn_gateway::cache_key;
use tcn_gateway::Cache;

fn tmp_db(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tcn-cache-test-{}-{}", std::process::id(), tag));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("translate-cache.db")
}

fn py() -> Option<std::path::PathBuf> {
    std::env::var_os("TCN_PYTHON").map(PathBuf::from).filter(|p| p.exists())
}

#[test]
fn put_then_get_roundtrip() {
    let db = tmp_db("roundtrip");
    let c = Cache::open(&db, 30.0).expect("open");
    let k = cache_key("free", "A sentence long enough to be cached here.");
    assert_eq!(c.get(&k).expect("get"), None, "空缓存:查不到");
    c.put(&k, "free", "一句足够长、可以缓存的话。", "A sentence long enough to be cached here.").expect("put");
    assert_eq!(c.get(&k).expect("get").as_deref(), Some("一句足够长、可以缓存的话。"));
}

#[test]
fn same_text_same_key_hits_across_instances() {
    // 关掉重开(模拟网关重启)仍然命中 —— 缓存是持久的,不是内存里的
    let db = tmp_db("reopen");
    let text = "The build finished and every single check passed cleanly.";
    let k = cache_key("free", text);
    {
        let c = Cache::open(&db, 30.0).expect("open");
        c.put(&k, "free", "构建完成,所有检查都通过了。", text).expect("put");
    }
    let c2 = Cache::open(&db, 30.0).expect("reopen");
    assert_eq!(c2.get(&k).expect("get").as_deref(), Some("构建完成,所有检查都通过了。"));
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
    c.put(&k, "free", "旧条目。", "An old entry that should expire after its ttl.").expect("put");
    // 把 created 改到 31 天前
    c.conn_execute_for_test("UPDATE cache SET created = created - 31 * 86400").expect("age");
    assert_eq!(c.get(&k).expect("get"), None, "过期条目不该返回");
    assert_eq!(c.count().expect("count"), 0, "过期条目不计入有效数");
    assert_eq!(c.prune().expect("prune"), 1, "prune 清掉过期条目");
    assert_eq!(c.count().expect("count"), 0);
}

#[test]
fn search_finds_in_source_and_translation() {
    let db = tmp_db("search");
    let c = Cache::open(&db, 30.0).expect("open");
    let k1 = cache_key("free", "Run the browser check on a real page before committing.");
    let k2 = cache_key("free", "The cache is keyed by the SHA-256 of the source text.");
    c.put(&k1, "free", "提交前先在真实页面上跑浏览器检查。", "Run the browser check on a real page before committing.").expect("put");
    c.put(&k2, "free", "缓存以原文的 SHA-256 为键。", "The cache is keyed by the SHA-256 of the source text.").expect("put");
    let en = c.search("browser", 20).expect("search");
    assert_eq!(en.len(), 1);
    assert_eq!(en[0].1, "提交前先在真实页面上跑浏览器检查。");
    let zh = c.search("浏览器", 20).expect("search");
    assert_eq!(zh.len(), 1, "中文关键词在译文里也能找到");
    assert!(c.search("sha-256", 20).expect("search").len() == 1, "不分大小写");
    assert!(c.search("nothing-matches-this", 20).expect("search").is_empty());
}

#[test]
fn search_treats_wildcards_as_literal() {
    // 用户搜 "%" 或 "_" 时,LIKE 的通配符必须当普通字符 —— 否则 "%" 会匹配全部
    let db = tmp_db("wildcard");
    let c = Cache::open(&db, 30.0).expect("open");
    let text = "A sentence containing an underscore_like_this and a percent%sign.";
    let k = cache_key("free", text);
    c.put(&k, "free", "译文。", text).expect("put");
    let other = cache_key("free", "A completely unrelated sentence with no special chars.");
    c.put(&other, "free", "另一条。", "A completely unrelated sentence with no special chars.").expect("put");
    assert_eq!(c.search("%", 20).expect("search").len(), 1, "'%' 只匹配真的含 % 的那条");
    assert_eq!(c.search("_like_", 20).expect("search").len(), 1, "'_' 不充当单字符通配");
}

#[test]
fn clear_removes_everything() {
    let db = tmp_db("clear");
    let c = Cache::open(&db, 30.0).expect("open");
    c.put(&cache_key("free", "First sentence that will be cleared entirely."), "free", "一。", "First sentence that will be cleared entirely.").expect("put");
    c.put(&cache_key("free", "Second sentence that will be cleared entirely."), "free", "二。", "Second sentence that will be cleared entirely.").expect("put");
    assert_eq!(c.count().expect("count"), 2);
    assert_eq!(c.clear().expect("clear"), 2);
    assert_eq!(c.count().expect("count"), 0);
}

#[test]
fn opens_and_upgrades_an_old_schema_without_src() {
    // Python 早期版本的缓存表没有 src 列。共用库文件意味着 Rust 必须能打开并升级它
    let db = tmp_db("old-schema");
    {
        let conn = rusqlite::Connection::open(&db).expect("open");
        conn.execute_batch(
            "CREATE TABLE cache (key TEXT PRIMARY KEY, model TEXT NOT NULL, zh TEXT NOT NULL, created REAL NOT NULL);
             INSERT INTO cache VALUES ('legacy-key', 'free', '旧条目。', strftime('%s','now'));",
        )
        .expect("old schema");
    }
    let c = Cache::open(&db, 30.0).expect("upgrade old schema");
    assert_eq!(c.get("legacy-key").expect("get").as_deref(), Some("旧条目。"), "旧条目在升级后仍可读");
    assert_eq!(c.count().expect("count"), 1);
}

// ---------- 跨实现:和 Python 共用同一个库文件 ----------
// 设 TCN_PYTHON=<仓库>/.venv/bin/python 才跑。跳过是显式的。

#[test]
fn rust_reads_what_python_wrote() {
    let Some(py) = py() else {
        eprintln!("[skip] 未设 TCN_PYTHON —— 跳过「Rust 读 Python 写的缓存」");
        return;
    };
    let db = tmp_db("cross-rp");
    let text = "Python wrote this entry and Rust must be able to read it back.";
    let zh = "Python 写的这条,Rust 要能读出来。";
    // 让 Python 写:键算法、表结构、时间戳单位都是 Python 版说了算
    let repo = env!("CARGO_MANIFEST_DIR").to_owned() + "/../..";
    let out = Command::new(&py)
        .args(["-c", &format!(
            "import asyncio, sys; sys.path.insert(0, {repo:?} + '/packages/translator-core/src')\n\
             from bsc_translator.translator import Cache, cache_key\n\
             async def m():\n  c = Cache({db:?}, 30)\n  await c.open()\n  await c.put(cache_key('free', {text:?}), 'free', {zh:?}, {text:?})\n  await c.close()\n\
             asyncio.run(m())"
        )])
        .output()
        .expect("run python");
    assert!(out.status.success(), "python 写入失败:\n{}", String::from_utf8_lossy(&out.stderr));
    // Rust 读
    let c = Cache::open(&db, 30.0).expect("open");
    let got = c.get(&cache_key("free", text)).expect("get");
    assert_eq!(got.as_deref(), Some(zh), "Rust 用同样的键必须读出 Python 写的译文");
    let found = c.search("read it back", 5).expect("search");
    assert_eq!(found.len(), 1, "src 列也要能读:检索依赖它");
}

#[test]
fn python_reads_what_rust_wrote() {
    let Some(py) = py() else {
        eprintln!("[skip] 未设 TCN_PYTHON —— 跳过「Python 读 Rust 写的缓存」");
        return;
    };
    let db = tmp_db("cross-pr");
    let text = "Rust wrote this entry and Python must be able to read it back.";
    let zh = "Rust 写的这条,Python 要能读出来。";
    let c = Cache::open(&db, 30.0).expect("open");
    c.put(&cache_key("free", text), "free", zh, text).expect("put");
    drop(c); // 释放连接,别让 WAL 挡着 Python
    std::thread::sleep(Duration::from_millis(50));
    let repo = env!("CARGO_MANIFEST_DIR").to_owned() + "/../..";
    let out = Command::new(&py)
        .args(["-c", &format!(
            "import asyncio, sys; sys.path.insert(0, {repo:?} + '/packages/translator-core/src')\n\
             from bsc_translator.translator import Cache, cache_key\n\
             async def m():\n  c = Cache({db:?}, 30)\n  await c.open()\n  zh = await c.get(cache_key('free', {text:?}))\n  print(zh or '')\n  await c.close()\n\
             asyncio.run(m())"
        )])
        .output()
        .expect("run python");
    assert!(out.status.success(), "python 读取失败:\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), zh, "Python 用同样的键必须读出 Rust 写的译文");
}
