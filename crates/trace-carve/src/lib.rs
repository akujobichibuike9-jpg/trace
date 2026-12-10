//! Signature carving ("deep scan").
//!
//! Walks a source looking for the start of known file formats and then
//! **parses each format's own structure** to find where the file ends,
//! instead of guessing a size. This keeps false positives low and gives
//! exact lengths, so carved files usually open without repair.
//!
//! Formats: JPEG, PNG, GIF, BMP, TIFF and camera RAW (CR2, NEF, ARW, DNG),
//! HEIC/AVIF, MP4, MOV, 3GP, M4A, AVI, WAV, WebP, MP3, PDF, DOCX, XLSX, PPTX,
//! ODF, ZIP, APK, JAR, EPUB, legacy Office (DOC, XLS, PPT, MSG), 7z, SQLite.
//!
//! Carving can be limited to free space by passing the ranges from
//! `trace_fs::FileSystem::unallocated`, which skips live files entirely.

mod formats;
mod reader;

use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use trace_core::Progress;
use trace_disk::Source;

pub use formats::ALL_FORMATS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Photo,
    Video,
    Audio,
    Document,
    Archive,
    Database,
}

impl Category {
    pub fn folder(self) -> &'static str {
        match self {
            Category::Photo => "Photos",
            Category::Video => "Videos",
            Category::Audio => "Audio",
            Category::Document => "Documents",
            Category::Archive => "Archives",
            Category::Database => "Databases",
        }
    }
}

/// A file found by carving.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Carved {
    /// Byte offset in the source.
    pub offset: u64,
    pub length: u64,
    /// File extension without the dot: "jpg", "docx".
    pub ext: String,
    pub category: Category,
    /// True when the format's structure was followed to a proper end
    /// marker; false when the end had to be estimated.
    pub complete: bool,
    /// Extra detail: "3024×4032", "brand heic", "12 frames".
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct CarveOptions {
    /// Format ids to look for (see [`ALL_FORMATS`]); empty = all.
    pub formats: Vec<&'static str>,
    /// Files normally start on sector boundaries. 512 is fast and catches
    /// almost everything; 1 also finds files embedded inside other files.
    pub alignment: u64,
    /// Byte ranges to scan; `None` = the whole source.
    pub ranges: Option<Vec<(u64, u64)>>,
    /// Skip over the bytes of each file found (avoids carving a JPEG
    /// thumbnail out of a photo that was already carved).
    pub skip_found: bool,
    /// Ignore files smaller than this (filters out icons and fragments).
    pub min_size: u64,
}

impl Default for CarveOptions {
    fn default() -> Self {
        Self { formats: vec![], alignment: 512, ranges: None, skip_found: true, min_size: 256 }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CarveStats {
    pub scanned_bytes: u64,
    pub found: u64,
    pub cancelled: bool,
}

/// A format the carver understands.
pub struct Format {
    pub id: &'static str,
    pub category: Category,
    /// Quick test on the first bytes at a candidate offset.
    pub matches: fn(&[u8]) -> bool,
    /// Parse the structure starting at `offset`; returns `None` when the
    /// bytes turn out not to be this format.
    pub measure: fn(&mut reader::Reader, u64) -> Option<Measured>,
}

pub struct Measured {
    pub length: u64,
    pub ext: String,
    pub complete: bool,
    pub note: String,
    /// Overrides the format's default category (MP4 container holding a HEIC photo).
    pub category: Option<Category>,
}

const CHUNK: usize = 8 << 20;
const HEAD: usize = 64;

/// Scan `src` and call `found` for each file. Returns statistics.
pub fn carve(src: &dyn Source, opts: &CarveOptions, progress: &dyn Progress, found: &mut dyn FnMut(Carved)) -> io::Result<CarveStats> {
    let formats: Vec<&Format> = ALL_FORMATS.iter().filter(|f| opts.formats.is_empty() || opts.formats.contains(&f.id)).collect();
    let ranges = opts.ranges.clone().unwrap_or_else(|| vec![(0, src.size())]);
    let total: u64 = ranges.iter().map(|r| r.1).sum();
    let align = opts.alignment.max(1);
    progress.set_total(total);
    let mut stats = CarveStats::default();
    let mut rd = reader::Reader::new(src);
    let mut buf = vec![0u8; CHUNK + HEAD];
    let mut done_before = 0u64;

    for &(rstart, rlen) in &ranges {
        let rend = (rstart + rlen).min(src.size());
        // First aligned position inside the range.
        let mut pos = rstart.div_ceil(align) * align;
        while pos < rend {
            if progress.cancelled() {
                stats.cancelled = true;
                return Ok(stats);
            }
            let n = src.read_lenient(pos, &mut buf)?;
            if n == 0 {
                break;
            }
            let scan_len = (CHUNK as u64).min(rend - pos) as usize;
            let mut i = 0usize;
            let mut next_pos = pos + scan_len as u64;
            while i < scan_len {
                let head = &buf[i..(i + HEAD).min(buf.len())];
                let mut advanced = false;
                for f in &formats {
                    if !(f.matches)(head) {
                        continue;
                    }
                    let at = pos + i as u64;
                    if let Some(m) = (f.measure)(&mut rd, at) {
                        if m.length < opts.min_size {
                            continue;
                        }
                        stats.found += 1;
                        found(Carved {
                            offset: at,
                            length: m.length,
                            ext: m.ext,
                            category: m.category.unwrap_or(f.category),
                            complete: m.complete,
                            note: m.note,
                        });
                        if opts.skip_found {
                            let end = (at + m.length).div_ceil(align) * align;
                            if end > pos + scan_len as u64 {
                                next_pos = end;
                                i = scan_len;
                            } else {
                                i = (end - pos) as usize;
                            }
                            advanced = true;
                        }
                        break;
                    }
                }
                if !advanced {
                    i += align as usize;
                }
            }
            pos = next_pos.max(pos + 1);
            progress.set_position(done_before + (pos.min(rend) - rstart));
        }
        done_before += rlen;
        stats.scanned_bytes += rend.saturating_sub(rstart);
    }
    Ok(stats)
}

/// Copy a carved file's bytes to `out`.
pub fn extract(src: &dyn Source, c: &Carved, out: &mut dyn Write) -> io::Result<u64> {
    let mut buf = vec![0u8; 1 << 20];
    let mut left = c.length;
    let mut pos = c.offset;
    while left > 0 {
        let n = (buf.len() as u64).min(left) as usize;
        let got = src.read_lenient(pos, &mut buf[..n])?;
        out.write_all(&buf[..n])?;
        if got < n {
            break;
        }
        left -= n as u64;
        pos += n as u64;
    }
    Ok(c.length - left)
}
