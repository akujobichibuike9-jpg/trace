//! Cases: a folder holding case details, a hash-chained audit log, every
//! evidence item found and the recovered files themselves.
//!
//! ```text
//! case.json      case details
//! audit.log      hash-chained log of every action (any edit breaks verification)
//! items.jsonl    every evidence item found
//! evidence/      recovered and extracted files
//! sources/       disk images and phone extractions
//! ```
//!
//! Each audit line is a JSON object whose last member is
//! `"hash": sha256(<the line without the hash member>)`, and whose `prev`
//! member is the previous line's hash. Changing, removing or reordering any
//! line breaks the chain from that point on.

use crate::evidence::{EvidenceItem, FileRef};
use crate::hash::{sha256_hex, HashingWriter};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, thiserror::Error)]
pub enum CaseError {
    #[error("{0}: {1}")]
    Io(String, #[source] io::Error),
    #[error("{0} is not a Trace case (no case.json)")]
    NotACase(String),
    #[error("a case already exists in {0}")]
    Exists(String),
    #[error("case.json is damaged: {0}")]
    BadInfo(String),
}

pub type Result<T> = std::result::Result<T, CaseError>;

fn io_err(p: &Path) -> impl FnOnce(io::Error) -> CaseError + '_ {
    move |e| CaseError::Io(p.display().to_string(), e)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseInfo {
    pub id: String,
    pub name: String,
    pub examiner: String,
    pub created: DateTime<Utc>,
    #[serde(default)]
    pub trace_version: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub seq: u64,
    pub time: DateTime<Utc>,
    pub action: String,
    pub detail: Value,
    pub prev: String,
    #[serde(default)]
    pub hash: String,
}

pub struct Case {
    pub dir: PathBuf,
    pub info: CaseInfo,
}

/// Appends to case files are serialised process-wide, so several `Case`
/// handles on the same folder (the app opens one per request) can never
/// interleave lines or fork the audit chain.
fn write_lock() -> &'static Mutex<HashMap<PathBuf, (u64, u64)>> {
    static L: OnceLock<Mutex<HashMap<PathBuf, (u64, u64)>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

impl Case {
    /// Creates a new case folder (it may exist but must not hold a case).
    pub fn create(dir: &Path, id: &str, name: &str, examiner: &str) -> Result<Case> {
        if dir.join("case.json").exists() {
            return Err(CaseError::Exists(dir.display().to_string()));
        }
        for sub in ["", "evidence", "sources"] {
            fs::create_dir_all(dir.join(sub)).map_err(io_err(dir))?;
        }
        let info = CaseInfo {
            id: id.trim().to_string(),
            name: name.trim().to_string(),
            examiner: examiner.trim().to_string(),
            created: Utc::now(),
            trace_version: crate::VERSION.to_string(),
            notes: String::new(),
        };
        let p = dir.join("case.json");
        fs::write(&p, serde_json::to_vec_pretty(&info).unwrap()).map_err(io_err(&p))?;
        File::create(dir.join("items.jsonl")).map_err(io_err(dir))?;
        let case = Case {
            dir: dir.to_path_buf(),
            info,
        };
        case.log(
            "case.created",
            serde_json::json!({ "id": case.info.id, "name": case.info.name, "examiner": case.info.examiner, "trace_version": crate::VERSION,
                "host": std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default() }),
        )?;
        Ok(case)
    }

