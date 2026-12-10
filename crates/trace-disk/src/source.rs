//! Byte sources with positional, thread-safe reads.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// A read-only run of bytes: an image file, a physical drive, a partition
/// of either, or a buffer in memory.
pub trait Source: Send + Sync {
    fn size(&self) -> u64;
    /// Reads up to `buf.len()` bytes at `pos`. May return fewer at the end.
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize>;
    /// Short human name ("PhysicalDrive2", "card.img", "partition 1").
    fn name(&self) -> String;
    fn sector_size(&self) -> u32 {
        512
    }

    /// Like `read_at`, but never fails on unreadable sectors: they are
    /// zero-filled. Returns how many bytes of `buf` lie inside the source.
    fn read_lenient(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        read_resilient(self, pos, buf, &mut |_, _| {})
    }

    /// Fills `buf` completely or fails.
    fn read_exact_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let n = self.read_at(pos + done as u64, &mut buf[done..])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("read past end of {} at {}", self.name(), pos + done as u64),
                ));
            }
            done += n;
        }
        Ok(())
    }

    /// Reads `len` bytes at `pos` into a new buffer (lenient).
    fn read_vec(&self, pos: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut v = vec![0u8; len];
        let n = self.read_lenient(pos, &mut v)?;
        v.truncate(n);
        Ok(v)
    }
}

/// Reads `buf` at `pos`, retrying sector by sector after an error and
/// zero-filling (and reporting through `bad`) sectors that cannot be read.
pub fn read_resilient<S: Source + ?Sized>(
    src: &S,
    pos: u64,
    buf: &mut [u8],
    bad: &mut dyn FnMut(u64, u64),
) -> io::Result<usize> {
    let size = src.size();
    if pos >= size {
        return Ok(0);
    }
    let want = ((size - pos).min(buf.len() as u64)) as usize;
    let buf = &mut buf[..want];
    let mut done = 0usize;
    while done < want {
        match src.read_at(pos + done as u64, &mut buf[done..]) {
            Ok(0) => {
                buf[done..].fill(0);
                break;
            }
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                // Fall back to single sectors for the rest of this buffer.
                let ss = src.sector_size().max(512) as usize;
                while done < want {
                    let at = pos + done as u64;
                    let to_boundary = ss - (at % ss as u64) as usize;
                    let n = to_boundary.min(want - done);
                    match src.read_at(at, &mut buf[done..done + n]) {
                        Ok(k) if k > 0 => done += k,
                        _ => {
                            buf[done..done + n].fill(0);
                            bad(at, n as u64);
                            done += n;
                        }
                    }
                }
            }
        }
    }
    Ok(want)
}

// ------------------------------------------------------------------ files and devices

/// An image file or a raw device. Raw devices on Windows need reads that
/// are sector-aligned in both position and length; that is handled here.
pub struct FileSource {
    file: File,
    size: u64,
    name: String,
    sector: u32,
    aligned: bool,
}

#[cfg(unix)]
fn pread(f: &File, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, pos)
}
#[cfg(windows)]
fn pread(f: &File, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, pos)
}

impl FileSource {
    pub fn open(path: &Path) -> io::Result<FileSource> {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let raw = is_raw_device(path);
        let file = File::open(path)?;
        let size = if raw {
            device_size(&file, path)?
        } else {
            file.metadata()?.len()
        };
        Ok(FileSource {
            file,
            size,
            name,
            sector: 512,
            aligned: raw && cfg!(windows),
        })
    }
}

impl Source for FileSource {
    fn size(&self) -> u64 {
        self.size
    }
    fn name(&self) -> String {
        self.name.clone()
    }
    fn sector_size(&self) -> u32 {
        self.sector
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if pos >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let want = (self.size - pos).min(buf.len() as u64) as usize;
        if !self.aligned {
            return pread(&self.file, pos, &mut buf[..want]);
        }
        let ss = self.sector as u64;
        let start = pos / ss * ss;
        let end = (pos + want as u64).div_ceil(ss) * ss;
        if start == pos && end == pos + want as u64 {
            return pread(&self.file, pos, &mut buf[..want]);
        }
        let mut tmp = vec![0u8; (end - start) as usize];
        let mut got = 0;
        while got < tmp.len() {
            let n = pread(&self.file, start + got as u64, &mut tmp[got..])?;
            if n == 0 {
                break;
            }
            got += n;
        }
        let off = (pos - start) as usize;
        let n = got.saturating_sub(off).min(want);
        buf[..n].copy_from_slice(&tmp[off..off + n]);
        Ok(n)
    }
}

/// `\\.\PhysicalDrive2`, `\\.\E:`, `/dev/sdb`, `/dev/mmcblk0`.
pub fn is_raw_device(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with(r"\\.\") || s.starts_with("//./") || s.starts_with("/dev/")
}

#[cfg(unix)]
fn device_size(file: &File, _path: &Path) -> io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    let mut f = file.try_clone()?;
    f.seek(SeekFrom::End(0))
}

