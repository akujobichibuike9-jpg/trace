//! Forensic SQLite reader.
//!
//! Reads a database file byte by byte (no SQLite library involved, nothing
//! is written) and returns:
//!
//! * **live rows**, as SQLite would see them, including committed pages
//!   still waiting in the write-ahead log;
//! * **recovered rows** that are no longer part of any table:
//!   - deleted cells in *freeblocks* inside table pages (their first four
//!     bytes are overwritten, so the record header is rebuilt from the
//!     table's schema),
//!   - cells left in the *unallocated* gap of a page,
//!   - whole pages on the *freelist*,
//!   - every page version in the *WAL*, committed or not, and main-file
//!     pages that the WAL has superseded,
//!   - original pages saved in a *rollback journal*.
//!
//! Recovered rows that are identical to a live row are dropped; rows whose
//! rowid is still live with different values are flagged as earlier versions.

mod record;

pub use record::{parse_record, varint, Encoding, Value};

use record::{decode_body, plausible_text, serial_len, varint_len};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a SQLite database")]
    NotSqlite,
    #[error("damaged database: {0}")]
    Corrupt(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub name: String,
    pub columns: Vec<String>,
    /// Declared column types ("INTEGER", "TEXT", "").
    pub types: Vec<String>,
    pub root: u32,
    pub without_rowid: bool,
    /// Index of the INTEGER PRIMARY KEY column (stored as NULL, value = rowid).
    pub ipk: Option<usize>,
}

impl Table {
    pub fn col(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case(name))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Origin {
    Live,
    /// Deleted cell inside a freeblock of a table page.
    Freeblock,
    /// Cell left in the unallocated gap of a page.
    Unallocated,
    /// Page on the freelist (or not part of any table).
    FreelistPage,
    /// A page version stored in the write-ahead log.
    Wal {
        frame: u32,
        committed: bool,
    },
    /// Older main-file page replaced by a WAL frame.
    Superseded,
    /// Original page saved in a rollback journal.
    Journal,
}

impl Origin {
    pub fn label(&self) -> String {
        match self {
            Origin::Live => "live".into(),
            Origin::Freeblock => "freeblock".into(),
            Origin::Unallocated => "unallocated space".into(),
            Origin::FreelistPage => "freelist page".into(),
            Origin::Wal {
                frame,
                committed: true,
            } => format!("WAL frame {frame}"),
            Origin::Wal {
                frame,
                committed: false,
            } => format!("WAL frame {frame} (uncommitted or old)"),
            Origin::Superseded => "main file page replaced by WAL".into(),
            Origin::Journal => "rollback journal".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    pub table: Option<String>,
    pub rowid: Option<i64>,
    /// One value per column of `table` (padded with NULL).
    pub values: Vec<Value>,
    pub origin: Origin,
    pub page: u32,
    pub offset: u32,
    pub confidence: u8,
    /// The rowid is still live but with different values: this is an
    /// earlier version of an edited row, not a deleted one.
    pub earlier_version: bool,
}

impl Row {
    pub fn get<'a>(&'a self, t: &Table, col: &str) -> Option<&'a Value> {
        t.col(col)
            .and_then(|i| self.values.get(i))
            .filter(|v| !v.is_null())
    }
    pub fn is_live(&self) -> bool {
        self.origin == Origin::Live
    }
    /// "freeblock, page 40 offset 812 · message".
    pub fn detail(&self) -> String {
        let t = self.table.as_deref().unwrap_or("?");
        match self.origin {
            Origin::Live => format!(
                "page {} · {t} rowid {}",
                self.page,
                self.rowid.map(|r| r.to_string()).unwrap_or_default()
            ),
            _ => format!(
                "{}{}, page {} offset {} · {t}",
                self.origin.label(),
                if self.earlier_version {
                    " (earlier version)"
                } else {
                    ""
                },
                self.page,
                self.offset
            ),
        }
    }
}

#[derive(Clone, Copy)]
enum PageSrc {
    Wal(usize),
}

struct Frame {
    index: u32,
    page: u32,
    data: usize,
    committed: bool,
}

pub struct Database {
    main: Vec<u8>,
    wal: Vec<u8>,
    journal: Vec<u8>,
    page_size: usize,
    usable: usize,
    enc: Encoding,
    frames: Vec<Frame>,
    view: HashMap<u32, PageSrc>,
    pub tables: Vec<Table>,
    owner: HashMap<u32, usize>,
    index_pages: HashSet<u32>,
    freelist: Vec<u32>,
    page_count: u32,
}

const LEAF: u8 = 0x0D;
const INTERIOR: u8 = 0x05;

impl Database {
    /// Opens `path` plus `path-wal` and `path-journal` if present.
    pub fn open(path: &Path) -> Result<Database, Error> {
        let main = std::fs::read(path)?;
        let side = |suffix: &str| {
            let mut p = path.as_os_str().to_owned();
            p.push(suffix);
            std::fs::read(p).unwrap_or_default()
        };
        Database::from_bytes(main, side("-wal"), side("-journal"))
    }

