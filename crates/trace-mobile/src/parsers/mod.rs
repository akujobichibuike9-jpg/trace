//! App parsers: turn extracted phone files into evidence items.
//!
//! Every database is read with `trace_sqlite`, so each parser sees live
//! rows *and* deleted rows recovered from free space, the freelist, the
//! WAL and journals, and maps both the same way. Every database without a
//! dedicated parser still gets a generic deleted-row pass.

mod apps;
mod media;

use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use trace_core::{EvidenceItem, FileRef, ItemKind, ItemState, Progress};
use trace_sqlite::{Database, Row, Table, Value};

pub use media::{photo_gps, PhotoGps};

#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    /// Source name for provenance ("Pixel 7", "Sam's iPhone backup").
    pub source: String,
    /// Case folder: file references are made relative to it.
    pub case_dir: PathBuf,
    /// Where to write files carved out of caches (thumbnail databases).
    pub out_dir: PathBuf,
    /// Read GPS positions from photos.
    pub exif: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct AnalyzeStats {
    pub files: u64,
    pub databases: u64,
    pub items: u64,
    pub deleted: u64,
    pub errors: Vec<String>,
}

pub(crate) struct Ctx<'a> {
    pub opts: &'a AnalyzeOptions,
    #[allow(dead_code)]
    pub progress: &'a dyn Progress,
    emit: &'a mut dyn FnMut(EvidenceItem),
    pub stats: AnalyzeStats,
}

impl Ctx<'_> {
    pub fn emit(&mut self, it: EvidenceItem) {
        self.stats.items += 1;
        self.stats.deleted += it.is_deleted() as u64;
        (self.emit)(it);
    }

    /// An item for a database row: live or recovered, with provenance.
    pub fn row_item(
        &self,
        db: &Db,
        r: &Row,
        kind: ItemKind,
        app: &str,
        title: impl Into<String>,
    ) -> EvidenceItem {
        let state = if r.is_live() {
            ItemState::Live
        } else {
            ItemState::Deleted
        };
        let mut it = EvidenceItem::new(kind, state, app, title)
            .source(&self.opts.source, Some(db.rel.clone()), r.detail())
            .confidence(r.confidence);
        if !r.is_live() {
            it = it.field("recovered from", r.origin.label());
        }
        if r.earlier_version {
            it = it.field("version", "earlier version of an edited record");
        }
        it
    }

    pub fn file_ref(&self, p: &Path) -> Option<FileRef> {
        let d = trace_core::hash::hash_file(p).ok()?;
        let path = match p.strip_prefix(&self.opts.case_dir) {
            Ok(r) => r
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => p.display().to_string(),
        };
        Some(FileRef { path, digests: d })
    }
}

/// A database opened for parsing, with its recovered rows grouped by table.
pub(crate) struct Db {
    pub db: Database,
    pub rel: String,
    pub path: PathBuf,
    recovered: HashMap<String, Vec<Row>>,
}

impl Db {
    pub fn open(path: &Path, rel: &str) -> Option<Db> {
        let db = Database::open(path).ok()?;
        let mut recovered: HashMap<String, Vec<Row>> = HashMap::new();
        for r in db.recovered_rows() {
            if let Some(t) = &r.table {
                recovered.entry(t.to_ascii_lowercase()).or_default().push(r);
            }
        }
        Some(Db {
            db,
            rel: rel.to_string(),
            path: path.to_path_buf(),
            recovered,
        })
    }
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.db.table(name)
    }
    pub fn has(&self, name: &str) -> bool {
        self.db.table(name).is_some()
    }
    /// Live rows then recovered rows of a table.
    pub fn rows(&self, name: &str) -> Vec<Row> {
        let mut v = self.db.live_rows(name);
        if let Some(r) = self.recovered.get(&name.to_ascii_lowercase()) {
            v.extend(r.iter().cloned());
        }
        v
    }
    pub fn recovered_tables(&self) -> impl Iterator<Item = (&String, &Vec<Row>)> {
        self.recovered.iter()
    }
}

/// Column access on a row by name.
pub(crate) struct R<'a> {
    pub t: &'a Table,
    pub r: &'a Row,
}

impl R<'_> {
    pub fn v(&self, c: &str) -> Option<&Value> {
        self.r.get(self.t, c)
    }
    pub fn s(&self, c: &str) -> String {
        self.v(c).map(|v| v.text()).unwrap_or_default()
    }
    pub fn i(&self, c: &str) -> Option<i64> {
        self.v(c).and_then(Value::as_i64)
    }
    pub fn f(&self, c: &str) -> Option<f64> {
        self.v(c).and_then(Value::as_f64)
    }
    pub fn id(&self) -> Option<i64> {
        self.r.rowid.or_else(|| {
            self.t
                .ipk
                .and_then(|i| self.r.values.get(i))
                .and_then(Value::as_i64)
        })
    }
}

pub(crate) fn unix_ms(v: Option<i64>) -> Option<DateTime<Utc>> {
    v.and_then(trace_core::time::from_unix_auto)
}
pub(crate) fn cocoa(v: Option<f64>) -> Option<DateTime<Utc>> {
    v.filter(|x| *x != 0.0)
        .and_then(trace_core::time::from_cocoa)
}

