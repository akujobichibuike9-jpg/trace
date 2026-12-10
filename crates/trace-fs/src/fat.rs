//! FAT12 / FAT16 / FAT32.
//!
//! Deleting a file on FAT overwrites the first byte of its directory
//! entries with `0xE5` and frees its cluster chain in the FAT, but leaves
//! the rest of the entry (size, start cluster, dates) and the data alone.
//! The chain itself is gone, so data is read from the start cluster as one
//! contiguous run, which is right for the large majority of files.

use crate::{
    clusters_to_runs, free_ranges, join, le16, le32, status_of, DataStatus, Entry, FileSystem,
    FsError, Run,
};
use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use trace_core::time::from_dos;
use trace_core::Progress;
use trace_disk::{FsKind, Source};

pub struct Fat {
    src: Arc<dyn Source>,
    kind: FsKind,
    cluster: u64,
    /// Byte offset of cluster 2.
    data_start: u64,
    /// Number of data clusters (valid numbers are 2..clusters+2).
    clusters: u64,
    /// FAT12/16 fixed root directory (offset, length).
    root_fixed: Option<(u64, u64)>,
    root_cluster: u32,
    fat: Vec<u32>,
    label: String,
}

const EOC: u32 = 0x0FFF_FFF8;

impl Fat {
    pub fn open(src: Arc<dyn Source>) -> Result<Fat, FsError> {
        let mut b = vec![0u8; 512];
        src.read_exact_at(0, &mut b)?;
        let kind = trace_disk::detect_fs(&b);
        let bps = le16(&b, 11) as u64;
        let spc = b[13] as u64;
        let reserved = le16(&b, 14) as u64;
        let nfats = b[16] as u64;
        let root_entries = le16(&b, 17) as u64;
        let total = if le16(&b, 19) != 0 {
            le16(&b, 19) as u64
        } else {
            le32(&b, 32) as u64
        };
        let fatsz = if le16(&b, 22) != 0 {
            le16(&b, 22) as u64
        } else {
            le32(&b, 36) as u64
        };
        let root_secs = (root_entries * 32).div_ceil(bps);
        let fat_start = reserved * bps;
        let root_start = fat_start + nfats * fatsz * bps;
        let data_start = root_start + root_secs * bps;
        let clusters = (total.saturating_sub(reserved + nfats * fatsz + root_secs)) / spc;
        let raw = src.read_vec(fat_start, (fatsz * bps) as usize)?;
        let n = (clusters + 2) as usize;
        let mut fat = vec![0u32; n];
        for (c, slot) in fat.iter_mut().enumerate() {
            *slot = match kind {
                FsKind::Fat32 => raw
                    .get(c * 4..c * 4 + 4)
                    .map(|x| le32(x, 0) & 0x0FFF_FFFF)
                    .unwrap_or(0),
                FsKind::Fat16 => match raw
                    .get(c * 2..c * 2 + 2)
                    .map(|x| le16(x, 0) as u32)
                    .unwrap_or(0)
                {
                    v if v >= 0xFFF8 => EOC,
                    v if v == 0xFFF7 => 0x0FFF_FFF7,
                    v => v,
                },
                _ => {
                    let o = c + c / 2;
                    let v = raw.get(o..o + 2).map(|x| le16(x, 0) as u32).unwrap_or(0);
                    let v = if c % 2 == 0 { v & 0xFFF } else { v >> 4 };
                    match v {
                        v if v >= 0xFF8 => EOC,
                        0xFF7 => 0x0FFF_FFF7,
                        v => v,
                    }
                }
            };
        }
        let label_raw = if kind == FsKind::Fat32 {
            &b[71..82]
        } else {
            &b[43..54]
        };
        let label = String::from_utf8_lossy(label_raw).trim().to_string();
        let fs = Fat {
            cluster: bps * spc,
            data_start,
            clusters,
            root_fixed: (kind != FsKind::Fat32).then_some((root_start, root_secs * bps)),
            root_cluster: le32(&b, 44),
            kind,
            fat,
            label: if label == "NO NAME" {
                String::new()
            } else {
                label
            },
            src,
        };
        if fs.cluster == 0 || fs.clusters == 0 {
            return Err(FsError::Corrupt("FAT", "no data clusters".into()));
        }
        Ok(fs)
    }

