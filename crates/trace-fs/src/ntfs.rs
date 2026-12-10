//! NTFS.
//!
//! Every file and folder has a record in the Master File Table. Deleting
//! clears the record's in-use flag and frees its clusters in `$Bitmap`;
//! the record keeps its name, parent folder, timestamps and data runs
//! until it is reused. Small files live entirely inside the record
//! (resident data) and survive as long as the record does.

use crate::{
    join, le16, le32, le64, status_of, utf16, DataStatus, Entry, FileSystem, FsError, Run,
};
use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::Arc;
use trace_core::time::from_filetime;
use trace_core::Progress;
use trace_disk::{FsKind, Source};

pub struct Ntfs {
    src: Arc<dyn Source>,
    cluster: u64,
    rec_size: u64,
    /// The MFT's own data runs.
    mft_runs: Vec<Run>,
    mft_size: u64,
    bitmap: Vec<u8>,
    label: String,
}

/// Minimal per-record facts for path building.
#[derive(Clone, Default)]
struct Node {
    in_use: bool,
    is_dir: bool,
    seq: u16,
    parent: u64,
    parent_seq: u16,
    name: String,
}

const ROOT: u64 = 5;

impl Ntfs {
    pub fn open(src: Arc<dyn Source>) -> Result<Ntfs, FsError> {
        let mut b = vec![0u8; 512];
        src.read_exact_at(0, &mut b)?;
        let bps = le16(&b, 11) as u64;
        let spc = match b[13] {
            v if v > 0x80 => 1u64 << (256 - v as u32),
            v => v as u64,
        };
        let cluster = bps * spc;
        let rec_size = match b[64] as i8 {
            v if v < 0 => 1u64 << (-v as u32),
            v => v as u64 * cluster,
        };
        if cluster == 0 || !(256..=65536).contains(&rec_size) {
            return Err(FsError::Corrupt(
                "NTFS",
                "bad cluster or record size".into(),
            ));
        }
        let mft_lcn = le64(&b, 48);
        let mut fs = Ntfs {
            src,
            cluster,
            rec_size,
            mft_runs: vec![Run {
                offset: Some(mft_lcn * cluster),
                length: rec_size * 16,
            }],
            mft_size: rec_size * 16,
            bitmap: vec![],
            label: String::new(),
        };
        let rec0 = fs
            .record(0)
            .ok_or_else(|| FsError::Corrupt("NTFS", "MFT record 0 unreadable".into()))?;
        let data = attrs(&rec0)
            .into_iter()
            .find(|a| a.ty == 0x80 && a.name.is_empty() && a.nonresident)
            .ok_or_else(|| FsError::Corrupt("NTFS", "$MFT has no data".into()))?;
        fs.mft_runs = fs.runs(&rec0[data.off..data.off + data.len]);
        fs.mft_size = le64(&rec0, data.off + 48);
        // Records whose $DATA continues in extension records are handled by
        // `data_of`; $MFT itself almost never needs that.
        if let Some(r6) = fs.record(6) {
            if let Some((runs, size, res)) = fs.data_of(&r6) {
                fs.bitmap = match res {
                    Some(v) => v,
                    None => {
                        let mut v = Vec::with_capacity(size as usize);
                        let e = Entry {
                            size,
                            runs,
                            ..Entry::new(6, String::new(), String::new())
                        };
                        crate::read_runs(&*fs.src, &e, &mut v)?;
                        v
                    }
                };
            }
        }
        if let Some(r3) = fs.record(3) {
            if let Some(a) = attrs(&r3)
                .into_iter()
                .find(|a| a.ty == 0x60 && !a.nonresident)
            {
                fs.label = utf16(a.value(&r3));
            }
        }
        Ok(fs)
    }

    fn record_count(&self) -> u64 {
        self.mft_size / self.rec_size
    }

