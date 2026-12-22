//! 翻译缓存:原文 → 译文的持久表。
//!
//! 两半:`cache_key`(纯函数,决定「什么算同一条」)和 `Cache`(SQLite 读写)。
//!
//! **缓存键是跨版本的协议。** 0.1.0(Python 版网关)的 `translate-cache.db` 里存着用户的译文;
//! 现在算出的键必须和当时逐字节相同,这份缓存才能继续用 —— 见 tests/cache_key.rs。
//! 库文件本身也沿用:旧库缺 `src` 列时打开即补上(见 `add_src_column_if_missing`)。

use std::path::Path;

use rusqlite::Connection;
use sha2::{Digest, Sha256};

/// 翻译管线的版本号,进缓存键。
///
/// **改了遮罩 / 提示词 / 守卫的任何逻辑,就要升它。** 不升的后果:修好的 bug 在缓存里永远是坏的 ——
/// 曾修过 `#42` 被机翻成「第 42 期」的遮罩 bug,修好了却一直返回坏译文,因为旧键一直命中。
///
/// 历史版本:
/// - 3: 缓存开始存原文(供检索)
/// - 4: 与 0.1.0(Python 版网关)逐字节相同的版本
///
/// `display.translate_code` 开 / 关是两条遮罩流水线(围栏按行 vs 整块),但**按行遮罩模式进的是缓存键,
/// 不是版本号**:关着(默认)时流水线与 0.1.0 完全相同,升版本只会让用户全部重译;开着时由
/// [`cache_key_for_mode`] 在版本串上加 `c`(v4c)隔开。
pub const PIPELINE_VERSION: u32 = 4;

/// 当前管线版本下的缓存键:sha256(版本 \0 模型 \0 原文.strip())的小写十六进制。
/// 整块遮罩(`display.translate_code` 关),与 0.1.0 逐字节相同。
pub fn cache_key(model: &str, text: &str) -> String {
    cache_key_for_mode(PIPELINE_VERSION, false, model, text)
}

/// 同上,但显式指定版本 —— 给测试验证「版本号确实进了键」用。
pub fn cache_key_for_version(version: u32, model: &str, text: &str) -> String {
    cache_key_for_mode(version, false, model, text)
}