    pub fn from_bytes(main: Vec<u8>, wal: Vec<u8>, journal: Vec<u8>) -> Result<Database, Error> {
        let has_main = main.len() >= 100 && main.starts_with(b"SQLite format 3\0");
        let wal_ok = wal.len() >= 32 && matches!(be32(&wal, 0), 0x377f_0682 | 0x377f_0683);
        if !has_main && !wal_ok {
            return Err(Error::NotSqlite);
        }
        let page_size = if has_main {
            match u16::from_be_bytes([main[16], main[17]]) {
                1 => 65536,
                n => n as usize,
            }
        } else {
            be32(&wal, 8) as usize
        };
        if !(512..=65536).contains(&page_size) || !page_size.is_power_of_two() {
            return Err(Error::Corrupt(format!("page size {page_size}")));
        }
        let reserved = if has_main { main[20] as usize } else { 0 };
        let mut db = Database {
            usable: page_size - reserved,
            page_size,
            enc: Encoding::Utf8,
            frames: vec![],
            view: HashMap::new(),
            tables: vec![],
            owner: HashMap::new(),
            index_pages: HashSet::new(),
            freelist: vec![],
            page_count: 0,
            main,
            wal: if wal_ok { wal } else { vec![] },
            journal,
        };
        db.read_wal();
        let p1 = db
            .page(1)
            .ok_or_else(|| Error::Corrupt("no page 1".into()))?
            .to_vec();
        db.enc = match be32(&p1, 56) {
            2 => Encoding::Utf16Le,
            3 => Encoding::Utf16Be,
            _ => Encoding::Utf8,
        };
        let main_pages = (db.main.len() / page_size) as u32;
        let wal_max = db
            .frames
            .iter()
            .filter(|f| f.committed)
            .map(|f| f.page)
            .max()
            .unwrap_or(0);
        db.page_count = main_pages.max(wal_max).max(be32(&p1, 28));
        db.read_schema();
        db.map_pages();
        Ok(db)
    }

    fn read_wal(&mut self) {
        if self.wal.is_empty() || be32(&self.wal, 8) as usize != self.page_size {
            return;
        }
        let big = be32(&self.wal, 0) & 1 == 1;
        let (salt1, salt2) = (be32(&self.wal, 16), be32(&self.wal, 20));
        let mut s = wal_checksum(&self.wal[..24], big, (0, 0));
        let header_ok = s == (be32(&self.wal, 24), be32(&self.wal, 28));
        let fsize = 24 + self.page_size;
        let mut chain_ok = header_ok;
        let mut last_commit = None;
        let mut i = 0usize;
        while 32 + (i + 1) * fsize <= self.wal.len() {
            let o = 32 + i * fsize;
            let fh = &self.wal[o..o + 24];
            let page = be32(fh, 0);
            let salts_ok = be32(fh, 8) == salt1 && be32(fh, 12) == salt2;
            if chain_ok && salts_ok {
                let s1 = wal_checksum(&fh[..8], big, s);
                let s2 = wal_checksum(&self.wal[o + 24..o + fsize], big, s1);
                if s2 == (be32(fh, 16), be32(fh, 20)) {
                    s = s2;
                    if be32(fh, 4) != 0 {
                        last_commit = Some(i);
                    }
                } else {
                    chain_ok = false;
                }
            } else {
                chain_ok = false;
            }
            if page > 0 {
                self.frames.push(Frame {
                    index: i as u32 + 1,
                    page,
                    data: o + 24,
                    committed: false,
                });
            }
            i += 1;
        }
        if let Some(lc) = last_commit {
            for (k, f) in self.frames.iter_mut().enumerate() {
                if (f.index as usize) <= lc + 1 {
                    f.committed = true;
                    self.view.insert(f.page, PageSrc::Wal(k));
                }
            }
        }
    }

    /// Current version of page `n` (1-based).
    pub fn page(&self, n: u32) -> Option<&[u8]> {
        if n == 0 {
            return None;
        }
        match self.view.get(&n) {
            Some(PageSrc::Wal(k)) => {
                let d = self.frames[*k].data;
                Some(&self.wal[d..d + self.page_size])
            }
            _ => self.main_page(n),
        }
    }

    fn main_page(&self, n: u32) -> Option<&[u8]> {
        let s = (n as usize - 1) * self.page_size;
        self.main.get(s..s + self.page_size)
    }

    fn hdr(n: u32) -> usize {
        if n == 1 {
            100
        } else {
            0
        }
    }

    pub fn encoding(&self) -> Encoding {
        self.enc
    }

    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
    }

    // ------------------------------------------------------------ b-trees

    fn local_size(&self, p: usize) -> usize {
        let u = self.usable;
        let x = u - 35;
        if p <= x {
            return p;
        }
        let m = ((u - 12) * 32 / 255) - 23;
        let k = m + ((p - m) % (u - 4));
        if k <= x {
            k
        } else {
            m
        }
    }