    /// Byte offset of MFT record `n` on the volume.
    fn record_offset(&self, n: u64) -> Option<u64> {
        let mut pos = n * self.rec_size;
        for r in &self.mft_runs {
            if pos < r.length {
                return r.offset.map(|o| o + pos);
            }
            pos -= r.length;
        }
        None
    }

    fn record(&self, n: u64) -> Option<Vec<u8>> {
        let off = self.record_offset(n)?;
        let mut b = self.src.read_vec(off, self.rec_size as usize).ok()?;
        fixup(&mut b).then_some(b)
    }

    /// Decodes a non-resident attribute's run list into volume byte runs.
    fn runs(&self, a: &[u8]) -> Vec<Run> {
        let mut out = vec![];
        let mut p = le16(a, 32) as usize;
        let mut lcn: i64 = 0;
        while p < a.len() && a[p] != 0 {
            let h = a[p];
            let (ls, os) = ((h & 0xF) as usize, (h >> 4) as usize);
            p += 1;
            if ls == 0 || ls > 8 || os > 8 || p + ls + os > a.len() {
                break;
            }
            let mut len = 0u64;
            for i in 0..ls {
                len |= (a[p + i] as u64) << (8 * i);
            }
            p += ls;
            if os == 0 {
                out.push(Run {
                    offset: None,
                    length: len * self.cluster,
                });
            } else {
                let mut d: i64 = 0;
                for i in 0..os {
                    d |= (a[p + i] as i64) << (8 * i);
                }
                if a[p + os - 1] & 0x80 != 0 {
                    d |= -1i64 << (8 * os);
                }
                p += os;
                lcn += d;
                if lcn < 0 {
                    break;
                }
                out.push(Run {
                    offset: Some(lcn as u64 * self.cluster),
                    length: len * self.cluster,
                });
            }
        }
        out
    }

    /// The unnamed $DATA of a base record: (runs, size, resident bytes),
    /// following an attribute list into extension records if needed.
    /// Also reports the compression unit size when the data is compressed.
    fn data_of(&self, rec: &[u8]) -> Option<(Vec<Run>, u64, Option<Vec<u8>>)> {
        self.data_full(rec).map(|d| (d.0, d.1, d.2))
    }

    fn data_full(&self, rec: &[u8]) -> Option<(Vec<Run>, u64, Option<Vec<u8>>, Option<u64>)> {
        let list = attrs(rec);
        if let Some(a) = list.iter().find(|a| a.ty == 0x80 && a.name.is_empty()) {
            if !a.nonresident {
                let v = a.value(rec).to_vec();
                return Some((vec![], v.len() as u64, Some(v), None));
            }
            let body = &rec[a.off..a.off + a.len];
            let start_vcn = le64(body, 16);
            if start_vcn == 0 {
                let size = le64(body, 48);
                let cu =
                    (a.flags & 1 != 0 && body[34] > 0).then(|| (1u64 << body[34]) * self.cluster);
                let mut runs = self.runs(body);
                // Data continued in an extension record?
                if let Some(al) = list.iter().find(|a| a.ty == 0x20) {
                    runs = self.runs_from_list(rec, al).unwrap_or(runs);
                }
                return Some((runs, size, None, cu));
            }
        }
        let al = list.iter().find(|a| a.ty == 0x20)?;
        let runs = self.runs_from_list(rec, al)?;
        // Size and compression come from the segment with start VCN 0.
        let (size, cu) = self.first_segment_size(rec, al)?;
        Some((runs, size, None, cu))
    }

    fn attr_list(&self, rec: &[u8], al: &Attr) -> Option<Vec<u8>> {
        if al.nonresident {
            let body = &rec[al.off..al.off + al.len];
            let size = le64(body, 48);
            let e = Entry {
                size,
                runs: self.runs(body),
                ..Entry::new(0, String::new(), String::new())
            };
            let mut v = vec![];
            crate::read_runs(&*self.src, &e, &mut v).ok()?;
            Some(v)
        } else {
            Some(al.value(rec).to_vec())
        }
    }