/// 同上,再带上遮罩模式:`translate_code` 开时版本串加后缀 `c`(v4 → v4c),同一句话开 / 关两种模式的译文
/// 互不命中;关着时不加,键与 0.1.0 相同。
pub fn cache_key_for_mode(version: u32, translate_code: bool, model: &str, text: &str) -> String {
    let mode = if translate_code { "c" } else { "" };
    let mut h = Sha256::new();
    h.update(format!("v{version}{mode}\x00{model}\x00{}", text.trim()).as_bytes());
    let digest = h.finalize();
    // 小写十六进制,和 Python 的 hexdigest() 一致
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// SQLite 缓存。表结构 `cache(key, model, zh, created, src)`;0.1.0 的库只有前四列,打开时自动补上 `src`。
pub struct Cache {
    conn: Connection,
    ttl_days: f64,
}

impl Cache {
    /// 打开(不存在就建)。`ttl_days`:条目超过这个天数就算过期。
    pub fn open(path: &Path, ttl_days: f64) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS cache (
                 key     TEXT PRIMARY KEY,
                 model   TEXT NOT NULL,
                 zh      TEXT NOT NULL,
                 created REAL NOT NULL,
                 src     TEXT
             );",
        )?;
        Self::add_src_column_if_missing(&mut conn)?;
        Ok(Self { conn, ttl_days })
    }

    /// 0.1.0 的库没有 `src` 列(原文是后来为检索加的)。缺了它,每次写入都报「no column」并被路由层
    /// 静默吞掉,缓存永远落不了盘 —— 所以打开时补上;旧行的 `src` 留空,读取时当「没有原文」处理。
    fn add_src_column_if_missing(conn: &mut Connection) -> rusqlite::Result<()> {
        // 两个网关实例同时打开同一个旧库时,「查列 → 补列」必须是原子的,否则后到者会报 duplicate column
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut stmt = tx.prepare("PRAGMA table_info(cache)")?;
        let has_src = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == "src");
        drop(stmt);
        if !has_src {
            tx.execute("ALTER TABLE cache ADD COLUMN src TEXT", [])?;
        }
        tx.commit()
    }

    fn now() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    }

    /// 同时取原文和译文。记录页 / 读数卡靠它:记录里只有哈希键,内容在这里。
    pub fn get_both(&self, key: &str) -> rusqlite::Result<Option<(String, String)>> {
        let cutoff = Self::now() - self.ttl_days * 86_400.0;
        let r = self.conn.query_row(
            "SELECT src, zh FROM cache WHERE key = ?1 AND created >= ?2",
            rusqlite::params![key, cutoff],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
        );
        match r {
            Ok((Some(src), zh)) => Ok(Some((src, zh))),
            Ok(_) => Ok(None), // 没有原文的旧条目:当查不到
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 查缓存。过期或不存在返回 None。
    pub fn get(&self, key: &str) -> rusqlite::Result<Option<String>> {
        let cutoff = Self::now() - self.ttl_days * 86_400.0;
        let r = self.conn.query_row(
            "SELECT zh FROM cache WHERE key = ?1 AND created >= ?2",
            rusqlite::params![key, cutoff],
            |row| row.get::<_, String>(0),
        );
        match r {
            Ok(zh) => Ok(Some(zh)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 写缓存(`INSERT OR REPLACE`)。`created` 用 Unix 秒 —— 和 Python 版一致,两边的过期判断才对得上。
    pub fn put(&self, key: &str, model: &str, zh: &str, src: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO cache (key, model, zh, created, src) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![key, model, zh, Self::now(), src],
        )?;
        Ok(())
    }

    /// 有效条目数(不含已过期的)。
    pub fn count(&self) -> rusqlite::Result<usize> {
        let cutoff = Self::now() - self.ttl_days * 86_400.0;
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM cache WHERE created >= ?1",
            [cutoff],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// 删掉过期条目,返回删了几条。启动时跑一遍就够,不另起定时器。
    pub fn prune(&self) -> rusqlite::Result<usize> {
        let cutoff = Self::now() - self.ttl_days * 86_400.0;
        self.conn
            .execute("DELETE FROM cache WHERE created < ?1", [cutoff])
    }

    /// 清空,返回删了几条。
    pub fn clear(&self) -> rusqlite::Result<usize> {
        self.conn.execute("DELETE FROM cache", [])
    }

    /// 在原文和译文里找关键词(不分大小写),最近的在前。
    pub fn search(&self, query: &str, limit: usize) -> rusqlite::Result<Vec<(String, String)>> {
        // 只转义用户输入里的通配符,再包 %…% —— 先包再转义会把 % 本身也转掉,结果什么都搜不到
        let pat = format!("%{}%", like_escape(query));
        let mut stmt = self.conn.prepare(
            "SELECT src, zh FROM cache
             WHERE (src LIKE ?1 ESCAPE '\\' OR zh LIKE ?1 ESCAPE '\\') AND created >= ?2
             ORDER BY created DESC LIMIT ?3",
        )?;
        let cutoff = Self::now() - self.ttl_days * 86_400.0;
        let rows = stmt.query_map(rusqlite::params![pat, cutoff, limit as i64], |r| {
            // 0.1.0 迁移过来的旧行没有原文(src 为 NULL):读成空串,下面按「没有原文」跳过
            Ok((
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get::<_, String>(1)?,
            ))
        })?;
        let mut out = vec![];
        for row in rows {
            let (src, zh) = row?;
            if !src.is_empty() {
                out.push((src, zh));
            }
        }
        Ok(out)
    }

    /// 和 [`search`](Self::search) 同一个查询,但返回缓存键 —— 记录搜索靠它把「命中的原文 / 译文」反查回记录。
    pub fn search_keys(&self, query: &str, limit: usize) -> rusqlite::Result<Vec<String>> {
        let pat = format!("%{}%", like_escape(query));
        let mut stmt = self.conn.prepare(
            "SELECT key FROM cache
             WHERE (src LIKE ?1 ESCAPE '\\' OR zh LIKE ?1 ESCAPE '\\') AND created >= ?2
             ORDER BY created DESC LIMIT ?3",
        )?;
        let cutoff = Self::now() - self.ttl_days * 86_400.0;
        let rows = stmt.query_map(rusqlite::params![pat, cutoff, limit as i64], |r| {
            r.get::<_, String>(0)
        })?;
        rows.collect()
    }

    /// 只给测试用:直接执行 SQL(比如把条目的 created 改到 31 天前,验证过期)。
    /// 集成测试是独立 crate,`cfg(test)` 管不到它们,所以这个钩子在所有构建里都在 ——
    /// 它只是 `execute_batch` 的转发,没有额外能力;`doc(hidden)` 让它不出现在文档里。
    #[doc(hidden)]
    pub fn conn_execute_for_test(&self, sql: &str) -> rusqlite::Result<()> {
        self.conn.execute_batch(sql)
    }
}

/// LIKE 的通配符(`%` `_` `\`)在用户输入里是普通字符,要转义。
fn like_escape(pat: &str) -> String {
    pat.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
