//! 语义化版本 + 范围匹配。插件清单里写 `engine: ">=0.2.0 <0.3"`,加载时用 [`satisfies`] 判断。
//!
//! 规则:
//! - 版本是 `major.minor.patch`,`0.2` 等价于 `0.2.0`。四段、负数、非数字 → 错。
//! - 范围:`^`(默认)、`>=` `<` `>` `<=` `=`、通配 `*` / `0.2.*`、`||` 表示「或」。
//! - **说不清楚的一律拒绝**:空范围、`latest`、下界高于上界 —— 宁可插件不加载,不猜着跑。
//!
//! 不引 `semver` crate:范围语法只需要这几种,自己写能保证「歧义 = 错误」。

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    BadVersion(String),
    BadReq(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadVersion(s) => write!(f, "not a semantic version: {s:?}"),
            Error::BadReq(s) => write!(f, "not a version range: {s:?}"),
        }
    }
}

fn parse_num(s: &str) -> Result<u64, Error> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::BadVersion(s.to_owned()));
    }
    s.parse().map_err(|_| Error::BadVersion(s.to_owned()))
}

pub fn parse(s: &str) -> Result<Version, Error> {
    let s = s.trim();
    let parts: Vec<&str> = s.split('.').collect();
    if !(2..=3).contains(&parts.len()) {
        return Err(Error::BadVersion(s.to_owned()));
    }
    Ok(Version {
        major: parse_num(parts[0])?,
        minor: parse_num(parts[1])?,
        patch: if parts.len() == 3 {
            parse_num(parts[2])?
        } else {
            0
        },
    })
}

/// 一个比较子:`>=0.2.0`、`<0.3`、`0.2.*`。
#[derive(Debug, Clone, PartialEq)]
enum Cmp {
    Gte(Version),
    Lt(Version),
    Lte(Version),
    Gt(Version),
    Eq(Version),
    /// `0.2.*` / `0.2`(通配 patch)
    Tilde(Version, u8), // u8 = 锁到哪一层:1 = major, 2 = minor, 3 = patch
}

impl Cmp {
    fn matches(&self, v: &Version) -> bool {
        match self {
            Cmp::Gte(lo) => v >= lo,
            Cmp::Lt(hi) => v < hi,
            Cmp::Lte(hi) => v <= hi,
            Cmp::Gt(lo) => v > lo,
            Cmp::Eq(e) => v == e,
            Cmp::Tilde(t, depth) => match depth {
                1 => v.major == t.major,
                2 => v.major == t.major && v.minor == t.minor,
                _ => *v == *t,
            },
        }
    }
}

/// 范围。一组「或」:每个分支是若干比较子的「与」。
#[derive(Debug, Clone, PartialEq)]
pub struct VersionReq {
    alternatives: Vec<Vec<Cmp>>,
    /// 用户写的原文。报错和显示都用它 —— 从结构反推范围既难读又容易漏。
    raw: String,
}

fn cmp_version(s: &str) -> Result<Version, Error> {
    parse(s).map_err(|_| Error::BadReq(s.to_owned()))
}

/// 解析一个比较子(不含 `||`)。
fn parse_comparator(s: &str) -> Result<Vec<Cmp>, Error> {
    let s = s.trim();
    if s.is_empty() {
        return Err(Error::BadReq(s.to_owned()));
    }
    // ^1.2.3 / ^0.2 —— caret:0.x 阶段锁 minor,1.x 以上锁 major
    if let Some(rest) = s.strip_prefix('^') {
        let v = cmp_version(rest)?;
        let depth = if v.major == 0 { 2 } else { 1 };
        return Ok(vec![Cmp::Gte(v), Cmp::Tilde(v, depth)]);
    }
    if let Some(rest) = s.strip_prefix(">=") {
        return Ok(vec![Cmp::Gte(cmp_version(rest)?)]);
    }
    if let Some(rest) = s.strip_prefix("<=") {
        return Ok(vec![Cmp::Lte(cmp_version(rest)?)]);
    }
    if let Some(rest) = s.strip_prefix('>') {
        return Ok(vec![Cmp::Gt(cmp_version(rest)?)]);
    }
    if let Some(rest) = s.strip_prefix('<') {
        return Ok(vec![Cmp::Lt(cmp_version(rest)?)]);
    }
    if let Some(rest) = s.strip_prefix('=') {
        return Ok(vec![Cmp::Eq(cmp_version(rest)?)]);
    }
    // 通配:0.2.* / 0.* / *
    if s.contains('*') {
        let body = s.trim_end_matches(".*").trim_end_matches('*');
        let locked = body.split('.').filter(|p| !p.is_empty()).count();
        let v = if body.is_empty() {
            Version {
                major: 0,
                minor: 0,
                patch: 0,
            }
        } else {
            cmp_version(body)?
        };
        return Ok(vec![Cmp::Tilde(v, locked.clamp(1, 3) as u8)]);
    }
    // 裸版本 = caret
    let v = cmp_version(s)?;
    let depth = if v.major == 0 { 2 } else { 1 };
    Ok(vec![Cmp::Gte(v), Cmp::Tilde(v, depth)])
}

