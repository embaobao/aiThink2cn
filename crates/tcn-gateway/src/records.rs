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
        Ok(Self { dir: dir.to_path_buf(), max_bytes, backup_count, lock: Mutex::new(()) })
    }

    fn current(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn backup(&self, n: u32) -> PathBuf {
        self.dir.join(format!("{FILE_NAME}.{n}"))
    }

    /// 追加一行 JSON。整行写入(含轮转判断)在锁内完成,不会出现交错行。
    pub fn write(&self, rec: &Record) -> io::Result<()> {
        let mut line = serde_json::to_string(rec).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push('\n');

        let _guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
                if let Ok(rec) = serde_json::from_str::<Record>(line) {
                    if !f(rec) {
                        return Ok(());
                    }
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