    /// (start VCN, record number) of each unnamed $DATA segment.
    fn data_segments(&self, list: &[u8]) -> Vec<(u64, u64)> {
        let mut out = vec![];
        let mut p = 0;
        while p + 26 <= list.len() {
            let ty = le32(list, p);
            let len = le16(list, p + 4) as usize;
            if len < 26 || p + len > list.len() {
                break;
            }
            if ty == 0x80 && list[p + 6] == 0 {
                out.push((le64(list, p + 8), le64(list, p + 16) & 0xFFFF_FFFF_FFFF));
            }
            p += len;
        }
        out.sort();
        out
    }

    fn runs_from_list(&self, rec: &[u8], al: &Attr) -> Option<Vec<Run>> {
        let list = self.attr_list(rec, al)?;
        let mut runs = vec![];
        for (_, r) in self.data_segments(&list) {
            let ext = self.record(r)?;
            let a = attrs(&ext)
                .into_iter()
                .find(|a| a.ty == 0x80 && a.name.is_empty() && a.nonresident)?;
            runs.extend(self.runs(&ext[a.off..a.off + a.len]));
        }
        (!runs.is_empty()).then_some(runs)
    }

    fn first_segment_size(&self, rec: &[u8], al: &Attr) -> Option<(u64, Option<u64>)> {
        let list = self.attr_list(rec, al)?;
        let (_, r) = *self.data_segments(&list).first()?;
        let ext = self.record(r)?;
        let a = attrs(&ext)
            .into_iter()
            .find(|a| a.ty == 0x80 && a.name.is_empty() && a.nonresident)?;
        let body = &ext[a.off..a.off + a.len];
        let cu = (a.flags & 1 != 0 && body[34] > 0).then(|| (1u64 << body[34]) * self.cluster);
        Some((le64(body, 48), cu))
    }

    fn allocated(&self, cl: u64) -> bool {
        self.bitmap
            .get((cl / 8) as usize)
            .is_some_and(|b| b & (1 << (cl % 8)) != 0)
    }

    /// Reads the MFT in large chunks and calls `f(record number, record)`.
    fn scan_mft(&self, progress: &dyn Progress, f: &mut dyn FnMut(u64, &[u8])) -> io::Result<()> {
        let n = self.record_count();
        let per = (4 << 20) / self.rec_size;
        let mut i = 0;
        while i < n {
            if progress.cancelled() {
                break;
            }
            // Records i..i+per, but never across a run boundary.
            let Some(off) = self.record_offset(i) else {
                i += 1;
                continue;
            };
            let mut k = 1;
            while k < per && i + k < n && self.record_offset(i + k) == Some(off + k * self.rec_size)
            {
                k += 1;
            }
            let mut buf = self.src.read_vec(off, (k * self.rec_size) as usize)?;
            for j in 0..k {
                let s = (j * self.rec_size) as usize;
                if s + self.rec_size as usize > buf.len() {
                    break;
                }
                let r = &mut buf[s..s + self.rec_size as usize];
                if fixup(r) {
                    f(i + j, r);
                }
            }
            i += k;
            progress.set_position(i);
        }
        Ok(())
    }

    fn path_of(
        &self,
        n: u64,
        nodes: &HashMap<u64, Node>,
        memo: &mut HashMap<u64, String>,
        depth: u32,
    ) -> String {
        if n == ROOT {
            return String::new();
        }
        if let Some(p) = memo.get(&n) {
            return p.clone();
        }
        let Some(node) = nodes.get(&n) else {
            return "$Orphan".into();
        };
        let parent_ok = nodes.get(&node.parent).is_some_and(|p| {
            p.is_dir && (node.parent_seq == 0 || p.seq == node.parent_seq || !p.in_use)
        });
        let dir = if node.parent == ROOT {
            String::new()
        } else if depth > 64 || !parent_ok {
            "$Orphan".into()
        } else {
            self.path_of(node.parent, nodes, memo, depth + 1)
        };
        let p = join(&dir, &node.name);
        memo.insert(n, p.clone());
        p
    }