impl VersionReq {
    pub fn parse(s: &str) -> Result<Self, Error> {
        let s = s.trim();
        if s.is_empty() {
            return Err(Error::BadReq(s.to_owned()));
        }
        let mut alternatives = Vec::new();
        for alt in s.split("||") {
            let mut cmps = Vec::new();
            // 比较子之间用空格分开:`>=0.2.0 <0.3`
            for tok in split_comparators(alt)? {
                cmps.extend(parse_comparator(&tok)?);
            }
            if cmps.is_empty() {
                return Err(Error::BadReq(alt.to_owned()));
            }
            alternatives.push(cmps);
        }
        let req = Self {
            alternatives,
            raw: s.to_owned(),
        };
        // 下界高于上界这类:合法语法但永远不成立 —— 当成错,免得写错的范围静默拒绝一切
        if !req.is_satisfiable() {
            return Err(Error::BadReq(s.to_owned()));
        }
        Ok(req)
    }

    /// 这个范围至少能匹配某个版本吗。只做粗判:用边界附近的几个点试。
    fn is_satisfiable(&self) -> bool {
        for major in [0u64, 1, 99] {
            for minor in [0u64, 1, 2, 99] {
                for patch in [0u64, 1, 2, 3, 5, 99] {
                    if self.matches_all(&Version {
                        major,
                        minor,
                        patch,
                    }) {
                        return true;
                    }
                }
            }
        }
        self.probe_bounds()
    }

    /// 探边界:对每个「与」组,取它 Gte 的下界本身再试一次(0.2.0 <= x <0.3 里的 0.2.0)。
    fn probe_bounds(&self) -> bool {
        for alt in &self.alternatives {
            for c in alt {
                let lo = match c {
                    Cmp::Gte(v) | Cmp::Gt(v) => Some(*v),
                    _ => None,
                };
                if let Some(lo) = lo {
                    for delta in [0u64, 1, 2, 10] {
                        let mut p = lo;
                        p.patch += delta;
                        if self.matches_all(&p) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn matches_all(&self, v: &Version) -> bool {
        self.alternatives
            .iter()
            .any(|alt| alt.iter().all(|c| c.matches(v)))
    }
}

/// 把 `>=0.2.0 <0.3` 切成两个比较子。操作符后面可能紧跟版本(没有空格),
/// 所以切分的依据是「遇到了一个操作符字符,而当前 token 已经有了数字」。
fn split_comparators(s: &str) -> Result<Vec<String>, Error> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in s.chars().filter(|c| !c.is_whitespace()) {
        let starts_new =
            matches!(ch, '>' | '<' | '=' | '^') && cur.chars().any(|c| c.is_ascii_digit());
        if starts_new {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        return Err(Error::BadReq(s.to_owned()));
    }
    Ok(out)
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

pub fn satisfies(v: &Version, req: &VersionReq) -> bool {
    req.matches_all(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn ordering() {
        assert_eq!(
            parse("0.2.0").unwrap().cmp(&parse("0.2.1").unwrap()),
            Ordering::Less
        );
        assert_eq!(
            parse("1.0.0").unwrap().cmp(&parse("0.99.99").unwrap()),
            Ordering::Greater
        );
    }

    #[test]
    fn split_handles_no_space() {
        assert_eq!(
            split_comparators(">=0.2.0 <0.3").unwrap(),
            vec![">=0.2.0", "<0.3"]
        );
        assert_eq!(split_comparators("0.2.0").unwrap(), vec!["0.2.0"]);
    }

    #[test]
    fn leading_zero_is_digits() {
        assert!(parse("00.1.0").is_ok());
    }
}