/// Runs every parser over a folder tree of phone files.
pub fn analyze_tree(
    root: &Path,
    opts: &AnalyzeOptions,
    progress: &dyn Progress,
    emit: &mut dyn FnMut(EvidenceItem),
) -> io::Result<AnalyzeStats> {
    progress.message("Listing extracted files");
    let mut files = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => files.push(e.path()),
                _ => {}
            }
        }
    }
    files.sort();
    let mut ctx = Ctx {
        opts,
        progress,
        emit,
        stats: AnalyzeStats {
            files: files.len() as u64,
            ..Default::default()
        },
    };
    progress.set_total(files.len() as u64);
    progress.message(&format!("Analysing {} files", files.len()));
    for (i, p) in files.iter().enumerate() {
        if progress.cancelled() {
            break;
        }
        progress.set_position(i as u64);
        let rel = p
            .strip_prefix(root)
            .unwrap_or(p)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/");
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if name.ends_with("-wal") || name.ends_with("-shm") || name.ends_with("-journal") {
            continue;
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> io::Result<()> {
            if media::handle(&mut ctx, p, &rel, &name)? {
                return Ok(());
            }
            if trace_sqlite::is_sqlite(p) {
                ctx.stats.databases += 1;
                progress.message(&format!("Reading {rel}"));
                if let Some(db) = Db::open(p, &rel) {
                    if !apps::parse(&mut ctx, &db, &name) {
                        generic(&mut ctx, &db);
                    }
                }
            }
            Ok(())
        }));
        match r {
            Ok(Ok(())) => {}
            Ok(Err(e)) => ctx.stats.errors.push(format!("{rel}: {e}")),
            Err(_) => {
                progress.warn(&format!("{rel}: could not be parsed"));
                ctx.stats.errors.push(format!("{rel}: parser error"));
            }
        }
    }
    progress.set_position(files.len() as u64);
    Ok(ctx.stats)
}

/// App name from a path: Android package or iOS app domain, else file name.
pub(crate) fn app_from_path(rel: &str) -> String {
    for part in rel.split('/') {
        if let Some(d) = part
            .strip_prefix("AppDomainGroup-group.")
            .or_else(|| part.strip_prefix("AppDomain-"))
            .or_else(|| part.strip_prefix("AppDomainPlugin-"))
        {
            return d.to_string();
        }
    }
    let parts: Vec<&str> = rel.split('/').collect();
    for i in 0..parts.len().saturating_sub(2) {
        if matches!(parts[i], "data" | "0" | "user_de" | "media")
            && parts[i + 1].contains('.')
            && !parts[i + 1].contains(' ')
        {
            return parts[i + 1].to_string();
        }
    }
    parts.last().map(|s| s.to_string()).unwrap_or_default()
}

/// Deleted rows of a database no dedicated parser knows.
fn generic(ctx: &mut Ctx, db: &Db) {
    let app = app_from_path(&db.rel);
    let mut items = vec![];
    for (table, rows) in db.recovered_tables() {
        let Some(t) = db.table(table) else { continue };
        if t.name.starts_with("sqlite_") || t.name.starts_with("android_metadata") {
            continue;
        }
        for r in rows {
            let parts: Vec<String> = t
                .columns
                .iter()
                .zip(&r.values)
                .filter(|(_, v)| !v.is_null() && !matches!(v, Value::Blob(_)))
                .map(|(c, v)| {
                    let s = v.text();
                    let s: String = s.chars().take(120).collect();
                    format!("{c}: {s}")
                })
                .collect();
            if parts.is_empty() {
                continue;
            }
            let body: String = parts.join(" · ").chars().take(400).collect();
            let mut it = ctx
                .row_item(
                    db,
                    r,
                    ItemKind::Record,
                    &app,
                    format!("Deleted row · {}", t.name),
                )
                .body(body)
                .field("table", t.name.clone());
            // Pick a plausible time column.
            for (c, v) in t.columns.iter().zip(&r.values) {
                let lc = c.to_ascii_lowercase();
                if lc.contains("date") || lc.contains("time") || lc.ends_with("_at") {
                    let ts = match v {
                        Value::Integer(i) => unix_ms(Some(*i)).or_else(|| cocoa(Some(*i as f64))),
                        Value::Real(f) => cocoa(Some(*f)),
                        _ => None,
                    };
                    if ts.is_some() {
                        it = it.at(ts);
                        break;
                    }
                }
            }
            items.push(it);
        }
    }
    for it in items {
        ctx.emit(it);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_names() {
        assert_eq!(
            super::app_from_path("fs/data/data/com.whatsapp/databases/msgstore.db"),
            "com.whatsapp"
        );
        assert_eq!(
            super::app_from_path("AppDomain-com.burbn.instagram/Library/x.sqlite"),
            "com.burbn.instagram"
        );
        assert_eq!(super::app_from_path("misc/foo.db"), "foo.db");
    }
}
