//! exFAT.
//!
//! A file is a set of directory entries: a File entry (0x85), a Stream
//! Extension (0xC0) with the size and first cluster, and File Name entries
//! (0xC1). Deleting clears bit 7 of each entry's type (0x05, 0x40, 0x41)
//! and frees the clusters in the allocation bitmap; everything else stays.
//! The set checksum is still valid once bit 7 is put back, which makes
//! false positives very unlikely.

use crate::{
    clusters_to_runs, free_ranges, join, le16, le32, le64, status_of, DataStatus, Entry,
    FileSystem, FsError,
};
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use trace_core::Progress;
use trace_disk::{FsKind, Source};

pub struct ExFat {
    src: Arc<dyn Source>,
    cluster: u64,
    fat_offset: u64,
    heap_offset: u64,
    clusters: u64,
    root_cluster: u32,
    fat: Option<Vec<u32>>,
    bitmap: Vec<u8>,
    label: String,
}

impl ExFat {
    pub fn open(src: Arc<dyn Source>) -> Result<ExFat, FsError> {
        let mut b = vec![0u8; 512];
        src.read_exact_at(0, &mut b)?;
        let bps_shift = b[108] as u32;
        let spc_shift = b[109] as u32;
        if !(9..=12).contains(&bps_shift) || spc_shift > 25 - bps_shift {
            return Err(FsError::Corrupt(
                "exFAT",
                "bad sector or cluster size".into(),
            ));
        }
        let bps = 1u64 << bps_shift;
        let mut fs = ExFat {
            cluster: bps << spc_shift,
            fat_offset: le32(&b, 80) as u64 * bps,
            heap_offset: le32(&b, 88) as u64 * bps,
            clusters: le32(&b, 92) as u64,
            root_cluster: le32(&b, 96),
            fat: None,
            bitmap: vec![],
            label: String::new(),
            src,
        };
        if fs.clusters <= 16 << 20 {
            let raw = fs
                .src
                .read_vec(fs.fat_offset, ((fs.clusters + 2) * 4) as usize)?;
            fs.fat = Some(raw.chunks_exact(4).map(|c| le32(c, 0)).collect());
        }
        // Find the allocation bitmap and label in the root directory.
        let root = fs.read_chain(fs.root_cluster as u64, None)?;
        for e in root.chunks_exact(32) {
            match e[0] {
                0x81 if fs.bitmap.is_empty() => {
                    let first = le32(e, 20) as u64;
                    let len = le64(e, 24);
                    fs.bitmap = fs.read_chain(first, Some(len))?;
                }
                0x83 => {
                    let n = (e[1] as usize).min(11);
                    fs.label = crate::utf16(&e[2..2 + n * 2]);
                }
                0 => break,
                _ => {}
            }
        }
        if fs.bitmap.is_empty() {
            return Err(FsError::Corrupt(
                "exFAT",
                "allocation bitmap not found".into(),
            ));
        }
        Ok(fs)
    }

    fn offset(&self, c: u64) -> u64 {
        self.heap_offset + (c - 2) * self.cluster
    }
    fn valid(&self, c: u64) -> bool {
        c >= 2 && c < self.clusters + 2
    }
    fn allocated(&self, c: u64) -> bool {
        let i = c.wrapping_sub(2);
        self.bitmap
            .get((i / 8) as usize)
            .is_some_and(|b| b & (1 << (i % 8)) != 0)
    }
    fn cluster_at(&self, off: u64) -> u64 {
        off.saturating_sub(self.heap_offset) / self.cluster + 2
    }
    fn fat_entry(&self, c: u64) -> u32 {
        match &self.fat {
            Some(f) => f.get(c as usize).copied().unwrap_or(0),
            None => self
                .src
                .read_vec(self.fat_offset + c * 4, 4)
                .ok()
                .filter(|v| v.len() == 4)
                .map(|v| le32(&v, 0))
                .unwrap_or(0),
        }
    }