    pub fn open(dir: &Path) -> Result<Case> {
        let p = dir.join("case.json");
        let text = match fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(CaseError::NotACase(dir.display().to_string()))
            }
            Err(e) => return Err(CaseError::Io(p.display().to_string(), e)),
        };
        let info: CaseInfo =
            serde_json::from_str(&text).map_err(|e| CaseError::BadInfo(e.to_string()))?;
        Ok(Case {
            dir: dir.to_path_buf(),
            info,
        })
    }

    /// Opens the case in `dir`, creating it (id = folder name) if needed.
    pub fn open_or_create(dir: &Path, examiner: &str) -> Result<Case> {
        if dir.join("case.json").exists() {
            return Case::open(dir);
        }
        let id = dir
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "CASE".into());
        Case::create(dir, &id, &id, examiner)
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        let mut p = self.dir.clone();
        for part in rel.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        p
    }

    /// Path relative to the case folder, with forward slashes.
    pub fn rel(&self, p: &Path) -> String {
        let r = p.strip_prefix(&self.dir).unwrap_or(p);
        r.components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/")
    }

    // ------------------------------------------------------------- audit log

    /// Appends an entry to the hash-chained audit log.
    pub fn log(&self, action: &str, detail: Value) -> Result<()> {
        let _g = write_lock().lock().unwrap_or_else(|e| e.into_inner());
        let p = self.dir.join("audit.log");
        let (seq, prev) = match last_line(&p) {
            Some(l) => match serde_json::from_str::<AuditEntry>(&l) {
                Ok(e) => (e.seq + 1, e.hash),
                Err(_) => (u64::MAX, GENESIS.to_string()),
            },
            None => (1, GENESIS.to_string()),
        };
        let seq = if seq == u64::MAX {
            count_lines(&p) + 1
        } else {
            seq
        };
        #[derive(Serialize)]
        struct Unsigned<'a> {
            seq: u64,
            time: String,
            action: &'a str,
            detail: &'a Value,
            prev: &'a str,
        }
        let body = serde_json::to_string(&Unsigned {
            seq,
            time: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            action,
            detail: &detail,
            prev: &prev,
        })
        .unwrap();
        let hash = sha256_hex(body.as_bytes());
        let line = format!("{},\"hash\":\"{}\"}}\n", &body[..body.len() - 1], hash);
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(io_err(&p))?;
        f.write_all(line.as_bytes()).map_err(io_err(&p))?;
        f.sync_data().map_err(io_err(&p))?;
        Ok(())
    }

    pub fn audit_entries(&self) -> Result<Vec<AuditEntry>> {
        let p = self.dir.join("audit.log");
        let f = match File::open(&p) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(CaseError::Io(p.display().to_string(), e)),
        };
        Ok(BufReader::new(f)
            .lines()
            .map_while(|l| l.ok())
            .filter_map(|l| serde_json::from_str(&l).ok())
            .collect())
    }

    /// Checks the audit chain. `Ok(Ok(n))`: all `n` entries intact.
    /// `Ok(Err(seq))`: the chain breaks at entry number `seq` (1-based line).
    pub fn verify_log(&self) -> Result<std::result::Result<u64, u64>> {
        let p = self.dir.join("audit.log");
        let text = fs::read_to_string(&p).map_err(io_err(&p))?;
        let mut prev = GENESIS.to_string();
        let mut n = 0u64;
        for (i, line) in text.lines().enumerate() {
            let at = i as u64 + 1;
            if line.trim().is_empty() {
                return Ok(Err(at));
            }
            let Some(pos) = line.rfind(",\"hash\":\"") else {
                return Ok(Err(at));
            };
            let body = format!("{}}}", &line[..pos]);
            let stored = line[pos + 9..].trim_end_matches("\"}");
            if sha256_hex(body.as_bytes()) != stored {
                return Ok(Err(at));
            }
            let Ok(e) = serde_json::from_str::<AuditEntry>(line) else {
                return Ok(Err(at));
            };
            if e.prev != prev || e.seq != at {
                return Ok(Err(at));
            }
            prev = e.hash;
            n += 1;
        }
        Ok(Ok(n))
    }

    // ------------------------------------------------------------- items

    pub fn items(&self) -> Result<Vec<EvidenceItem>> {
        let p = self.dir.join("items.jsonl");
        let f = match File::open(&p) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(CaseError::Io(p.display().to_string(), e)),
        };
        Ok(BufReader::with_capacity(1 << 20, f)
            .lines()
            .map_while(|l| l.ok())
            .filter_map(|l| serde_json::from_str(&l).ok())
            .collect())
    }

    /// Assigns ids and appends items. Returns them with their ids.
    pub fn add_items(&self, mut items: Vec<EvidenceItem>) -> Result<Vec<EvidenceItem>> {
        if items.is_empty() {
            return Ok(items);
        }
        let mut cache = write_lock().lock().unwrap_or_else(|e| e.into_inner());
        let p = self.dir.join("items.jsonl");
        let len = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        let mut count = match cache.get(&p) {
            Some(&(l, c)) if l == len => c,
            _ => count_lines(&p),
        };
        let mut out = Vec::with_capacity(items.len() * 400);
        for it in items.iter_mut() {
            count += 1;
            it.id = format!("{}-{:06}", self.info.id, count);
            serde_json::to_writer(&mut out, it).unwrap();
            out.push(b'\n');
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(io_err(&p))?;
        f.write_all(&out).map_err(io_err(&p))?;
        f.sync_data().map_err(io_err(&p))?;
        cache.insert(p, (len + out.len() as u64, count));
        Ok(items)
    }

    // ------------------------------------------------------------- files

    /// A free path under the case folder for `rel` ("evidence/carved/Photos/a.jpg"),
    /// adding " (2)", " (3)"… before the extension if it is taken.
    pub fn unique_path(&self, rel: &str) -> PathBuf {
        let p = self.path(rel);
        if !p.exists() {
            return p;
        }
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let ext = p
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        let parent = p.parent().map(Path::to_path_buf).unwrap_or_default();
        (2..)
            .map(|i| parent.join(format!("{stem} ({i}){ext}")))
            .find(|c| !c.exists())
            .unwrap()
    }

    /// Copies `data` to a new file at `rel` (made unique), hashing it.
    pub fn store(&self, rel: &str, data: &mut dyn Read) -> Result<FileRef> {
        let p = self.unique_path(rel);
        self.store_with(&p, |w| io::copy(data, w).map(|_| ()))
    }

    /// Creates the file at `path` (inside the case), lets `fill` write it, and
    /// returns its reference and hashes.
    pub fn store_with(
        &self,
        path: &Path,
        fill: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> Result<FileRef> {
        if let Some(d) = path.parent() {
            fs::create_dir_all(d).map_err(io_err(d))?;
        }
        let f = File::create(path).map_err(io_err(path))?;
        let mut w = HashingWriter::new(io::BufWriter::with_capacity(1 << 20, f));
        fill(&mut w).map_err(io_err(path))?;
        let (inner, digests) = w.finish();
        inner
            .into_inner()
            .map_err(|e| CaseError::Io(path.display().to_string(), e.into_error()))?
            .sync_all()
            .map_err(io_err(path))?;
        Ok(FileRef {
            path: self.rel(path),
            digests,
        })
    }
}

/// Makes `s` safe as a single Windows/Unix file or folder name.
pub fn sanitize_name(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    while out.ends_with('.') || out.ends_with(' ') {
        out.pop();
    }
    let out = out.trim_start().to_string();
    let mut out = if out.is_empty() { "_".to_string() } else { out };
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.insert(0, '_');
    }
    if out.chars().count() > 150 {
        let ext: String = Path::new(&out)
            .extension()
            .map(|e| e.to_string_lossy().chars().take(12).collect())
            .unwrap_or_default();
        let head: String = out.chars().take(140).collect();
        out = if ext.is_empty() {
            head
        } else {
            format!("{head}.{ext}")
        };
    }
    out
}