    /// LZNT1-compressed read, one compression unit at a time.
    fn read_compressed(&self, e: &Entry, unit: u64, out: &mut dyn Write) -> io::Result<u64> {
        // Flatten runs into per-cluster volume offsets (None = sparse).
        let mut vcns: Vec<Option<u64>> = vec![];
        for r in &e.runs {
            let n = r.length / self.cluster;
            for k in 0..n {
                vcns.push(r.offset.map(|o| o + k * self.cluster));
            }
        }
        let per = (unit / self.cluster) as usize;
        let mut left = e.size;
        let units = e.size.div_ceil(unit) as usize;
        for u in 0..units {
            let cl = vcns
                .get(u * per..((u + 1) * per).min(vcns.len()))
                .unwrap_or(&[]);
            let alloc: Vec<u64> = cl.iter().flatten().copied().collect();
            let data = if alloc.is_empty() {
                vec![0u8; unit as usize]
            } else {
                let mut raw = Vec::with_capacity(alloc.len() * self.cluster as usize);
                for o in &alloc {
                    raw.extend(self.src.read_vec(*o, self.cluster as usize)?);
                }
                if alloc.len() == per {
                    raw
                } else {
                    let mut d = lznt1(&raw, unit as usize);
                    d.resize(unit as usize, 0);
                    d
                }
            };
            let n = (data.len() as u64).min(left) as usize;
            out.write_all(&data[..n])?;
            left -= n as u64;
        }
        Ok(e.size)
    }
}

/// Applies the update sequence array; false if the record is not valid.
fn fixup(r: &mut [u8]) -> bool {
    if r.len() < 48 || &r[..4] != b"FILE" {
        return false;
    }
    let ofs = le16(r, 4) as usize;
    let cnt = le16(r, 6) as usize;
    if cnt < 2 || ofs + cnt * 2 > r.len() {
        return false;
    }
    let stride = r.len() / (cnt - 1);
    if stride < 256 {
        return false;
    }
    let usn = [r[ofs], r[ofs + 1]];
    for i in 1..cnt {
        let end = i * stride - 2;
        if end + 2 > r.len() || r[end..end + 2] != usn {
            return false;
        }
        r[end] = r[ofs + i * 2];
        r[end + 1] = r[ofs + i * 2 + 1];
    }
    true
}

struct Attr {
    ty: u32,
    off: usize,
    len: usize,
    nonresident: bool,
    flags: u16,
    name: String,
}

impl Attr {
    fn value<'a>(&self, rec: &'a [u8]) -> &'a [u8] {
        let vl = le32(rec, self.off + 16) as usize;
        let vo = le16(rec, self.off + 20) as usize;
        let s = (self.off + vo).min(rec.len());
        &rec[s..(s + vl).min(self.off + self.len).min(rec.len())]
    }
}

fn attrs(rec: &[u8]) -> Vec<Attr> {
    let mut out = vec![];
    let used = (le32(rec, 24) as usize).min(rec.len());
    let mut p = le16(rec, 20) as usize;
    while p + 16 <= used {
        let ty = le32(rec, p);
        if ty == 0xFFFF_FFFF {
            break;
        }
        let len = le32(rec, p + 4) as usize;
        if len < 16 || p + len > used {
            break;
        }
        let nl = rec[p + 9] as usize;
        let no = le16(rec, p + 10) as usize;
        let name = if nl > 0 && p + no + nl * 2 <= p + len {
            utf16(&rec[p + no..p + no + nl * 2])
        } else {
            String::new()
        };
        let nonresident = rec[p + 8] != 0;
        if (nonresident && len < 64) || (!nonresident && len < 24) {
            break;
        }
        out.push(Attr {
            ty,
            off: p,
            len,
            nonresident,
            flags: le16(rec, p + 12),
            name,
        });
        p += len;
    }
    out
}

