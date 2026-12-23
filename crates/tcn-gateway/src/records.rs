//! JSONL 翻译记录:追加、检索、按插件统计、轮转。
//!
//! **原文只进缓存库,不进记录** —— 记录里只有元数据(谁、哪档引擎、多久、质量信号)。
//! 日志会轮转,缓存库才是可检索原文的地方。

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "records.jsonl";

/// 一条翻译记录。字段同 `docs/core-architecture.md` §5.1。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub ts: f64,
    pub rid: String,
    pub plugin: String,
    pub engine: String,
    pub ms: u64,
    pub cached: bool,
    pub chars: usize,
    pub quality: Quality,
    pub attempts: Vec<Attempt>,
    /// 指向缓存库的哈希键。记录本身不放原文和译文(记录文件会长期保留、轮转、被复制去排查);
    /// 界面靠它去缓存库取「原文 → 译文」。没进缓存的(跳过 / 失败)为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
    /// 这一段的结果。只记原因,不记内容。
    pub outcome: Outcome,
    /// 原文的前 ≤120 个字符。**只在跳过 / 失败时记**(它们没有缓存键可指,排障需要知道跳过的是什么)。
    /// 译出来的条目为 None —— 原文在缓存库。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_head: Option<String>,
    /// 改写过这一段原文 / 译文,或跳过了它的中间件脚本名。老记录没有这个字段。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<String>,
    /// 请求的客户端库(`curl` / `python-httpx` …),只有没归到任何插件的请求才有;适配器来的为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

/// `src_head` 的上限(字符数)。
pub const HEAD_CHARS: usize = 120;

pub fn head_of(src: &str) -> &str {
    let mut end = src
        .char_indices()
        .nth(HEAD_CHARS)
        .map(|(i, _)| i)
        .unwrap_or(src.len());
    end = end.min(src.len());
    &src[..end]
}

/// 这条记录需不需要留一段原文。
pub fn wants_head(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Skip(_) | Outcome::Miss(_))
}

/// 最近 n 条的统计。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    pub total: usize,
    pub translated_count: usize,
    pub skipped: usize,
    pub missed: usize,
    pub cached: usize,
    /// 真正打过引擎的次数(未命中缓存)。耗时统计只看这些;为 0 时 p50 / p95 没有意义。
    pub translated_fresh: usize,
    pub p50_ms: u64,
    pub p95_ms: u64,
}

impl Stats {
    pub fn translated(&self) -> usize {
        self.translated_count
    }
    /// 命中率(0–100)。
    pub fn hit_rate(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.cached as f64 / self.total as f64 * 100.0
        }
    }
}

/// 一段原文的结局。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
// 相邻标签:序列化成 {"kind":"skip","reason":"…"}。字符串新类型变体不能用内部标签(JSON 里没法给字符串打标签)。
#[serde(tag = "kind", content = "reason", rename_all = "snake_case")]
pub enum Outcome {
    /// 译出来了。
    Ok,
    /// 不需要译(策略拦下)。带原因。
    Skip(String),
    /// 译不出来(引擎全败)。带原因。
    Miss(String),
}

/// 一批记录按客户端库计数,请求数降序、同名按名字(`/status` 概览的「脚本」类用)。
pub fn by_client_of(recs: &[Record]) -> Vec<(String, u64)> {
    let mut counts: HashMap<&str, u64> = HashMap::new();
    for r in recs {
        if let Some(c) = &r.client {
            *counts.entry(c.as_str()).or_insert(0) += 1;
        }
    }
    let mut v: Vec<(String, u64)> = counts.into_iter().map(|(k, n)| (k.to_owned(), n)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// 零成本的自动质量信号(不调用模型打分)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quality {
    pub placeholders_ok: bool,
    pub refusal: bool,
    pub changed: bool,
}

/// 引擎链里每一档的尝试结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub engine: String,
    pub ms: u64,
    pub result: String,
}

/// 引擎链里一档在最近 N 条里的表现(`/status` 概览的「引擎链」用)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineStat {
    pub engine: String,
    pub ok: usize,
    /// 超时、上游错误、守卫拒绝合计。
    pub failed: usize,
    /// 成功那几次的中位耗时。没成功过为 None。
    pub p50_ms: Option<u64>,
}