#[cfg(windows)]
fn device_size(file: &File, path: &Path) -> io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    // Physical drives do not report a length through the file API, so ask
    // Windows Storage Management first, then fall back to probing reads.
    let s = path.to_string_lossy().to_string();
    let lower = s.to_ascii_lowercase();
    let query = if let Some(n) = lower.strip_prefix(r"\\.\physicaldrive") {
        n.parse::<u32>()
            .ok()
            .map(|n| format!("(Get-Disk -Number {n}).Size"))
    } else {
        let t = s.trim_start_matches(r"\\.\").trim_end_matches(':');
        (t.len() == 1 && t.chars().all(|c| c.is_ascii_alphabetic()))
            .then(|| format!("(Get-Partition -DriveLetter {t}).Size"))
    };
    if let Some(q) = query {
        if let Ok(out) = crate::drives::powershell(&q) {
            if let Ok(n) = out.trim().parse::<u64>() {
                if n > 0 {
                    return Ok(n);
                }
            }
        }
    }
    if let Ok(n) = file.try_clone()?.seek(SeekFrom::End(0)) {
        if n > 0 {
            return Ok(n);
        }
    }
    // Binary search for the last readable sector.
    let mut buf = vec![0u8; 512];
    let ok = |sector: u64, buf: &mut [u8]| {
        pread(file, sector * 512, buf)
            .map(|n| n == 512)
            .unwrap_or(false)
    };
    let mut hi = 1u64;
    while ok(hi, &mut buf) && hi < (1 << 40) {
        hi *= 2;
    }
    let mut lo = hi / 2;
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if ok(mid, &mut buf) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok((lo + 1) * 512)
}

// ------------------------------------------------------------------ memory and slices

pub struct MemSource {
    data: Vec<u8>,
    name: String,
}

impl MemSource {
    pub fn new(data: Vec<u8>, name: &str) -> Self {
        Self {
            data,
            name: name.to_string(),
        }
    }
}

impl Source for MemSource {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }
    fn name(&self) -> String {
        self.name.clone()
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if pos >= self.data.len() as u64 {
            return Ok(0);
        }
        let p = pos as usize;
        let n = buf.len().min(self.data.len() - p);
        buf[..n].copy_from_slice(&self.data[p..p + n]);
        Ok(n)
    }
}

/// A window (partition) of another source.
pub struct SubSource {
    inner: Arc<dyn Source>,
    offset: u64,
    len: u64,
    name: String,
}

impl SubSource {
    pub fn new(inner: Arc<dyn Source>, offset: u64, len: u64, name: &str) -> Self {
        let len = len.min(inner.size().saturating_sub(offset));
        Self {
            inner,
            offset,
            len,
            name: name.to_string(),
        }
    }
    pub fn offset(&self) -> u64 {
        self.offset
    }
}

impl Source for SubSource {
    fn size(&self) -> u64 {
        self.len
    }
    fn name(&self) -> String {
        self.name.clone()
    }
    fn sector_size(&self) -> u32 {
        self.inner.sector_size()
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if pos >= self.len {
            return Ok(0);
        }
        let n = (self.len - pos).min(buf.len() as u64) as usize;
        self.inner.read_at(self.offset + pos, &mut buf[..n])
    }
}

impl<T: Source + ?Sized> Source for Arc<T> {
    fn size(&self) -> u64 {
        (**self).size()
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        (**self).read_at(pos, buf)
    }
    fn name(&self) -> String {
        (**self).name()
    }
    fn sector_size(&self) -> u32 {
        (**self).sector_size()
    }
}

/// Opens an image file or raw device read-only.
pub fn open_source(path: &Path) -> io::Result<Box<dyn Source>> {
    let p = normalise(path);
    if p.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a folder, not a drive or disk image", p.display()),
        ));
    }
    FileSource::open(&p)
        .map(|f| Box::new(f) as Box<dyn Source>)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied && is_raw_device(&p) {
                io::Error::new(
                    e.kind(),
                    format!(
                        "{}: access denied (reading drives needs administrator rights)",
                        p.display()
                    ),
                )
            } else {
                io::Error::new(e.kind(), format!("{}: {e}", p.display()))
            }
        })
}

pub fn open_shared(path: &Path) -> io::Result<Arc<dyn Source>> {
    open_source(path).map(Arc::from)
}

/// Accepts `E:` / `E:\` as the volume `\\.\E:` on Windows.
fn normalise(path: &Path) -> std::path::PathBuf {
    let s = path.to_string_lossy();
    let t = s.trim_end_matches(['\\', '/']);
    if cfg!(windows) && t.len() == 2 && t.ends_with(':') && t.as_bytes()[0].is_ascii_alphabetic() {
        return format!(r"\\.\{t}").into();
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Flaky(MemSource);
    impl Source for Flaky {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn name(&self) -> String {
            "flaky".into()
        }
        fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
            // Sector 2 is unreadable.
            if pos < 1536 && pos + buf.len() as u64 > 1024 {
                return Err(io::Error::other("bad sector"));
            }
            self.0.read_at(pos, buf)
        }
    }

    #[test]
    fn lenient_zero_fills_bad_sectors() {
        let s = Flaky(MemSource::new(vec![7u8; 4096], "m"));
        let mut buf = vec![1u8; 4096];
        let mut bad = vec![];
        let n = read_resilient(&s, 0, &mut buf, &mut |a, l| bad.push((a, l))).unwrap();
        assert_eq!(n, 4096);
        assert_eq!(bad, vec![(1024, 512)]);
        assert!(buf[1024..1536].iter().all(|&b| b == 0));
        assert!(buf[..1024].iter().chain(&buf[1536..]).all(|&b| b == 7));
    }

    #[test]
    fn sub_source_window() {
        let m: Arc<dyn Source> = Arc::new(MemSource::new((0..=255u8).collect(), "m"));
        let s = SubSource::new(m, 10, 20, "p");
        let mut b = [0u8; 40];
        assert_eq!(s.read_lenient(15, &mut b).unwrap(), 5);
        assert_eq!(&b[..5], &[25, 26, 27, 28, 29]);
    }
}
