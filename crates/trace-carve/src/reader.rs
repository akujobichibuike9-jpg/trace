//! A small read-ahead cache over a [`Source`], so format parsers can make
//! many tiny reads without hitting the disk each time.

use trace_disk::Source;

const WINDOW: usize = 1 << 20;

pub struct Reader<'a> {
    src: &'a dyn Source,
    buf: Vec<u8>,
    start: u64,
    len: usize,
}

impl<'a> Reader<'a> {
    pub fn new(src: &'a dyn Source) -> Self {
        Self { src, buf: vec![0u8; WINDOW], start: 0, len: 0 }
    }

    pub fn size(&self) -> u64 {
        self.src.size()
    }

    fn load(&mut self, pos: u64) -> bool {
        self.start = pos;
        self.len = self.src.read_lenient(pos, &mut self.buf).unwrap_or(0);
        if (self.len as u64) > self.src.size().saturating_sub(pos) {
            self.len = self.src.size().saturating_sub(pos) as usize;
        }
        self.len > 0
    }

    /// `n` bytes at absolute `pos` (n ≤ 64 KiB), or None past the end.
    pub fn get(&mut self, pos: u64, n: usize) -> Option<&[u8]> {
        debug_assert!(n <= 65536);
        if pos.checked_add(n as u64)? > self.src.size() {
            return None;
        }
        if pos < self.start || pos + n as u64 > self.start + self.len as u64 {
            self.load(pos);
            if (self.len) < n {
                return None;
            }
        }
        let o = (pos - self.start) as usize;
        Some(&self.buf[o..o + n])
    }

    pub fn u8(&mut self, pos: u64) -> Option<u8> {
        self.get(pos, 1).map(|b| b[0])
    }
    pub fn be16(&mut self, pos: u64) -> Option<u16> {
        self.get(pos, 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    pub fn be32(&mut self, pos: u64) -> Option<u32> {
        self.get(pos, 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()))
    }
    pub fn be64(&mut self, pos: u64) -> Option<u64> {
        self.get(pos, 8).map(|b| u64::from_be_bytes(b.try_into().unwrap()))
    }
    pub fn le16(&mut self, pos: u64) -> Option<u16> {
        self.get(pos, 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    pub fn le32(&mut self, pos: u64) -> Option<u32> {
        self.get(pos, 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    pub fn le64(&mut self, pos: u64) -> Option<u64> {
        self.get(pos, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }

    /// Find `needle` starting at `pos`, searching at most `max` bytes.
    /// Returns the absolute offset of the match.
    pub fn find(&mut self, pos: u64, needle: &[u8], max: u64) -> Option<u64> {
        let end = pos.saturating_add(max).min(self.src.size());
        let mut p = pos;
        while p + needle.len() as u64 <= end {
            if !self.load(p) {
                return None;
            }
            let lim = (self.len as u64).min(end - p) as usize;
            if let Some(i) = memfind(&self.buf[..lim], needle) {
                return Some(p + i as u64);
            }
            if lim < needle.len() || lim as u64 == end - p {
                return None;
            }
            // Overlap by needle length - 1 so matches across windows are found.
            p += (lim - needle.len() + 1) as u64;
        }
        None
    }

    /// The window of bytes starting at `pos` (up to 1 MiB), for fast scans.
    pub fn window(&mut self, pos: u64) -> &[u8] {
        if pos < self.start || pos >= self.start + self.len as u64 {
            self.load(pos);
        }
        if pos < self.start || pos >= self.start + self.len as u64 {
            return &[];
        }
        let o = (pos - self.start) as usize;
        &self.buf[o..self.len]
    }
}

pub fn memfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let last = hay.len() - needle.len();
    let mut i = 0;
    while i <= last {
        match hay[i..=last].iter().position(|&b| b == first) {
            Some(k) => {
                i += k;
                if &hay[i..i + needle.len()] == needle {
                    return Some(i);
                }
                i += 1;
            }
            None => return None,
        }
    }
    None
}