    /// Payload of the table-leaf cell at `off`, following overflow pages.
    fn leaf_payload(
        &self,
        page: &[u8],
        off: usize,
        pages: &mut Vec<u32>,
    ) -> Option<(i64, Vec<u8>)> {
        let (p, l1) = varint(page, off)?;
        let (rowid, l2) = varint(page, off + l1)?;
        let p = p as usize;
        if p > 1 << 30 {
            return None;
        }
        let start = off + l1 + l2;
        let local = self.local_size(p);
        let mut out = page.get(start..start + local)?.to_vec();
        if local < p {
            let mut next = be32(page.get(start + local..start + local + 4)?, 0);
            let mut guard = 0;
            while out.len() < p && next != 0 && guard < 1_000_000 {
                let ov = self.page(next)?;
                pages.push(next);
                let take = (p - out.len()).min(self.usable - 4);
                out.extend_from_slice(&ov[4..4 + take]);
                next = be32(ov, 0);
                guard += 1;
            }
            out.truncate(p);
        }
        Some((rowid as i64, out))
    }

    /// Walks a table b-tree: calls `f(page, cell offset, rowid, payload)`;
    /// records every page visited in `pages`.
    fn walk_table(
        &self,
        root: u32,
        pages: &mut Vec<u32>,
        f: &mut dyn FnMut(u32, usize, i64, Vec<u8>),
    ) {
        let mut stack = vec![root];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) || seen.len() > 10_000_000 {
                continue;
            }
            let Some(pg) = self.page(n) else { continue };
            pages.push(n);
            let h = Self::hdr(n);
            let kind = pg[h];
            let ncells = be16(pg, h + 3) as usize;
            match kind {
                LEAF => {
                    for i in 0..ncells {
                        let Some(c) = pg.get(h + 8 + i * 2..h + 10 + i * 2) else {
                            break;
                        };
                        let off = u16::from_be_bytes([c[0], c[1]]) as usize;
                        if let Some((rowid, payload)) = self.leaf_payload(pg, off, pages) {
                            f(n, off, rowid, payload);
                        }
                    }
                }
                INTERIOR => {
                    stack.push(be32(pg, h + 8));
                    for i in (0..ncells).rev() {
                        let Some(c) = pg.get(h + 12 + i * 2..h + 14 + i * 2) else {
                            break;
                        };
                        let off = u16::from_be_bytes([c[0], c[1]]) as usize;
                        if let Some(ch) = pg.get(off..off + 4) {
                            stack.push(be32(ch, 0));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Pages of an index b-tree (to keep them out of row recovery).
    fn walk_index(&self, root: u32, out: &mut HashSet<u32>) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if !out.insert(n) || out.len() > 10_000_000 {
                continue;
            }
            let Some(pg) = self.page(n) else { continue };
            let h = Self::hdr(n);
            if pg[h] == 0x02 {
                stack.push(be32(pg, h + 8));
                for i in 0..be16(pg, h + 3) as usize {
                    let Some(c) = pg.get(h + 12 + i * 2..h + 14 + i * 2) else {
                        break;
                    };
                    let off = u16::from_be_bytes([c[0], c[1]]) as usize;
                    if let Some(ch) = pg.get(off..off + 4) {
                        stack.push(be32(ch, 0));
                    }
                }
            }
        }
    }

    fn read_schema(&mut self) {
        let mut rows = vec![];
        let mut pages = vec![];
        self.walk_table(1, &mut pages, &mut |_, _, _, payload| rows.push(payload));
        let enc = self.enc;
        let mut tables = vec![Table {
            name: "sqlite_master".into(),
            columns: ["type", "name", "tbl_name", "rootpage", "sql"]
                .map(String::from)
                .to_vec(),
            types: vec![
                "TEXT".into(),
                "TEXT".into(),
                "TEXT".into(),
                "INTEGER".into(),
                "TEXT".into(),
            ],
            root: 1,
            without_rowid: false,
            ipk: None,
        }];
        for p in rows {
            let Some((v, _)) = parse_record(&p, enc, 64) else {
                continue;
            };
            if v.len() < 5 {
                continue;
            }
            let (ty, name, root, sql) = (
                v[0].text(),
                v[1].text(),
                v[3].as_i64().unwrap_or(0),
                v[4].text(),
            );
            if root <= 0 {
                continue;
            }
            if ty == "table" {
                let (columns, types, ipk, without_rowid) = parse_create(&sql);
                tables.push(Table {
                    name,
                    columns,
                    types,
                    root: root as u32,
                    without_rowid,
                    ipk,
                });
            } else if ty == "index" {
                let mut set = std::mem::take(&mut self.index_pages);
                self.walk_index(root as u32, &mut set);
                self.index_pages = set;
            }
        }
        self.tables = tables;
    }

    fn map_pages(&mut self) {
        let mut owner = HashMap::new();
        for (i, t) in self.tables.iter().enumerate() {
            if t.without_rowid {
                let mut s = HashSet::new();
                self.walk_index(t.root, &mut s);
                self.index_pages.extend(s);
                continue;
            }
            let mut pages = vec![];
            self.walk_table(t.root, &mut pages, &mut |_, _, _, _| {});
            for p in pages {
                owner.entry(p).or_insert(i);
            }
        }
        self.owner = owner;
        // Freelist: trunk pages and their leaf pages.
        let mut list = vec![];
        if let Some(p1) = self.page(1) {
            let mut trunk = be32(p1, 32);
            let mut seen = HashSet::new();
            while trunk != 0 && seen.insert(trunk) && trunk <= self.page_count {
                list.push(trunk);
                let Some(t) = self.page(trunk) else { break };
                let n = (be32(t, 4) as usize).min((self.usable - 8) / 4);
                for i in 0..n {
                    list.push(be32(t, 8 + i * 4));
                }
                trunk = be32(t, 0);
            }
        }
        self.freelist = list;
    }

    // ------------------------------------------------------------ live rows

    fn finish_values(&self, t: &Table, rowid: i64, mut v: Vec<Value>) -> Vec<Value> {
        v.resize(t.columns.len().max(v.len()), Value::Null);
        if let Some(i) = t.ipk {
            if v[i].is_null() {
                v[i] = Value::Integer(rowid);
            }
        }
        v
    }

    pub fn live_rows(&self, table: &str) -> Vec<Row> {
        let Some(t) = self.table(table) else {
            return vec![];
        };
        if t.without_rowid {
            return vec![];
        }
        let mut out = vec![];
        let mut pages = vec![];
        self.walk_table(t.root, &mut pages, &mut |page, off, rowid, payload| {
            if let Some((v, _)) = parse_record(&payload, self.enc, 4096) {
                out.push(Row {
                    table: Some(t.name.clone()),
                    rowid: Some(rowid),
                    values: self.finish_values(t, rowid, v),
                    origin: Origin::Live,
                    page,
                    offset: off as u32,
                    confidence: 100,
                    earlier_version: false,
                });
            }
        });
        out
    }

    // ------------------------------------------------------------ recovery

    /// Every recovered (deleted or earlier-version) row, all tables.
    pub fn recovered_rows(&self) -> Vec<Row> {
        let mut found: Vec<Row> = vec![];
        let free: HashSet<u32> = self.freelist.iter().copied().collect();

        // Current pages: freeblocks and unallocated space of table leaves;
        // whole freelist pages and orphan pages.
        for n in 1..=self.page_count {
            let Some(pg) = self.page(n) else { continue };
            if self.index_pages.contains(&n) {
                continue;
            }
            match self.owner.get(&n) {
                Some(&ti) => {
                    if pg[Self::hdr(n)] == LEAF {
                        self.scan_free_space(pg, n, Some(ti), Origin::Freeblock, &mut found);
                    }
                }
                None => {
                    let is_trunk = free.contains(&n) && self.freelist_trunk(n);
                    if is_trunk {
                        let cnt = (be32(pg, 4) as usize).min((self.usable - 8) / 4);
                        self.scan_region(
                            pg,
                            8 + cnt * 4,
                            self.usable,
                            n,
                            None,
                            Origin::FreelistPage,
                            85,
                            &mut found,
                        );
                        self.stray_freeblocks(pg, n, &mut found);
                    } else if pg[Self::hdr(n)] == LEAF {
                        self.page_rows(pg, n, None, Origin::FreelistPage, &mut found);
                    } else {
                        self.scan_region(
                            pg,
                            0,
                            self.usable,
                            n,
                            None,
                            Origin::FreelistPage,
                            80,
                            &mut found,
                        );
                        self.stray_freeblocks(pg, n, &mut found);
                    }
                }
            }
        }
        // Every WAL frame, and the main-file pages the WAL replaced.
        for f in &self.frames {
            let pg = &self.wal[f.data..f.data + self.page_size];
            let h = Self::hdr(f.page);
            if pg[h] == LEAF {
                let owner = self.owner.get(&f.page).copied();
                self.page_rows(
                    pg,
                    f.page,
                    owner,
                    Origin::Wal {
                        frame: f.index,
                        committed: f.committed,
                    },
                    &mut found,
                );
            }
        }
        for &n in self.view.keys() {
            if let Some(pg) = self.main_page(n) {
                if pg[Self::hdr(n)] == LEAF {
                    let owner = self.owner.get(&n).copied();
                    self.page_rows(pg, n, owner, Origin::Superseded, &mut found);
                }
            }
        }
        // Rollback journal: original pages from before the last transaction.
        if self.journal.len() >= 28
            && self.journal[..8] == [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]
        {
            let sector = (be32(&self.journal, 20) as usize).max(512);
            let ps = be32(&self.journal, 24) as usize;
            if ps == self.page_size {
                let mut o = sector;
                while o + 4 + ps + 4 <= self.journal.len() {
                    let n = be32(&self.journal, o);
                    let pg = &self.journal[o + 4..o + 4 + ps];
                    if n > 0 && pg[Self::hdr(n)] == LEAF {
                        let owner = self.owner.get(&n).copied();
                        self.page_rows(pg, n, owner, Origin::Journal, &mut found);
                    }
                    o += 4 + ps + 4;
                }
            }
        }
        self.dedupe(found)
    }

    fn freelist_trunk(&self, n: u32) -> bool {
        let mut trunk = self.page(1).map(|p| be32(p, 32)).unwrap_or(0);
        let mut guard = 0;
        while trunk != 0 && guard < 100_000 {
            if trunk == n {
                return true;
            }
            trunk = self.page(trunk).map(|p| be32(p, 0)).unwrap_or(0);
            guard += 1;
        }
        false
    }

    /// All cells of a (former) leaf page plus its free space.
    fn page_rows(
        &self,
        pg: &[u8],
        n: u32,
        owner: Option<usize>,
        origin: Origin,
        out: &mut Vec<Row>,
    ) {
        let h = Self::hdr(n);
        let ncells = be16(pg, h + 3) as usize;
        for i in 0..ncells.min((self.usable - h - 8) / 2) {
            let off = be16(pg, h + 8 + i * 2) as usize;
            if off < h + 8 || off >= self.usable {
                continue;
            }
            let mut ov = vec![];
            let Some((rowid, payload)) = self.leaf_payload(pg, off, &mut ov) else {
                continue;
            };
            let Some((v, _)) = parse_record(&payload, self.enc, 4096) else {
                continue;
            };
            if let Some(t) = self.pick_table(&v, owner) {
                let tb = &self.tables[t];
                out.push(Row {
                    table: Some(tb.name.clone()),
                    rowid: Some(rowid),
                    values: self.finish_values(tb, rowid, v),
                    origin,
                    page: n,
                    offset: off as u32,
                    confidence: 95,
                    earlier_version: false,
                });
            }
        }
        self.scan_free_space(pg, n, owner, origin, out);
    }

    /// Freeblocks and the unallocated gap of a leaf page.
    fn scan_free_space(
        &self,
        pg: &[u8],
        n: u32,
        owner: Option<usize>,
        origin: Origin,
        out: &mut Vec<Row>,
    ) {
        let h = Self::hdr(n);
        let ncells = be16(pg, h + 3) as usize;
        let content = match be16(pg, h + 5) as usize {
            0 => 65536,
            c => c,
        };
        let ptr_end = h + 8 + ncells * 2;
        if ptr_end < content.min(self.usable) {
            let o = if origin == Origin::Freeblock {
                Origin::Unallocated
            } else {
                origin
            };
            self.scan_region(pg, ptr_end, content.min(self.usable), n, owner, o, 85, out);
        }
        let mut fb = be16(pg, h + 1) as usize;
        let mut guard = 0;
        while fb != 0 && fb + 4 <= self.usable && guard < 4096 {
            let size = be16(pg, fb + 2) as usize;
            if size < 4 || fb + size > self.usable {
                break;
            }
            self.freeblock(pg, fb, size, n, owner, origin, true, out);
            fb = be16(pg, fb) as usize;
            guard += 1;
        }
    }

    /// Freelist pages whose page header was wiped still hold freeblocks
    /// (4-byte header: next offset, size). Find them by shape.
    fn stray_freeblocks(&self, pg: &[u8], n: u32, out: &mut Vec<Row>) {
        let mut o = 8;
        while o + 8 < self.usable {
            let next = be16(pg, o) as usize;
            let size = be16(pg, o + 2) as usize;
            let shape = (next == 0 || (next > o + size && next < self.usable))
                && (8..=self.usable - o).contains(&size);
            if shape && (pg[o + 4] != 0 || pg[o + 5] != 0) {
                // Intact cells are found by the page-wide scan; only the
                // rebuilt first cell is wanted here.
                self.freeblock(pg, o, size, n, None, Origin::FreelistPage, false, out);
            }
            o += 1;
        }
    }

    /// Tries to parse a complete cell (payload length, rowid, record) at `off`.
    fn cell_at(
        &self,
        b: &[u8],
        off: usize,
        end: usize,
        max_cols: usize,
    ) -> Option<(i64, Vec<Value>, usize)> {
        let (p, l1) = varint(b, off)?;
        let (rowid, l2) = varint(b, off + l1)?;
        let p = p as usize;
        if p < 2 || rowid == 0 || rowid > 1 << 53 || off + l1 + l2 + p > end {
            return None;
        }
        let rec = &b[off + l1 + l2..off + l1 + l2 + p];
        let (v, used) = parse_record(rec, self.enc, max_cols)?;
        if used != p || v.is_empty() {
            return None;
        }
        Some((rowid as i64, v, l1 + l2 + p))
    }

    #[allow(clippy::too_many_arguments)]
    fn scan_region(
        &self,
        pg: &[u8],
        start: usize,
        end: usize,
        n: u32,
        owner: Option<usize>,
        origin: Origin,
        conf: u8,
        out: &mut Vec<Row>,
    ) {
        let max_cols = self.max_cols(owner);
        let mut off = start;
        while off + 4 < end {
            if pg[off] == 0 {
                off += 1;
                continue;
            }
            if let Some((rowid, v, len)) = self.cell_at(pg, off, end, max_cols) {
                if let Some(t) = self.pick_table(&v, owner) {
                    let tb = &self.tables[t];
                    out.push(Row {
                        table: Some(tb.name.clone()),
                        rowid: Some(rowid),
                        values: self.finish_values(tb, rowid, v),
                        origin,
                        page: n,
                        offset: off as u32,
                        confidence: conf,
                        earlier_version: false,
                    });
                    off += len;
                    continue;
                }
            }
            off += 1;
        }
    }

    fn max_cols(&self, owner: Option<usize>) -> usize {
        match owner {
            Some(t) => self.tables[t].columns.len(),
            None => self
                .tables
                .iter()
                .map(|t| t.columns.len())
                .max()
                .unwrap_or(1),
        }
    }

    /// A freeblock: the cell's first four bytes (payload length, rowid and
    /// usually the record header length) were overwritten by the freeblock
    /// header, so the header is rebuilt from the schema.
    #[allow(clippy::too_many_arguments)]
    fn freeblock(
        &self,
        pg: &[u8],
        fb: usize,
        size: usize,
        n: u32,
        owner: Option<usize>,
        origin: Origin,
        tail: bool,
        out: &mut Vec<Row>,
    ) {
        let frag = &pg[fb..fb + size];
        let candidates: Vec<usize> = match owner {
            Some(t) => vec![t],
            None => (0..self.tables.len())
                .filter(|&i| self.guessable(i))
                .collect(),
        };
        let mut best: Option<(f32, usize, Vec<Value>, usize)> = None; // (score, table, values, end)
        for &ti in &candidates {
            let t = &self.tables[ti];
            let ncols = t.columns.len();
            // a) Header length byte intact at k >= 4.
            for k in 4..=12usize.min(size.saturating_sub(1)) {
                let Some((v, used)) = parse_record(&frag[k..], self.enc, ncols) else {
                    continue;
                };
                if v.is_empty() || v.len() > ncols {
                    continue;
                }
                // The k bytes before must have held varint(P) + varint(rowid).
                let pl = varint_len(used as u64);
                if pl >= k || k - pl > 9 {
                    continue;
                }
                let s = self.score(t, &v);
                if s > 0.0 && best.as_ref().is_none_or(|b| s > b.0) {
                    best = Some((s, ti, v, k + used));
                }
            }
            // b) Header length byte (and maybe the first serial types) lost.
            for k in 1..=3usize {
                if let Some((v, end)) = self.rebuild_header(frag, k, t) {
                    let s = self.score(t, &v) - 0.05;
                    if s > 0.0 && best.as_ref().is_none_or(|b| s > b.0) {
                        best = Some((s, ti, v, end));
                    }
                }
            }
        }
        let mut next = 4;
        if let Some((s, ti, v, end)) = best {
            if s >= 0.6 {
                let tb = &self.tables[ti];
                out.push(Row {
                    table: Some(tb.name.clone()),
                    rowid: None,
                    values: self
                        .finish_values(tb, 0, v)
                        .into_iter()
                        .enumerate()
                        .map(|(i, x)| {
                            if Some(i) == tb.ipk && x == Value::Integer(0) {
                                Value::Null
                            } else {
                                x
                            }
                        })
                        .collect(),
                    origin,
                    page: n,
                    offset: fb as u32,
                    confidence: ((s * 85.0) as u8).min(85),
                    earlier_version: false,
                });
                next = end;
            }
        }
        // Freeblocks merge: more deleted cells may follow, intact.
        if tail && next < size {
            self.scan_region(pg, fb + next, fb + size, n, owner, origin, 85, out);
        }
    }

    /// Rebuilds a record whose header-length byte sat at `k` (< 4, so it
    /// was overwritten). Serial types at positions < 4 are lost too; an
    /// INTEGER PRIMARY KEY column is NULL, and one other lost type can be
    /// solved from the freeblock size.
    fn rebuild_header(&self, frag: &[u8], k: usize, t: &Table) -> Option<(Vec<Value>, usize)> {
        let ncols = t.columns.len();
        let first = k + 1;
        let lost = 4usize.saturating_sub(first).min(ncols);
        let mut types: Vec<Option<u64>> = vec![None; lost];
        let mut p = first + lost;
        while types.len() < ncols {
            let (ty, l) = varint(frag, p)?;
            serial_len(ty)?;
            types.push(Some(ty));
            p += l;
        }
        let header_len = p - k;
        if varint_len(header_len as u64) != 1 {
            return None;
        }
        let mut unknown = vec![];
        for (i, ty) in types.iter_mut().enumerate() {
            if ty.is_none() {
                if Some(i) == t.ipk {
                    *ty = Some(0);
                } else {
                    unknown.push(i);
                }
            }
        }
        let known: usize = types
            .iter()
            .flatten()
            .map(|&x| serial_len(x).unwrap_or(0))
            .sum();
        let avail = frag.len().checked_sub(p)?;
        match unknown.len() {
            0 => {}
            1 => {
                let len = avail.checked_sub(known)?;
                let i = unknown[0];
                let aff = affinity(&t.types[i]);
                types[i] = Some(match (aff, len) {
                    (_, 0) => 0,
                    ('I', 1) => 1,
                    ('I', 2) => 2,
                    ('I', 3) => 3,
                    ('I', 4) => 4,
                    ('I', 6) => 5,
                    ('I', 8) => 6,
                    ('R', 8) => 7,
                    ('B', l) => (l * 2 + 12) as u64,
                    (_, l) => (l * 2 + 13) as u64,
                });
            }
            _ => return None,
        }
        let types: Vec<u64> = types.into_iter().map(|x| x.unwrap()).collect();
        let (v, end) = decode_body(frag, p, &types, self.enc)?;
        if unknown.is_empty() && end > frag.len() {
            return None;
        }
        Some((v, end))
    }

    /// How well values fit a table's declared types (0..1); 0 = reject.
    fn score(&self, t: &Table, v: &[Value]) -> f32 {
        if v.is_empty() || v.len() > t.columns.len() {
            return 0.0;
        }
        let mut good = 0usize;
        let mut nonnull = 0usize;
        for (i, x) in v.iter().enumerate() {
            let aff = affinity(t.types.get(i).map(String::as_str).unwrap_or(""));
            if let Value::Text(s) = x {
                if !plausible_text(s) {
                    return 0.0;
                }
            }
            if !x.is_null() && !matches!(x, Value::Integer(0)) {
                nonnull += 1;
            }
            let ok = match (aff, x) {
                (_, Value::Null) => true,
                ('I', Value::Integer(_)) => true,
                ('R', Value::Real(_) | Value::Integer(_)) => true,
                ('T', Value::Text(_)) => true,
                ('B', Value::Blob(_)) => true,
                ('N', _) => true,
                _ => false,
            };
            good += ok as usize;
        }
        if nonnull == 0 {
            return 0.0;
        }
        // Rows with columns missing (added by ALTER TABLE later) score lower.
        let cover = v.len() as f32 / t.columns.len() as f32;
        (good as f32 / v.len() as f32) * (0.7 + 0.3 * cover)
    }

    /// Tables a record of unknown origin may be assigned to: not SQLite's
    /// own, and with at least one declared column type to check against.
    fn guessable(&self, i: usize) -> bool {
        let t = &self.tables[i];
        !t.without_rowid
            && !t.name.starts_with("sqlite_")
            && t.types.iter().any(|ty| affinity(ty) != 'N')
    }

    /// Table a recovered record belongs to: the page owner if known, else
    /// the best-fitting table with the same column count.
    fn pick_table(&self, v: &[Value], owner: Option<usize>) -> Option<usize> {
        if let Some(t) = owner {
            return (self.score(&self.tables[t], v) >= 0.5).then_some(t);
        }
        let mut best: Option<(f32, usize)> = None;
        for (i, t) in self.tables.iter().enumerate() {
            if !self.guessable(i) || t.columns.len() != v.len() {
                continue;
            }
            let s = self.score(t, v);
            if s >= 0.75 && best.is_none_or(|b| s > b.0) {
                best = Some((s, i));
            }
        }
        best.map(|b| b.1)
    }

    fn dedupe(&self, found: Vec<Row>) -> Vec<Row> {
        let key = |table: &Option<String>, v: &[Value], skip: Option<usize>| -> Vec<u8> {
            let mut k = table.clone().unwrap_or_default().into_bytes();
            k.push(0);
            for (i, x) in v.iter().enumerate() {
                if Some(i) != skip {
                    x.key(&mut k);
                }
            }
            k
        };
        let mut live_vals: HashSet<Vec<u8>> = HashSet::new();
        let mut live_ids: HashMap<(String, i64), ()> = HashMap::new();
        for t in &self.tables[1..] {
            for r in self.live_rows(&t.name) {
                live_vals.insert(key(&r.table, &r.values, t.ipk));
                if let Some(id) = r.rowid {
                    live_ids.insert((t.name.clone(), id), ());
                }
            }
        }
        let mut seen = HashSet::new();
        let mut out = vec![];
        for mut r in found {
            let ipk = r
                .table
                .as_deref()
                .and_then(|n| self.table(n))
                .and_then(|t| t.ipk);
            let k = key(&r.table, &r.values, ipk);
            if live_vals.contains(&k) || !seen.insert(k) {
                continue;
            }
            if let (Some(t), Some(id)) = (&r.table, r.rowid) {
                r.earlier_version = live_ids.contains_key(&(t.clone(), id));
            }
            out.push(r);
        }
        out
    }
}

/// SQLite type affinity of a declared type: I, T, B, R or N.
fn affinity(decl: &str) -> char {
    let d = decl.to_ascii_uppercase();
    if d.contains("INT") {
        'I'
    } else if d.contains("CHAR") || d.contains("CLOB") || d.contains("TEXT") {
        'T'
    } else if d.contains("BLOB") {
        'B'
    } else if d.contains("REAL") || d.contains("FLOA") || d.contains("DOUB") {
        'R'
    } else if d.is_empty() {
        'N'
    } else {
        'N'
    }
}

/// Column names and types from a CREATE TABLE statement.
fn parse_create(sql: &str) -> (Vec<String>, Vec<String>, Option<usize>, bool) {
    let Some(open) = sql.find('(') else {
        return (vec![], vec![], None, false);
    };
    let mut depth = 0i32;
    let mut close = sql.len();
    let mut quote: Option<char> = None;
    for (i, c) in sql[open..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '[') => quote = Some(']'),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    close = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    let body = &sql[open + 1..close.min(sql.len())];
    let tail = sql.get(close + 1..).unwrap_or("").to_ascii_uppercase();
    let without_rowid = tail.contains("WITHOUT") && tail.contains("ROWID");
    // Split on top-level commas.
    let mut parts = vec![];
    let mut cur = String::new();
    let mut depth = 0;
    let mut quote: Option<char> = None;
    for c in body.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '[') => quote = Some(']'),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    parts.push(cur);
    let mut cols = vec![];
    let mut types = vec![];
    let mut ipk = None;
    let mut table_pk: Option<String> = None;
    for p in parts {
        let p = p.trim();
        let up = p.to_ascii_uppercase();
        let first = up.split_whitespace().next().unwrap_or("");
        if ["PRIMARY", "UNIQUE", "CHECK", "FOREIGN", "CONSTRAINT"].contains(&first) {
            if first == "PRIMARY" {
                if let (Some(a), Some(b)) = (p.find('('), p.rfind(')')) {
                    let inner = &p[a + 1..b];
                    if !inner.contains(',') {
                        table_pk = Some(unquote(inner.split_whitespace().next().unwrap_or("")));
                    }
                }
            }
            continue;
        }
        if p.is_empty() {
            continue;
        }
        let (name, rest) = split_name(p);
        let ty: String = rest
            .split_whitespace()
            .take_while(|w| {
                let u = w.to_ascii_uppercase();
                ![
                    "PRIMARY",
                    "NOT",
                    "NULL",
                    "DEFAULT",
                    "UNIQUE",
                    "CHECK",
                    "REFERENCES",
                    "COLLATE",
                    "CONSTRAINT",
                    "GENERATED",
                    "AS",
                ]
                .contains(&u.as_str())
            })
            .collect::<Vec<_>>()
            .join(" ");
        let rest_up = rest.to_ascii_uppercase();
        if ty.eq_ignore_ascii_case("INTEGER")
            && rest_up.contains("PRIMARY KEY")
            && !rest_up.contains("DESC")
        {
            ipk = Some(cols.len());
        }
        cols.push(name);
        types.push(ty);
    }
    if ipk.is_none() {
        if let Some(pk) = table_pk {
            if let Some(i) = cols.iter().position(|c| c.eq_ignore_ascii_case(&pk)) {
                if types[i].eq_ignore_ascii_case("INTEGER") {
                    ipk = Some(i);
                }
            }
        }
    }
    if without_rowid {
        ipk = None;
    }
    (cols, types, ipk, without_rowid)
}

fn split_name(p: &str) -> (String, &str) {
    let p = p.trim_start();
    let close = match p.chars().next() {
        Some('"') => Some('"'),
        Some('`') => Some('`'),
        Some('[') => Some(']'),
        Some('\'') => Some('\''),
        _ => None,
    };
    if let Some(c) = close {
        if let Some(end) = p[1..].find(c) {
            return (p[1..1 + end].to_string(), &p[end + 2..]);
        }
    }
    let end = p.find(char::is_whitespace).unwrap_or(p.len());
    (p[..end].to_string(), &p[end..])
}

fn unquote(s: &str) -> String {
    s.trim_matches(|c| matches!(c, '"' | '`' | '[' | ']' | '\''))
        .to_string()
}

fn be16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2)
        .map(|x| u16::from_be_bytes([x[0], x[1]]))
        .unwrap_or(0)
}
fn be32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4)
        .map(|x| u32::from_be_bytes(x.try_into().unwrap()))
        .unwrap_or(0)
}