/// Best $FILE_NAME: (parent ref, name). Win32 or POSIX names beat DOS 8.3 names.
fn file_name(rec: &[u8], list: &[Attr]) -> Option<(u64, String, [u64; 4])> {
    let mut best: Option<(u8, u64, String, [u64; 4])> = None;
    for a in list.iter().filter(|a| a.ty == 0x30 && !a.nonresident) {
        let v = a.value(rec);
        if v.len() < 66 {
            continue;
        }
        let n = v[64] as usize;
        if v.len() < 66 + n * 2 {
            continue;
        }
        let ns = v[65];
        let rank = match ns {
            1 | 3 => 3,
            0 => 2,
            _ => 1,
        };
        let times = [le64(v, 8), le64(v, 16), le64(v, 24), le64(v, 32)];
        if best.as_ref().is_none_or(|b| rank > b.0) {
            best = Some((rank, le64(v, 0), utf16(&v[66..66 + n * 2]), times));
        }
    }
    best.map(|b| (b.1, b.2, b.3))
}

/// LZNT1 decompression of one compression unit.
pub(crate) fn lznt1(src: &[u8], max: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(max);
    let mut p = 0;
    while p + 2 <= src.len() && out.len() < max {
        let h = u16::from_le_bytes([src[p], src[p + 1]]);
        if h == 0 {
            break;
        }
        let size = (h & 0x0FFF) as usize + 1;
        let compressed = h & 0x8000 != 0;
        p += 2;
        let end = (p + size).min(src.len());
        let chunk_start = out.len();
        if !compressed {
            out.extend_from_slice(&src[p..end]);
            p = end;
            continue;
        }
        while p < end {
            let flags = src[p];
            p += 1;
            for bit in 0..8 {
                if p >= end {
                    break;
                }
                if flags & (1 << bit) == 0 {
                    out.push(src[p]);
                    p += 1;
                } else {
                    if p + 2 > end {
                        p = end;
                        break;
                    }
                    let t = u16::from_le_bytes([src[p], src[p + 1]]) as usize;
                    p += 2;
                    let pos = out.len() - chunk_start;
                    let mut len_bits = 12u32;
                    let mut i = pos.saturating_sub(1);
                    while i >= 0x10 {
                        len_bits -= 1;
                        i >>= 1;
                    }
                    let len = (t & ((1 << len_bits) - 1)) + 3;
                    let disp = (t >> len_bits) + 1;
                    if disp > pos {
                        return out;
                    }
                    let from = out.len() - disp;
                    for k in 0..len {
                        let b = out[from + k];
                        out.push(b);
                    }
                }
            }
        }
        // A chunk always decompresses to 4096 bytes unless it is the last.
        if out.len() - chunk_start < 4096
            && p < src.len()
            && src.get(p..p + 2).is_some_and(|h| h != [0, 0])
        {
            out.resize(chunk_start + 4096, 0);
        }
    }
    out
}