    fn offset(&self, c: u64) -> u64 {
        self.data_start + (c - 2) * self.cluster
    }

    fn cluster_at(&self, off: u64) -> u64 {
        off.saturating_sub(self.data_start) / self.cluster + 2
    }

    fn valid(&self, c: u64) -> bool {
        c >= 2 && c < self.clusters + 2
    }

    fn allocated(&self, c: u64) -> bool {
        self.fat.get(c as usize).is_some_and(|&v| v != 0)
    }

    fn chain(&self, start: u64) -> Vec<u64> {
        let mut out = vec![];
        let mut c = start;
        let mut seen = HashSet::new();
        while self.valid(c) && seen.insert(c) {
            out.push(c);
            let next = self.fat[c as usize];
            if next >= 0x0FFF_FFF7 || next < 2 {
                break;
            }
            c = next as u64;
        }
        out
    }

    fn read_clusters(&self, cl: &[u64]) -> io::Result<Vec<u8>> {
        let mut v = Vec::with_capacity(cl.len() * self.cluster as usize);
        for &c in cl {
            v.extend(self.src.read_vec(self.offset(c), self.cluster as usize)?);
        }
        Ok(v)
    }

    /// Clusters of a deleted directory: contiguous from `start` while the
    /// clusters are free and still look like directory entries.
    fn deleted_dir_clusters(&self, start: u64) -> io::Result<Vec<u64>> {
        let mut out = vec![];
        let first = self
            .src
            .read_vec(self.offset(start), self.cluster as usize)?;
        if first.len() < 64 || &first[..11] != b".          " || first[11] & 0x10 == 0 {
            return Ok(out);
        }
        out.push(start);
        let mut c = start + 1;
        while self.valid(c) && !self.allocated(c) && out.len() < 64 {
            let d = self.src.read_vec(self.offset(c), self.cluster as usize)?;
            if d.len() < 32 || d[0] == 0 || !looks_like_entry(&d[..32]) {
                break;
            }
            out.push(c);
            c += 1;
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_dir(
        &self,
        data: &[u8],
        base_off: &dyn Fn(usize) -> u64,
        path: &str,
        parent_deleted: bool,
        seen: &mut HashSet<u64>,
        progress: &dyn Progress,
        f: &mut dyn FnMut(Entry),
    ) -> io::Result<()> {
        let mut lfn: Vec<(u8, u8, Vec<u16>, bool)> = vec![]; // (ord, checksum, chars, deleted)
        let mut subdirs = vec![];
        for (i, e) in data.chunks_exact(32).enumerate() {
            if progress.cancelled() {
                return Ok(());
            }
            let b0 = e[0];
            if b0 == 0 {
                break;
            }
            let attr = e[11];
            let deleted = b0 == 0xE5;
            if attr & 0x3F == 0x0F {
                let mut chars = vec![];
                for r in [1..11, 14..26, 28..32] {
                    chars.extend(
                        e[r].chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]])),
                    );
                }
                lfn.push((if deleted { 0 } else { b0 & 0x3F }, e[13], chars, deleted));
                continue;
            }
            let parts = std::mem::take(&mut lfn);
            if attr & 0x08 != 0 {
                continue; // volume label
            }
            if !looks_like_entry(e) {
                continue;
            }
            let short = short_name(e);
            if short == "." || short == ".." {
                continue;
            }
            let long = long_name(&parts, e, deleted);
            let name = match (&long, deleted) {
                (Some(l), _) => l.clone(),
                (None, true) => format!("_{}", short.chars().skip(1).collect::<String>()),
                (None, false) => short.clone(),
            };
            let is_dir = attr & 0x10 != 0;
            let hi = if self.kind == FsKind::Fat32 {
                le16(e, 20) as u64
            } else {
                0
            };
            let start = (hi << 16) | le16(e, 26) as u64;
            let size = le32(e, 28) as u64;
            let mut ent = Entry::new(base_off(i * 32), join(path, &name), name);
            ent.is_dir = is_dir;
            ent.deleted = deleted || parent_deleted;
            ent.created = from_dos(le16(e, 16), le16(e, 14), e[13]);
            ent.accessed = from_dos(le16(e, 18), 0, 0);
            ent.modified = from_dos(le16(e, 24), le16(e, 22), 0);
            if deleted && long.is_none() {
                ent.note = "first letter of name lost".into();
            }
            if is_dir {
                if self.valid(start) && seen.insert(start) {
                    let cl = if deleted || parent_deleted {
                        self.deleted_dir_clusters(start)?
                    } else {
                        self.chain(start)
                    };
                    if !cl.is_empty() {
                        subdirs.push((ent.path.clone(), cl, ent.deleted));
                    }
                }
                f(ent);
                continue;
            }
            ent.size = size;
            if size > 0 {
                if !self.valid(start) {
                    ent.status = DataStatus::Unknown;
                    ent.note = join_note(&ent.note, "start cluster lost");
                } else if !ent.deleted {
                    ent.runs = clusters_to_runs(
                        &self.chain(start),
                        &|c| self.offset(c),
                        self.cluster,
                        size,
                    );
                } else if deleted {
                    let n = size.div_ceil(self.cluster);
                    let last = (start + n).min(self.clusters + 2);
                    ent.runs = vec![Run {
                        offset: Some(self.offset(start)),
                        length: ((last - start) * self.cluster).min(size),
                    }];
                    ent.status = status_of(&ent.runs, self.cluster, &|o| {
                        self.allocated(self.cluster_at(o))
                    });
                    if n > 1 {
                        ent.note = join_note(&ent.note, "assumed contiguous");
                    }
                    if last - start < n {
                        ent.status = DataStatus::PartlyOverwritten;
                    }
                } else {
                    // Live entry inside a deleted folder: its chain may still be in the FAT.
                    let ch = self.chain(start);
                    if (ch.len() as u64) == size.div_ceil(self.cluster) {
                        ent.runs = clusters_to_runs(&ch, &|c| self.offset(c), self.cluster, size);
                        ent.status = DataStatus::Unknown;
                    } else {
                        let n = size.div_ceil(self.cluster).min(self.clusters + 2 - start);
                        ent.runs = vec![Run {
                            offset: Some(self.offset(start)),
                            length: (n * self.cluster).min(size),
                        }];
                        ent.status = status_of(&ent.runs, self.cluster, &|o| {
                            self.allocated(self.cluster_at(o))
                        });
                    }
                }
            }
            f(ent);
        }
        for (p, cl, del) in subdirs {
            let data = self.read_clusters(&cl)?;
            let offs: Vec<u64> = cl.iter().map(|&c| self.offset(c)).collect();
            let cs = self.cluster as usize;
            self.walk_dir(
                &data,
                &|i| offs[i / cs] + (i % cs) as u64,
                &p,
                del,
                seen,
                progress,
                f,
            )?;
        }
        Ok(())
    }
}