fn wal_checksum(data: &[u8], big: bool, init: (u32, u32)) -> (u32, u32) {
    let (mut s0, mut s1) = init;
    for c in data.chunks_exact(8) {
        let (x0, x1) = if big {
            (
                u32::from_be_bytes(c[..4].try_into().unwrap()),
                u32::from_be_bytes(c[4..].try_into().unwrap()),
            )
        } else {
            (
                u32::from_le_bytes(c[..4].try_into().unwrap()),
                u32::from_le_bytes(c[4..].try_into().unwrap()),
            )
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

/// Quick check for the SQLite header.
pub fn is_sqlite(path: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok()
        && &b == b"SQLite format 3\0"
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_table_parsing() {
        let (c, t, ipk, wr) = parse_create(
            r#"CREATE TABLE "message" (_id INTEGER PRIMARY KEY AUTOINCREMENT, "chat_row_id" INTEGER NOT NULL, text_data TEXT, [from me] INTEGER DEFAULT (0), CONSTRAINT x UNIQUE(chat_row_id, text_data))"#,
        );
        assert_eq!(c, vec!["_id", "chat_row_id", "text_data", "from me"]);
        assert_eq!(t, vec!["INTEGER", "INTEGER", "TEXT", "INTEGER"]);
        assert_eq!((ipk, wr), (Some(0), false));
        let (_, _, ipk, wr) =
            parse_create("CREATE TABLE k(a TEXT, b INT, PRIMARY KEY(a)) WITHOUT ROWID");
        assert_eq!((ipk, wr), (None, true));
        let (_, _, ipk, _) = parse_create("CREATE TABLE z(id INTEGER, v TEXT, PRIMARY KEY(id))");
        assert_eq!(ipk, Some(0));
    }
}