    fn chain(&self, start: u64, max: u64) -> Vec<u64> {
        let mut out = vec![];
        let mut c = start;
        let mut seen = HashSet::new();
        while self.valid(c) && seen.insert(c) && (out.len() as u64) < max {
            out.push(c);
            let n = self.fat_entry(c);
            if n >= 0xFFFF_FFF7 || n < 2 {
                break;
            }
            c = n as u64;
        }
        out
    }

    /// Reads a FAT-chained object (root directory, bitmap).
    fn read_chain(&self, start: u64, len: Option<u64>) -> io::Result<Vec<u8>> {
        let max = len.map(|l| l.div_ceil(self.cluster)).unwrap_or(1 << 16);
        let mut v = vec![];
        for c in self.chain(start, max) {
            v.extend(self.src.read_vec(self.offset(c), self.cluster as usize)?);
        }
        if let Some(l) = len {
            v.truncate(l as usize);
        }
        Ok(v)
    }

    /// Clusters holding a file or folder's data.
    fn data_clusters(
        &self,
        first: u64,
        len: u64,
        no_chain: bool,
        deleted: bool,
    ) -> (Vec<u64>, bool) {
        let n = len.div_ceil(self.cluster);
        if n == 0 || !self.valid(first) {
            return (vec![], true);
        }
        let contiguous = || (first..(first + n).min(self.clusters + 2)).collect::<Vec<u64>>();
        if no_chain {
            return (contiguous(), true);
        }
        let ch = self.chain(first, n);
        if ch.len() as u64 == n {
            return (ch, false);
        }
        if deleted {
            // Chain cleared after deletion: assume the data was contiguous.
            return (contiguous(), true);
        }
        (ch, false)
    }

    fn walk_dir(
        &self,
        data: &[u8],
        offs: &[u64],
        path: &str,
        parent_deleted: bool,
        seen: &mut HashSet<u64>,
        progress: &dyn Progress,
        f: &mut dyn FnMut(Entry),
    ) -> io::Result<()> {
        let at = |i: usize| offs[i / self.cluster as usize] + (i % self.cluster as usize) as u64;
        let ents: Vec<&[u8]> = data.chunks_exact(32).collect();
        let mut subdirs = vec![];
        let mut i = 0;
        while i < ents.len() {
            if progress.cancelled() {
                return Ok(());
            }
            let e = ents[i];
            let t = e[0];
            if t == 0 {
                break;
            }
            if t & 0x7F != 0x05 {
                i += 1;
                continue;
            }
            let deleted = t & 0x80 == 0;
            let sc = e[1] as usize;
            if !(2..=18).contains(&sc) || i + sc >= ents.len() {
                i += 1;
                continue;
            }
            let set = &ents[i..=i + sc];
            if !set_ok(set) {
                i += 1;
                continue;
            }
            let attrs = le16(e, 4);
            let stream = set[1];
            let flags = stream[1];
            let name_len = stream[3] as usize;
            let first = le32(stream, 20) as u64;
            let size = le64(stream, 24);
            let mut units: Vec<u8> = vec![];
            for n in &set[2..] {
                if n[0] & 0x7F != 0x41 {
                    break;
                }
                units.extend_from_slice(&n[2..32]);
            }
            let name = crate::utf16(&units[..(name_len * 2).min(units.len())]);
            let mut ent = Entry::new(at(i * 32), join(path, &name), name);
            ent.is_dir = attrs & 0x10 != 0;
            ent.deleted = deleted || parent_deleted;
            ent.created = ts(le32(e, 8), e[20], e[22]);
            ent.modified = ts(le32(e, 12), e[21], e[23]);
            ent.accessed = ts(le32(e, 16), 0, e[24]);
            let no_chain = flags & 0x02 != 0;
            let (cl, assumed) = self.data_clusters(first, size, no_chain, ent.deleted);
            if ent.is_dir {
                if !cl.is_empty() && seen.insert(first) {
                    subdirs.push((ent.path.clone(), cl, ent.deleted));
                }
                f(ent);
            } else {
                ent.size = size;
                ent.runs = clusters_to_runs(&cl, &|c| self.offset(c), self.cluster, size);
                if ent.deleted {
                    ent.status = if size == 0 {
                        DataStatus::Intact
                    } else {
                        status_of(&ent.runs, self.cluster, &|o| {
                            self.allocated(self.cluster_at(o))
                        })
                    };
                    if assumed && !no_chain {
                        ent.note = "assumed contiguous".into();
                    }
                    if ent.runs.iter().map(|r| r.length).sum::<u64>() < size {
                        ent.status = DataStatus::PartlyOverwritten;
                    }
                }
                f(ent);
            }
            i += sc + 1;
        }
        for (p, cl, del) in subdirs {
            let mut d = vec![];
            for &c in &cl {
                d.extend(self.src.read_vec(self.offset(c), self.cluster as usize)?);
            }
            let o: Vec<u64> = cl.iter().map(|&c| self.offset(c)).collect();
            self.walk_dir(&d, &o, &p, del, seen, progress, f)?;
        }
        Ok(())
    }
}