fn join_note(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else {
        format!("{a}; {b}")
    }
}

fn looks_like_entry(e: &[u8]) -> bool {
    let attr = e[11];
    if attr & 0xC0 != 0 {
        return false;
    }
    e[1..11]
        .iter()
        .all(|&c| c >= 0x20 && !b"\"*+,/:;<=>?[\\]|".contains(&c))
}

fn short_name(e: &[u8]) -> String {
    let lower_base = e[12] & 0x08 != 0;
    let lower_ext = e[12] & 0x10 != 0;
    let mut first = e[0];
    if first == 0x05 {
        first = 0xE5;
    }
    let mut base: Vec<u8> = std::iter::once(first)
        .chain(e[1..8].iter().copied())
        .collect();
    while base.last() == Some(&b' ') {
        base.pop();
    }
    let mut ext: Vec<u8> = e[8..11].to_vec();
    while ext.last() == Some(&b' ') {
        ext.pop();
    }
    let conv = |v: &[u8], lower: bool| -> String {
        let s: String = v
            .iter()
            .map(|&c| {
                if c < 0x80 {
                    c as char
                } else {
                    char::from_u32(c as u32).unwrap_or('_')
                }
            })
            .collect();
        if lower {
            s.to_lowercase()
        } else {
            s
        }
    };
    let b = conv(&base, lower_base);
    if ext.is_empty() {
        b
    } else {
        format!("{b}.{}", conv(&ext, lower_ext))
    }
}