pub const ENGINE_TIERS: [&str; 3] = ["openai", "fallback", "free"];

/// 按记录里的 `attempts` 聚合每一档:引擎链按序降级,一条记录里同一档最多出现一次,所以直接数。
/// 固定三档顺序,没试过的档也列出(计数为 0),界面不用补行。命中缓存的记录没有 attempts,哪档都不计。
pub fn engine_stats_of(recs: &[Record]) -> Vec<EngineStat> {
    let mut out: Vec<EngineStat> = ENGINE_TIERS
        .iter()
        .map(|engine| EngineStat {
            engine: (*engine).to_owned(),
            ok: 0,
            failed: 0,
            p50_ms: None,
        })
        .collect();
    let mut ok_ms: [Vec<u64>; 3] = Default::default();
    for r in recs {
        for a in &r.attempts {
            let Some(i) = ENGINE_TIERS.iter().position(|t| *t == a.engine) else {
                continue;
            };
            if a.result == "ok" {
                out[i].ok += 1;
                ok_ms[i].push(a.ms);
            } else {
                out[i].failed += 1;
            }
        }
    }
    for (i, m) in ok_ms.iter_mut().enumerate() {
        m.sort_unstable();
        out[i].p50_ms = match m.len() {
            0 => None,
            n if n % 2 == 0 => Some((m[n / 2 - 1] + m[n / 2]) / 2),
            n => Some(m[n / 2]),
        };
    }
    out
}

/// JSONL 记录器。写路径短、同步;锁只在单进程内串行化追加与轮转。
pub struct Recorder {
    dir: PathBuf,
    max_bytes: u64,
    backup_count: u32,
    // ponytail: 单进程互斥锁足够(网关只有一个进程);若将来多进程写同一目录需换文件锁
    lock: Mutex<()>,
}