impl FileSystem for Ntfs {
    fn kind(&self) -> FsKind {
        FsKind::Ntfs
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
        let n = self.record_count();
        progress.message(&format!("Reading MFT ({n} records)"));
        progress.set_total(n * 2);
        // Pass 1: names and parents of every record, for paths.
        let mut nodes: HashMap<u64, Node> = HashMap::with_capacity(n as usize);
        self.scan_mft(progress, &mut |i, r| {
            if le64(r, 32) != 0 {
                return; // extension record
            }
            let flags = le16(r, 22);
            let list = attrs(r);
            if let Some((parent, name, _)) = file_name(r, &list) {
                nodes.insert(
                    i,
                    Node {
                        in_use: flags & 1 != 0,
                        is_dir: flags & 2 != 0,
                        seq: le16(r, 16),
                        parent: parent & 0xFFFF_FFFF_FFFF,
                        parent_seq: (parent >> 48) as u16,
                        name,
                    },
                );
            }
        })?;
        progress.message("Rebuilding folders and deleted files");
        let mut memo = HashMap::new();
        // Pass 2: entries.
        let mut entries = vec![];
        for i in 0..n {
            if i < 24 {
                continue;
            }
            if let Some(node) = nodes.get(&i) {
                if node.parent == ROOT && node.name.starts_with('$') {
                    continue;
                }
                let p = self.path_of(i, &nodes, &mut memo, 0);
                if p.starts_with("$Extend/") {
                    continue;
                }
                entries.push((i, p));
            }
        }
        entries.sort_unstable_by_key(|e| e.0);
        let paths: HashMap<u64, String> = entries.into_iter().collect();
        self.scan_mft(
            &trace_core::progress::Scaled::new(progress, n, n),
            &mut |i, r| {
                let Some(path) = paths.get(&i) else { return };
                let node = &nodes[&i];
                let list = attrs(r);
                let mut e = Entry::new(i, path.clone(), node.name.clone());
                e.is_dir = node.is_dir;
                e.deleted = !node.in_use;
                if path.starts_with("$Orphan") {
                    e.note = "original folder no longer known".into();
                }
                if let Some(si) = list.iter().find(|a| a.ty == 0x10 && !a.nonresident) {
                    let v = si.value(r);
                    if v.len() >= 32 {
                        e.created = from_filetime(le64(v, 0));
                        e.modified = from_filetime(le64(v, 8));
                        e.accessed = from_filetime(le64(v, 24));
                    }
                }
                if !e.is_dir {
                    if let Some((runs, size, res, cu)) = self.data_full(r) {
                        e.size = size;
                        e.runs = runs;
                        e.resident = res;
                        e.compressed = cu;
                        if cu.is_some() {
                            e.note = if e.note.is_empty() {
                                "compressed".into()
                            } else {
                                format!("{}; compressed", e.note)
                            };
                        }
                    } else {
                        e.status = DataStatus::Unknown;
                    }
                    if e.deleted && e.resident.is_none() && e.size > 0 {
                        e.status =
                            status_of(&e.runs, self.cluster, &|o| self.allocated(o / self.cluster));
                        let have: u64 = e.runs.iter().map(|r| r.length).sum();
                        if have < e.size && e.compressed.is_none() && e.status == DataStatus::Intact
                        {
                            e.status = DataStatus::PartlyOverwritten;
                        }
                    }
                }
                f(e);
            },
        )?;
        Ok(())
    }

    fn unallocated(&self) -> io::Result<Vec<(u64, u64)>> {
        let total = self.src.size() / self.cluster;
        Ok(crate::free_ranges(
            total,
            &|c| self.allocated(c),
            &|c| c * self.cluster,
            self.cluster,
        ))
    }

    fn read(&self, e: &Entry, out: &mut dyn Write) -> io::Result<u64> {
        match e.compressed {
            Some(unit) if e.resident.is_none() => self.read_compressed(e, unit, out),
            _ => crate::read_runs(&*self.src, e, out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lznt1_literal_and_backref() {
        // "abcabcabcabc": literals a,b,c then a back-reference (disp 3, len 9).
        // At position 3 the length field has 12 bits: token = ((3-1) << 12) | (9-3).
        let token: u16 = (2 << 12) | 6;
        let mut chunk = vec![0b0000_1000u8, b'a', b'b', b'c'];
        chunk.extend_from_slice(&token.to_le_bytes());
        let mut src = (((chunk.len() - 1) as u16) | 0xB000).to_le_bytes().to_vec();
        src.extend(chunk);
        assert_eq!(lznt1(&src, 4096), b"abcabcabcabc");
    }
}
