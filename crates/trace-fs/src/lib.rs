//! Deleted file recovery from the file system's own records.
//!
//! * **FAT12/16/32**: directory entries marked `0xE5`, with long names
//!   rebuilt from their (also deleted) LFN entries and verified by checksum.
//! * **exFAT**: directory entry sets with the in-use bit cleared, verified
//!   by the set checksum.
//! * **NTFS**: MFT records no longer in use, with full paths rebuilt from
//!   parent references, resident data, attribute lists and LZNT1-compressed
//!   files.
//!
//! Each deleted file is checked against the current allocation (FAT,
//! exFAT bitmap, NTFS `$Bitmap`) to tell whether its data has since been
//! overwritten. Deleted folders are walked like live ones.

mod exfat;
mod fat;
mod ntfs;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::sync::Arc;
use trace_core::Progress;
use trace_disk::{detect_fs, FsKind, Source};

pub use exfat::ExFat;
pub use fat::Fat;
pub use ntfs::Ntfs;

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("no supported file system (NTFS, FAT or exFAT) found")]
    Unsupported,
    #[error("damaged {0}: {1}")]
    Corrupt(&'static str, String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A contiguous piece of a file's data. `offset` is a byte offset inside
/// the volume; `None` is a sparse (all-zero) piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub offset: Option<u64>,
    pub length: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataStatus {
    /// None of the file's clusters are in use by anything else.
    Intact,
    /// Some of its clusters now belong to other files.
    PartlyOverwritten,
    /// All of its clusters now belong to other files.
    Overwritten,
    /// Could not be determined (no cluster information left).
    Unknown,
}

impl DataStatus {
    pub fn label(self) -> &'static str {
        match self {
            DataStatus::Intact => "intact",
            DataStatus::PartlyOverwritten => "partly overwritten",
            DataStatus::Overwritten => "overwritten",
            DataStatus::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// MFT record number (NTFS) or byte offset of the directory entry (FAT, exFAT).
    pub id: u64,
    /// Full path from the volume root, '/'-separated, without a leading slash.
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub deleted: bool,
    pub created: Option<DateTime<Utc>>,
    pub modified: Option<DateTime<Utc>>,
    pub accessed: Option<DateTime<Utc>>,
    pub runs: Vec<Run>,
    /// Data stored inside the record itself (small NTFS files).
    pub resident: Option<Vec<u8>>,
    pub status: DataStatus,
    /// Extra facts: "assumed contiguous", "compressed", "orphan".
    pub note: String,
    #[serde(skip)]
    pub(crate) compressed: Option<u64>,
}

impl Entry {
    pub(crate) fn new(id: u64, path: String, name: String) -> Entry {
        Entry {
            id,
            path,
            name,
            is_dir: false,
            size: 0,
            deleted: false,
            created: None,
            modified: None,
            accessed: None,
            runs: vec![],
            resident: None,
            status: DataStatus::Intact,
            note: String::new(),
            compressed: None,
        }
    }

    /// Byte offset of the first data run on the volume.
    pub fn first_offset(&self) -> Option<u64> {
        self.runs.iter().find_map(|r| r.offset)
    }

    /// The folder part of `path` ("" for the root).
    pub fn folder(&self) -> &str {
        self.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
    }
}

pub trait FileSystem: Send + Sync {
    fn kind(&self) -> FsKind;
    /// Volume label, if any.
    fn label(&self) -> String;
    fn cluster_size(&self) -> u64;
    fn source(&self) -> &dyn Source;

    /// Calls `f` for every file and folder, live and deleted.
    fn walk(&self, progress: &dyn Progress, f: &mut dyn FnMut(Entry)) -> io::Result<()>;

    /// Unallocated byte ranges of the volume (offset, length), for carving
    /// free space only.
    fn unallocated(&self) -> io::Result<Vec<(u64, u64)>>;

    /// Writes the entry's data (up to its size) to `out`. Returns bytes written.
    fn read(&self, e: &Entry, out: &mut dyn Write) -> io::Result<u64> {
        read_runs(self.source(), e, out)
    }
}

/// Copies an entry's runs (or resident data) to `out`, truncated to its size.
pub fn read_runs(src: &dyn Source, e: &Entry, out: &mut dyn Write) -> io::Result<u64> {
    if let Some(r) = &e.resident {
        let n = (e.size as usize).min(r.len());
        out.write_all(&r[..n])?;
        return Ok(n as u64);
    }
    let mut left = e.size;
    let mut buf = vec![0u8; 1 << 20];
    for run in &e.runs {
        let mut take = run.length.min(left);
        let mut pos = run.offset;
        while take > 0 {
            let n = (buf.len() as u64).min(take) as usize;
            match pos {
                Some(p) => {
                    let got = src.read_lenient(p, &mut buf[..n])?;
                    buf[got..n].fill(0);
                    pos = Some(p + n as u64);
                }
                None => buf[..n].fill(0),
            }
            out.write_all(&buf[..n])?;
            take -= n as u64;
            left -= n as u64;
        }
        if left == 0 {
            break;
        }
    }
    Ok(e.size - left)
}

/// Opens the file system on `src` (a partition or a superfloppy volume).
pub fn open(src: Arc<dyn Source>) -> Result<Box<dyn FileSystem>, FsError> {
    let mut boot = vec![0u8; 512];
    src.read_exact_at(0, &mut boot)?;
    Ok(match detect_fs(&boot) {
        FsKind::Ntfs => Box::new(Ntfs::open(src)?),
        FsKind::ExFat => Box::new(ExFat::open(src)?),
        FsKind::Fat12 | FsKind::Fat16 | FsKind::Fat32 => Box::new(Fat::open(src)?),
        FsKind::Unknown => return Err(FsError::Unsupported),
    })
}

/// Classifies a deleted file's clusters against current allocation.
/// `allocated_at` answers for the cluster holding a volume byte offset.
pub(crate) fn status_of(
    runs: &[Run],
    cluster: u64,
    allocated_at: &dyn Fn(u64) -> bool,
) -> DataStatus {
    let (mut total, mut used) = (0u64, 0u64);
    for r in runs {
        let Some(off) = r.offset else { continue };
        let n = r.length.div_ceil(cluster);
        for k in 0..n {
            total += 1;
            used += allocated_at(off + k * cluster) as u64;
        }
    }
    match (total, used) {
        (0, _) => DataStatus::Unknown,
        (_, 0) => DataStatus::Intact,
        (t, u) if u == t => DataStatus::Overwritten,
        _ => DataStatus::PartlyOverwritten,
    }
}

/// Merges sorted cluster numbers into byte runs.
pub(crate) fn clusters_to_runs(
    clusters: &[u64],
    cluster_offset: &dyn Fn(u64) -> u64,
    cluster: u64,
    size: u64,
) -> Vec<Run> {
    let mut runs: Vec<Run> = vec![];
    let mut left = size;
    for &c in clusters {
        if left == 0 {
            break;
        }
        let off = cluster_offset(c);
        let len = cluster.min(left);
        left -= len;
        match runs.last_mut() {
            Some(r) if r.offset.map(|o| o + r.length) == Some(off) => r.length += len,
            _ => runs.push(Run {
                offset: Some(off),
                length: len,
            }),
        }
    }
    runs
}

/// Free ranges from an allocation predicate over clusters `first..first+count`.
pub(crate) fn free_ranges(
    count: u64,
    allocated: &dyn Fn(u64) -> bool,
    offset_of: &dyn Fn(u64) -> u64,
    cluster: u64,
) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = vec![];
    for i in 0..count {
        if allocated(i) {
            continue;
        }
        let off = offset_of(i);
        match out.last_mut() {
            Some(l) if l.0 + l.1 == off => l.1 += cluster,
            _ => out.push((off, cluster)),
        }
    }
    out
}

pub(crate) fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
pub(crate) fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
pub(crate) fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
pub(crate) fn utf16(b: &[u8]) -> String {
    let v: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&v)
}
pub(crate) fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}