impl Recorder {
    /// 打开(建目录)。文件不存在时首条 `write` 创建。
    pub fn open(dir: &Path, max_bytes: u64, backup_count: u32) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            max_bytes,
            backup_count,
            lock: Mutex::new(()),
        })
    }

    fn current(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn backup(&self, n: u32) -> PathBuf {
        self.dir.join(format!("{FILE_NAME}.{n}"))
    }

    /// 追加一行 JSON。整行写入(含轮转判断)在锁内完成,不会出现交错行。
    pub fn write(&self, rec: &Record) -> io::Result<()> {
        let mut line = serde_json::to_string(rec)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push('\n');

        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = self.current();
        self.rotate_if_needed(&path, line.len() as u64)?;
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(line.as_bytes())?;
        Ok(())
    }

    /// 当前文件再加这一行会超过 `max_bytes` → 轮转:`.1` 最新,旧的往后挪,超过 `backup_count` 的删。
    fn rotate_if_needed(&self, path: &Path, incoming: u64) -> io::Result<()> {
        if self.max_bytes == 0 {
            return Ok(());
        }
        let size = match fs::metadata(path) {
            Ok(meta) => meta.len(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        // 空文件不轮转:单条记录本身比阈值大时也要能落盘
        if size == 0 || size.saturating_add(incoming) <= self.max_bytes {
            return Ok(());
        }

        if self.backup_count == 0 {
            return fs::remove_file(path);
        }

        let oldest = self.backup(self.backup_count);
        remove_if_exists(&oldest)?;
        for i in (1..self.backup_count).rev() {
            let from = self.backup(i);
            let to = self.backup(i + 1);
            match fs::rename(&from, &to) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        fs::rename(path, self.backup(1))
    }

    /// 按插入时间倒序读记录文件(当前文件最新,备份依次更旧)。闭包返回 `false` 停止。
    fn read_newest_first(&self, mut f: impl FnMut(Record) -> bool) -> io::Result<()> {
        let mut files = Vec::with_capacity(self.backup_count as usize + 1);
        files.push(self.current());
        for i in 1..=self.backup_count {
            files.push(self.backup(i));
        }
        for file in files {
            let text = match fs::read_to_string(&file) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for line in text.lines().rev() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                // 轮转瞬间可能留下残行:跳过坏行,不因一行损坏丢掉全部检索结果
                if let Ok(rec) = serde_json::from_str::<Record>(line)
                    && !f(rec)
                {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// 在 `rid` / `plugin` / `engine` 里找关键词(不分大小写),最新的在前。
    /// 空查询返回所有记录;`limit` 是返回条数上限。
    pub fn search(&self, q: &str, limit: usize) -> io::Result<Vec<Record>> {
        let needle = q.to_lowercase();
        let mut out = Vec::new();
        if limit == 0 {
            return Ok(out);
        }
        self.read_newest_first(|rec| {
            if needle.is_empty() || matches_needle(&rec, &needle) {
                out.push(rec);
            }
            out.len() < limit
        })?;
        Ok(out)
    }

    /// 当前 + 保留的轮转文件里,每个插件多少条记录。
    /// 最近 n 条,新的在前。只读文件尾部(按块倒着读),不把整个文件读进内存。
    pub fn recent(&self, n: usize) -> io::Result<Vec<Record>> {
        let _g = self.lock.lock().expect("records lock poisoned");
        let path = self.dir.join("records.jsonl");
        let Ok(mut f) = std::fs::File::open(&path) else {
            return Ok(vec![]);
        };
        use std::io::{Read, Seek, SeekFrom};
        let size = f.metadata()?.len();
        // 每行约 400 字节;多读一些再丢掉最前面被截断的那行
        let want = (n as u64 * 1024 + 4096).min(size);
        f.seek(SeekFrom::Start(size - want))?;
        let mut buf = Vec::with_capacity(want as usize);
        f.read_to_end(&mut buf)?;
        let text = String::from_utf8_lossy(&buf);
        let lines: Vec<&str> = text.lines().collect();
        let start = if want < size && !lines.is_empty() {
            1
        } else {
            0
        };
        let mut out: Vec<Record> = lines[start..]
            .iter()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if out.len() > n {
            out.drain(..out.len() - n);
        }
        out.reverse();
        Ok(out)
    }

    /// 最近 n 条的统计。概览页首屏的三个数从这来。
    pub fn stats(&self, n: usize) -> io::Result<Stats> {
        let recs = self.recent(n)?;
        let mut s = Stats {
            total: recs.len(),
            ..Stats::default()
        };
        let mut ms: Vec<u64> = Vec::new();
        for r in &recs {
            match &r.outcome {
                // 耗时只算真正打过引擎的;命中缓存的 ms≈0,算进去会把 P50 拉成 0
                Outcome::Ok => {
                    s.translated_count += 1;
                    if !r.cached {
                        ms.push(r.ms);
                        s.translated_fresh += 1;
                    }
                }
                Outcome::Skip(_) => s.skipped += 1,
                Outcome::Miss(_) => s.missed += 1,
            }
            if r.cached {
                s.cached += 1;
            }
        }
        ms.sort_unstable();
        // 偶数个取中间两个的平均 —— 取上沿会让「典型耗时」系统性偏慢
        s.p50_ms = match ms.len() {
            0 => 0,
            n if n % 2 == 0 => (ms[n / 2 - 1] + ms[n / 2]) / 2,
            n => ms[n / 2],
        };
        // P95 取上沿(向上取整):样本少时它是最大的那个 —— P95 永远不该小于 P50
        s.p95_ms = if ms.is_empty() {
            0
        } else {
            ms[((ms.len() as f64 * 0.95).ceil() as usize)
                .saturating_sub(1)
                .min(ms.len() - 1)]
        };
        Ok(s)
    }

    /// 没归到插件的请求按客户端库(`User-Agent`)计数,请求数降序、同名按名字。
    pub fn by_client(&self) -> io::Result<Vec<(String, u64)>> {
        let mut all = Vec::new();
        self.read_newest_first(|rec| {
            all.push(rec);
            true
        })?;
        Ok(by_client_of(&all))
    }

    pub fn by_plugin(&self) -> io::Result<HashMap<String, u64>> {
        let mut counts = HashMap::new();
        self.read_newest_first(|rec| {
            *counts.entry(rec.plugin).or_insert(0) += 1;
            true
        })?;
        Ok(counts)
    }
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn matches_needle(rec: &Record, needle_lower: &str) -> bool {
    rec.rid.to_lowercase().contains(needle_lower)
        || rec.plugin.to_lowercase().contains(needle_lower)
        || rec.engine.to_lowercase().contains(needle_lower)
}