fn sfn_checksum(name11: &[u8]) -> u8 {
    name11
        .iter()
        .fold(0u8, |s, &c| s.rotate_right(1).wrapping_add(c))
}

/// Rebuilds the long name from the LFN entries that preceded `e`.
fn long_name(parts: &[(u8, u8, Vec<u16>, bool)], e: &[u8], deleted: bool) -> Option<String> {
    if parts.is_empty() || parts.iter().any(|p| p.3 != deleted) {
        return None;
    }
    let ck = parts[0].1;
    if parts.iter().any(|p| p.1 != ck) {
        return None;
    }
    if !deleted {
        // Ordinals run N..1 with bit 0x40 on the first.
        let n = parts.len() as u8;
        if parts.iter().enumerate().any(|(i, p)| p.0 != n - i as u8) {
            return None;
        }
    }
    let mut chars = vec![];
    for p in parts.iter().rev() {
        chars.extend_from_slice(&p.2);
    }
    if let Some(end) = chars.iter().position(|&c| c == 0) {
        chars.truncate(end);
    }
    while chars.last() == Some(&0xFFFF) {
        chars.pop();
    }
    let name = String::from_utf16(&chars).ok()?;
    if name.is_empty() {
        return None;
    }
    let mut n11 = e[..11].to_vec();
    if !deleted {
        return (sfn_checksum(&n11) == ck).then_some(name);
    }
    // The first byte of the short name is gone; the checksum tells us which
    // value it had. Try the long name's first letter first.
    let guess = name
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase() as u32)
        .filter(|&c| c < 0x80)
        .map(|c| c as u8);
    for cand in guess.into_iter().chain(0x21u8..=0xFF) {
        n11[0] = cand;
        if sfn_checksum(&n11) == ck {
            return Some(name);
        }
    }
    None
}

impl FileSystem for Fat {
    fn kind(&self) -> FsKind {
        self.kind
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
        progress.message(&format!("Reading {} directories", self.kind.label()));
        let mut seen = HashSet::new();
        match self.root_fixed {
            Some((off, len)) => {
                let data = self.src.read_vec(off, len as usize)?;
                self.walk_dir(
                    &data,
                    &|i| off + i as u64,
                    "",
                    false,
                    &mut seen,
                    progress,
                    f,
                )
            }
            None => {
                let cl = self.chain(self.root_cluster as u64);
                seen.insert(self.root_cluster as u64);
                let data = self.read_clusters(&cl)?;
                let offs: Vec<u64> = cl.iter().map(|&c| self.offset(c)).collect();
                let cs = self.cluster as usize;
                self.walk_dir(
                    &data,
                    &|i| offs[i / cs] + (i % cs) as u64,
                    "",
                    false,
                    &mut seen,
                    progress,
                    f,
                )
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checksum() {
        // "README  TXT"
        assert_eq!(sfn_checksum(b"README  TXT"), 0x73);
    }
}