/// Sanitises each component of a '/'-separated relative path.
pub fn sanitize_rel_path(p: &str) -> String {
    p.split(['/', '\\'])
        .filter(|c| !c.is_empty() && *c != "." && *c != "..")
        .map(sanitize_name)
        .collect::<Vec<_>>()
        .join("/")
}

fn count_lines(p: &Path) -> u64 {
    let Ok(mut f) = File::open(p) else { return 0 };
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    let mut last = b'\n';
    loop {
        match f.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(k) => {
                n += buf[..k].iter().filter(|&&b| b == b'\n').count() as u64;
                last = buf[k - 1];
            }
        }
    }
    if last != b'\n' {
        n += 1;
    }
    n
}

fn last_line(p: &Path) -> Option<String> {
    let mut f = File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let mut back = 4096u64;
    loop {
        let start = len.saturating_sub(back);
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = vec![];
        f.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let trimmed = text.trim_end_matches('\n');
        if let Some(i) = trimmed.rfind('\n') {
            return Some(trimmed[i + 1..].to_string());
        }
        if start == 0 {
            return Some(trimmed.to_string());
        }
        back *= 4;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{ItemKind, ItemState};

    #[test]
    fn chain_detects_tampering() {
        let d = tempfile::tempdir().unwrap();
        let c = Case::create(d.path(), "C-0001", "Test", "Me").unwrap();
        c.log("a", serde_json::json!({"x": 1})).unwrap();
        // A second handle on the same folder must continue the same chain.
        let c2 = Case::open(d.path()).unwrap();
        c2.log("b", serde_json::json!({"y": "é"})).unwrap();
        assert_eq!(c.verify_log().unwrap(), Ok(3));
        let p = d.path().join("audit.log");
        let t = fs::read_to_string(&p)
            .unwrap()
            .replace("\"x\":1", "\"x\":2");
        fs::write(&p, t).unwrap();
        assert_eq!(c.verify_log().unwrap(), Err(2));
    }

    #[test]
    fn ids_continue() {
        let d = tempfile::tempdir().unwrap();
        let c = Case::create(d.path(), "C-0002", "Test", "Me").unwrap();
        let mk = || EvidenceItem::new(ItemKind::Note, ItemState::Live, "Notes", "x");
        let a = c.add_items(vec![mk(), mk()]).unwrap();
        let b = Case::open(d.path()).unwrap().add_items(vec![mk()]).unwrap();
        assert_eq!(a[1].id, "C-0002-000002");
        assert_eq!(b[0].id, "C-0002-000003");
        assert_eq!(c.items().unwrap().len(), 3);
    }

    #[test]
    fn names() {
        assert_eq!(sanitize_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(sanitize_name("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_name("x. "), "x");
        assert_eq!(sanitize_rel_path("../a//b\\c"), "a/b/c");
    }
}
