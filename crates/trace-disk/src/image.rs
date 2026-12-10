//! Bit-for-bit imaging with SHA-256 + MD5 computed on the fly. Unreadable
//! sectors are zero-filled and listed, so a failing drive still images.

use crate::source::{read_resilient, Source};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use trace_core::hash::Hasher;
use trace_core::Progress;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageResult {
    pub source: String,
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub md5: String,
    /// Unreadable ranges (offset, length), zero-filled in the image.
    pub bad_ranges: Vec<(u64, u64)>,
    pub bad_bytes: u64,
    pub cancelled: bool,
    pub seconds: f64,
}

const CHUNK: usize = 4 << 20;

pub fn image_to_file(
    src: &dyn Source,
    out: &Path,
    progress: &dyn Progress,
) -> io::Result<ImageResult> {
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    let started = std::time::Instant::now();
    let size = src.size();
    let mut w = BufWriter::with_capacity(CHUNK, File::create(out)?);
    let mut h = Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut bad: Vec<(u64, u64)> = vec![];
    let mut pos = 0u64;
    let mut cancelled = false;
    progress.set_total(size);
    progress.message(&format!("Imaging {} ({} bytes)", src.name(), size));
    while pos < size {
        if progress.cancelled() {
            cancelled = true;
            break;
        }
        let n = read_resilient(src, pos, &mut buf, &mut |at, len| match bad.last_mut() {
            Some(last) if last.0 + last.1 == at => last.1 += len,
            _ => {
                progress.warn(&format!("unreadable sectors at byte {at}, zero-filled"));
                bad.push((at, len));
            }
        })?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        pos += n as u64;
        progress.set_position(pos);
    }
    w.flush()?;
    w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    let d = h.finish();
    Ok(ImageResult {
        source: src.name(),
        path: out.display().to_string(),
        bytes: d.bytes,
        sha256: d.sha256,
        md5: d.md5,
        bad_bytes: bad.iter().map(|b| b.1).sum(),
        bad_ranges: bad,
        cancelled,
        seconds: started.elapsed().as_secs_f64(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;
    use trace_core::NoProgress;

    #[test]
    fn image_matches_source() {
        let data: Vec<u8> = (0..10_000_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let want = trace_core::hash::hash_bytes(&data);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.img");
        let r = image_to_file(&MemSource::new(data.clone(), "m"), &p, &NoProgress).unwrap();
        assert_eq!(
            (r.sha256, r.md5, r.bytes),
            (want.sha256, want.md5, want.bytes)
        );
        assert_eq!(std::fs::read(p).unwrap(), data);
    }
}