/// Validates an entry set: types, and the set checksum with the in-use
/// bits restored.
fn set_ok(set: &[&[u8]]) -> bool {
    let deleted = set[0][0] & 0x80 == 0;
    if set[1][0] & 0x7F != 0x40 || set.iter().any(|e| (e[0] & 0x80 == 0) != deleted) {
        return false;
    }
    let want = le16(set[0], 2);
    let mut sum: u16 = 0;
    for (k, e) in set.iter().enumerate() {
        for (j, &b) in e.iter().enumerate() {
            if k == 0 && (j == 2 || j == 3) {
                continue;
            }
            let b = if j == 0 { b | 0x80 } else { b };
            sum = sum.rotate_right(1).wrapping_add(b as u16);
        }
    }
    sum == want
}

/// exFAT timestamp: DOS-style fields, a 10 ms increment and a UTC offset.
fn ts(v: u32, incr: u8, utc: u8) -> Option<DateTime<Utc>> {
    if v == 0 {
        return None;
    }
    let y = 1980 + (v >> 25) as i32;
    let mo = (v >> 21) & 0xF;
    let d = (v >> 16) & 0x1F;
    let h = (v >> 11) & 0x1F;
    let mi = (v >> 5) & 0x3F;
    let s = (v & 0x1F) * 2;
    let nd = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, s.min(59))?;
    let mut t = Utc.from_utc_datetime(&nd) + Duration::milliseconds(incr.min(199) as i64 * 10);
    if utc & 0x80 != 0 {
        let q = ((utc << 1) as i8 >> 1) as i64; // 7-bit signed, 15-minute units
        t -= Duration::minutes(q * 15);
    }
    trace_core::time::plausible(t)
}

impl FileSystem for ExFat {
    fn kind(&self) -> FsKind {
        FsKind::ExFat
    }
    fn label(&self) -> String {
        self.label.clone()
    }
    fn cluster_size(&self) -> u64 {
        self.cluster
    }
    fn source(&self) -> &dyn Source {
        &*self.src
    }
    fn walk(&self, progress: &dyn Progress, f: &mut dyn FnMut(Entry)) -> io::Result<()> {
        progress.message("Reading exFAT directories");
        let cl = self.chain(self.root_cluster as u64, 1 << 16);
        let mut d = vec![];
        for &c in &cl {
            d.extend(self.src.read_vec(self.offset(c), self.cluster as usize)?);
        }
        let o: Vec<u64> = cl.iter().map(|&c| self.offset(c)).collect();
        let mut seen = HashSet::from([self.root_cluster as u64]);
        self.walk_dir(&d, &o, "", false, &mut seen, progress, f)
    }
    fn unallocated(&self) -> io::Result<Vec<(u64, u64)>> {
        Ok(free_ranges(
            self.clusters,
            &|i| self.allocated(i + 2),
            &|i| self.offset(i + 2),
            self.cluster,
        ))
    }
}
