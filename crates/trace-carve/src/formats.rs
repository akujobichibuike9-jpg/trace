//! Format parsers. Each `measure` follows the format's real structure to
//! its end and returns `None` as soon as the bytes stop making sense.

use crate::reader::Reader;
use crate::{Category, Format, Measured};
use std::collections::HashSet;

const MB: u64 = 1 << 20;

fn done(length: u64, ext: &str, note: String) -> Option<Measured> {
    Some(Measured { length, ext: ext.into(), complete: true, note, category: None })
}

pub static ALL_FORMATS: &[Format] = &[
    Format { id: "jpg", category: Category::Photo, matches: m_jpeg, measure: jpeg },
    Format { id: "png", category: Category::Photo, matches: |h| h.starts_with(b"\x89PNG\r\n\x1a\n"), measure: png },
    Format { id: "gif", category: Category::Photo, matches: |h| h.starts_with(b"GIF87a") || h.starts_with(b"GIF89a"), measure: gif },
    Format { id: "bmp", category: Category::Photo, matches: |h| h.starts_with(b"BM") && h.len() > 30 && h[6..10] == [0; 4], measure: bmp },
    Format { id: "tiff", category: Category::Photo, matches: |h| h.starts_with(b"II*\0") || h.starts_with(b"MM\0*"), measure: tiff },
    Format { id: "isobmff", category: Category::Video, matches: m_ftyp, measure: isobmff },
    Format { id: "riff", category: Category::Audio, matches: |h| h.starts_with(b"RIFF") && h.len() >= 12 && matches!(&h[8..12], b"WAVE" | b"AVI " | b"WEBP"), measure: riff },
    Format { id: "mp3", category: Category::Audio, matches: |h| h.starts_with(b"ID3") && h.len() > 4 && (2..=4).contains(&h[3]), measure: mp3 },
    Format { id: "pdf", category: Category::Document, matches: |h| h.starts_with(b"%PDF-") && h.len() > 5 && h[5].is_ascii_digit(), measure: pdf },
    Format { id: "zip", category: Category::Archive, matches: |h| h.starts_with(b"PK\x03\x04") && h.len() > 5 && h[4] <= 63, measure: zip },
    Format { id: "ole", category: Category::Document, matches: |h| h.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1"), measure: ole },
    Format { id: "7z", category: Category::Archive, matches: |h| h.starts_with(b"7z\xBC\xAF\x27\x1C"), measure: sevenzip },
    Format { id: "sqlite", category: Category::Database, matches: |h| h.starts_with(b"SQLite format 3\0"), measure: sqlite },
];

// ---------------------------------------------------------------- JPEG

fn m_jpeg(h: &[u8]) -> bool {
    h.len() > 4 && h[0] == 0xFF && h[1] == 0xD8 && h[2] == 0xFF && matches!(h[3], 0xE0..=0xEF | 0xDB | 0xC0 | 0xC4 | 0xFE)
}

/// Find the next real marker in entropy-coded data.
fn scan_entropy(r: &mut Reader, mut p: u64, limit: u64) -> Option<u64> {
    while p < limit {
        let w = r.window(p);
        if w.len() < 2 {
            return None;
        }
        let n = w.len() - 1;
        let mut i = 0;
        while i < n {
            match w[i..n].iter().position(|&b| b == 0xFF) {
                None => break,
                Some(k) => {
                    i += k;
                    let nb = w[i + 1];
                    if nb == 0x00 || nb == 0xFF || (0xD0..=0xD7).contains(&nb) {
                        i += 1;
                        continue;
                    }
                    return Some(p + i as u64);
                }
            }
        }
        p += n as u64;
    }
    None
}

fn jpeg(r: &mut Reader, at: u64) -> Option<Measured> {
    let limit = at + 120 * MB;
    let mut p = at + 2;
    let (mut sof, mut sos) = (false, false);
    let mut dims = String::new();
    for _ in 0..100_000 {
        if p >= limit || r.u8(p)? != 0xFF {
            return None;
        }
        let mut m = r.u8(p + 1)?;
        while m == 0xFF {
            p += 1;
            m = r.u8(p + 1)?;
        }
        match m {
            0xD9 => {
                return if sof && sos { done(p + 2 - at, "jpg", dims) } else { None };
            }
            0xD8 | 0x00 => return None,
            0x01 | 0xD0..=0xD7 => p += 2,
            _ => {
                let len = r.be16(p + 2)? as u64;
                if len < 2 {
                    return None;
                }
                if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                    sof = true;
                    let (h, w) = (r.be16(p + 5)?, r.be16(p + 7)?);
                    if w == 0 || h == 0 {
                        return None;
                    }
                    dims = format!("{w}×{h}");
                }
                let seg_end = p + 2 + len;
                if m == 0xDA {
                    if !sof {
                        return None;
                    }
                    sos = true;
                    p = scan_entropy(r, seg_end, limit)?;
                } else {
                    p = seg_end;
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------- PNG

fn png(r: &mut Reader, at: u64) -> Option<Measured> {
    let mut p = at + 8;
    let mut dims = String::new();
    for i in 0..200_000 {
        let len = r.be32(p)? as u64;
        if len > 0x7FFF_FFFF {
            return None;
        }
        let ty: [u8; 4] = r.get(p + 4, 4)?.try_into().ok()?;
        if !ty.iter().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        if i == 0 {
            if &ty != b"IHDR" || len != 13 {
                return None;
            }
            let data = r.get(p + 4, 17)?.to_vec();
            let crc = r.be32(p + 21)?;
            if crc32fast::hash(&data) != crc {
                return None;
            }
            dims = format!("{}×{}", u32::from_be_bytes(data[4..8].try_into().ok()?), u32::from_be_bytes(data[8..12].try_into().ok()?));
        }
        p += 12 + len;
        if &ty == b"IEND" {
            return done(p - at, "png", dims);
        }
        if p - at > 200 * MB {
            return None;
        }
    }
    None
}

// ---------------------------------------------------------------- GIF

fn sub_blocks(r: &mut Reader, mut p: u64) -> Option<u64> {
    for _ in 0..10_000_000 {
        let n = r.u8(p)? as u64;
        p += 1;
        if n == 0 {
            return Some(p);
        }
        p += n;
    }
    None
}

fn gif(r: &mut Reader, at: u64) -> Option<Measured> {
    let (w, h) = (r.le16(at + 6)?, r.le16(at + 8)?);
    if w == 0 || h == 0 {
        return None;
    }
    let flags = r.u8(at + 10)?;
    let mut p = at + 13;
    if flags & 0x80 != 0 {
        p += 3 * (1u64 << ((flags & 7) + 1));
    }
    let mut frames = 0;
    for _ in 0..1_000_000 {
        match r.u8(p)? {
            0x3B => return done(p + 1 - at, "gif", format!("{w}×{h}, {frames} frame(s)")),
            0x21 => p = sub_blocks(r, p + 2)?,
            0x2C => {
                let f = r.u8(p + 9)?;
                p += 10;
                if f & 0x80 != 0 {
                    p += 3 * (1u64 << ((f & 7) + 1));
                }
                p = sub_blocks(r, p + 1)?;
                frames += 1;
            }
            _ => return None,
        }
        if p - at > 100 * MB {
            return None;
        }
    }
    None
}

// ---------------------------------------------------------------- BMP

fn bmp(r: &mut Reader, at: u64) -> Option<Measured> {
    let size = r.le32(at + 2)? as u64;
    let data_off = r.le32(at + 10)? as u64;
    let dib = r.le32(at + 14)?;
    let w = r.le32(at + 18)? as i32;
    let h = r.le32(at + 22)? as i32;
    let planes = r.le16(at + 26)?;
    let bpp = r.le16(at + 28)?;
    let ok = [12, 40, 52, 56, 108, 124].contains(&dib)
        && planes == 1
        && [1, 4, 8, 16, 24, 32].contains(&bpp)
        && (1..=30000).contains(&w)
        && (1..=30000).contains(&h.unsigned_abs())
        && data_off >= 14 + dib as u64
        && size > data_off
        && size < 600 * MB;
    ok.then(|| Measured { length: size, ext: "bmp".into(), complete: true, note: format!("{w}×{}", h.abs()), category: None })
}

// ---------------------------------------------------------------- TIFF / RAW

fn tiff(r: &mut Reader, at: u64) -> Option<Measured> {
    let le = r.get(at, 2)? == b"II";
    let rd16 = |r: &mut Reader, p: u64| if le { r.le16(p) } else { r.be16(p) };
    let rd32 = |r: &mut Reader, p: u64| if le { r.le32(p) } else { r.be32(p) };
    let cr2 = r.get(at + 8, 2)? == b"CR";
    let first = rd32(r, at + 4)? as u64;
    let mut queue = vec![first];
    let mut seen = HashSet::new();
    let mut end = 8u64;
    let mut has_data = false;
    let mut make = String::new();
    let mut dng = false;
    while let Some(ifd) = queue.pop() {
        if ifd < 8 || ifd > 400 * MB || !seen.insert(ifd) || seen.len() > 64 {
            continue;
        }
        let n = rd16(r, at + ifd)? as u64;
        if n == 0 || n > 4096 {
            return None;
        }
        end = end.max(ifd + 2 + n * 12 + 4);
        let mut pairs: Vec<(u16, Vec<u64>)> = vec![];
        for k in 0..n {
            let e = at + ifd + 2 + k * 12;
            let tag = rd16(r, e)?;
            let ty = rd16(r, e + 2)?;
            let count = rd32(r, e + 4)? as u64;
            let tsize = match ty {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                _ => return None,
            };
            let len = count.checked_mul(tsize)?;
            let voff = if len > 4 { rd32(r, e + 8)? as u64 } else { e + 8 - at };
            if len > 4 {
                end = end.max(voff + len);
            }
            let values = |r: &mut Reader| -> Option<Vec<u64>> {
                let mut v = vec![];
                for i in 0..count.min(65536) {
                    v.push(match tsize {
                        2 => rd16(r, at + voff + i * 2)? as u64,
                        _ => rd32(r, at + voff + i * 4)? as u64,
                    });
                }
                Some(v)
            };
            match tag {
                0x111 | 0x117 | 0x144 | 0x145 | 0x201 | 0x202 => pairs.push((tag, values(r)?)),
                0x14A | 0x8769 => queue.extend(values(r)?),
                0x10F => make = String::from_utf8_lossy(r.get(at + voff, (len as usize).min(32))?).trim_end_matches('\0').to_uppercase(),
                0xC612 => dng = true,
                _ => {}
            }
        }
        for (a, b) in [(0x111, 0x117), (0x144, 0x145), (0x201, 0x202)] {
            let offs = pairs.iter().find(|p| p.0 == a).map(|p| p.1.clone()).unwrap_or_default();
            let lens = pairs.iter().find(|p| p.0 == b).map(|p| p.1.clone()).unwrap_or_default();
            for (o, l) in offs.iter().zip(lens.iter()) {
                has_data = true;
                end = end.max(o + l);
            }
        }
        let next = rd32(r, at + ifd + 2 + n * 12)? as u64;
        if next != 0 {
            queue.push(next);
        }
    }
    if !has_data || end > 400 * MB || end + at > r.size() {
        return None;
    }
    let ext = if cr2 {
        "cr2"
    } else if dng {
        "dng"
    } else if make.starts_with("NIKON") {
        "nef"
    } else if make.starts_with("SONY") {
        "arw"
    } else {
        "tif"
    };
    done(end, ext, make)
}

// ---------------------------------------------------------------- MP4 / MOV / HEIC

fn m_ftyp(h: &[u8]) -> bool {
    h.len() > 12 && &h[4..8] == b"ftyp" && (8..=4096).contains(&u32::from_be_bytes([h[0], h[1], h[2], h[3]]))
}

const BOXES: &[&[u8; 4]] = &[
    b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"uuid", b"meta", b"pnot", b"udta", b"moof", b"mfra", b"sidx", b"styp", b"pdin",
    b"prft", b"emsg", b"ssix", b"junk", b"PICT", b"idat", b"iinf", b"iloc",
];

fn isobmff(r: &mut Reader, at: u64) -> Option<Measured> {
    let brand: [u8; 4] = r.get(at + 8, 4)?.try_into().ok()?;
    let mut p = at;
    let (mut moov, mut mdat, mut meta) = (false, false, false);
    for _ in 0..10_000 {
        let Some(hdr) = r.get(p, 8).map(|b| b.to_vec()) else { break };
        let ty: [u8; 4] = hdr[4..8].try_into().ok()?;
        if !BOXES.contains(&&ty) {
            break;
        }
        let mut size = u32::from_be_bytes(hdr[0..4].try_into().ok()?) as u64;
        if size == 1 {
            size = r.be64(p + 8)?;
        }
        if size < 8 || p + size > r.size() || size > 64 * 1024 * MB {
            break;
        }
        match &ty {
            b"moov" | b"moof" => moov = true,
            b"mdat" => mdat = true,
            b"meta" => meta = true,
            _ => {}
        }
        p += size;
    }
    let (ext, cat) = match &brand {
        b"qt  " => ("mov", Category::Video),
        b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"hevc" => ("heic", Category::Photo),
        b"avif" | b"avis" => ("avif", Category::Photo),
        b"M4A " | b"M4B " => ("m4a", Category::Audio),
        b if b.starts_with(b"3g") => ("3gp", Category::Video),
        _ => ("mp4", Category::Video),
    };
    let valid = mdat && (moov || (meta && cat == Category::Photo));
    valid.then(|| Measured {
        length: p - at,
        ext: ext.into(),
        complete: true,
        note: format!("brand {}", String::from_utf8_lossy(&brand).trim()),
        category: Some(cat),
    })
}

// ---------------------------------------------------------------- RIFF

fn riff(r: &mut Reader, at: u64) -> Option<Measured> {
    let size = r.le32(at + 4)? as u64;
    let form: [u8; 4] = r.get(at + 8, 4)?.try_into().ok()?;
    let len = size + 8 + (size & 1);
    if size < 12 || len > 4096 * MB {
        return None;
    }
    let (ext, cat) = match &form {
        b"WAVE" if r.get(at + 12, 4)? == b"fmt " => ("wav", Category::Audio),
        b"AVI " => ("avi", Category::Video),
        b"WEBP" => ("webp", Category::Photo),
        _ => return None,
    };
    Some(Measured { length: len.min(r.size() - at), ext: ext.into(), complete: at + len <= r.size(), note: String::new(), category: Some(cat) })
}

// ---------------------------------------------------------------- MP3

fn mp3_frame_len(h: u32) -> Option<u64> {
    if h >> 21 != 0x7FF {
        return None;
    }
    let ver = (h >> 19) & 3; // 3 = MPEG1, 2 = MPEG2, 0 = MPEG2.5
    let layer = (h >> 17) & 3; // 1 = Layer III
    let br = (h >> 12) & 0xF;
    let sr = (h >> 10) & 3;
    let pad = ((h >> 9) & 1) as u64;
    if ver == 1 || layer != 1 || br == 0 || br == 15 || sr == 3 {
        return None;
    }
    const BR1: [u64; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const BR2: [u64; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let base = [44100u64, 48000, 32000][sr as usize];
    let (rate, kbps, coef) = match ver {
        3 => (base, BR1[br as usize], 144),
        2 => (base / 2, BR2[br as usize], 72),
        _ => (base / 4, BR2[br as usize], 72),
    };
    Some(coef * kbps * 1000 / rate + pad)
}

fn mp3(r: &mut Reader, at: u64) -> Option<Measured> {
    let b = r.get(at + 6, 4)?;
    if b.iter().any(|&x| x & 0x80 != 0) {
        return None;
    }
    let tag = ((b[0] as u64) << 21) | ((b[1] as u64) << 14) | ((b[2] as u64) << 7) | b[3] as u64;
    let footer = if r.u8(at + 5)? & 0x10 != 0 { 10 } else { 0 };
    let mut p = at + 10 + tag + footer;
    // Some encoders pad after the tag; skip zeros.
    for _ in 0..4096 {
        if r.u8(p)? != 0 {
            break;
        }
        p += 1;
    }
    let mut frames = 0u64;
    while let Some(h) = r.be32(p) {
        let Some(len) = mp3_frame_len(h) else { break };
        if len < 24 {
            break;
        }
        p += len;
        frames += 1;
        if p - at > 512 * MB {
            break;
        }
    }
    if frames < 8 {
        return None;
    }
    if r.get(p, 3) == Some(b"TAG") {
        p += 128;
    }
    done(p - at, "mp3", format!("{frames} frames"))
}

// ---------------------------------------------------------------- PDF

fn pdf(r: &mut Reader, at: u64) -> Option<Measured> {
    // A real PDF has an object definition early on.
    r.find(at, b" obj", 64 * 1024)?;
    let mut e = r.find(at + 8, b"%%EOF", 1024 * MB)?;
    // Incremental updates and linearised files have several %%EOF markers.
    loop {
        let after = e + 5;
        let Some(next) = r.find(after, b"%%EOF", 4 * MB) else { break };
        if r.find(after, b"%PDF-", next - after).is_some() {
            break;
        }
        e = next;
    }
    let mut end = e + 5;
    for _ in 0..2 {
        match r.u8(end) {
            Some(b'\r') | Some(b'\n') => end += 1,
            _ => break,
        }
    }
    let ver = String::from_utf8_lossy(r.get(at + 5, 3)?).to_string();
    done(end - at, "pdf", format!("PDF {ver}"))
}

// ---------------------------------------------------------------- ZIP family

fn zip(r: &mut Reader, at: u64) -> Option<Measured> {
    let mut search = at + 4;
    for _ in 0..32 {
        let eocd = r.find(search, b"PK\x05\x06", 2048 * MB - (search - at))?;
        let entries = r.le16(eocd + 10)? as u64;
        let cd_size = r.le32(eocd + 12)? as u64;
        let cd_off = r.le32(eocd + 16)? as u64;
        let comment = r.le16(eocd + 20)? as u64;
        if at + cd_off + cd_size == eocd && entries > 0 {
            let names = zip_names(r, at + cd_off, entries.min(4000));
            let (ext, cat) = classify_zip(r, at, &names);
            return Some(Measured {
                length: eocd + 22 + comment - at,
                ext: ext.into(),
                complete: true,
                note: format!("{entries} entries"),
                category: Some(cat),
            });
        }
        search = eocd + 4;
    }
    None
}

fn zip_names(r: &mut Reader, mut p: u64, n: u64) -> Vec<String> {
    let mut out = vec![];
    for _ in 0..n {
        if r.get(p, 4) != Some(b"PK\x01\x02") {
            break;
        }
        let (Some(nl), Some(xl), Some(cl)) = (r.le16(p + 28), r.le16(p + 30), r.le16(p + 32)) else { break };
        if let Some(name) = r.get(p + 46, nl as usize) {
            out.push(String::from_utf8_lossy(name).to_string());
        }
        p += 46 + nl as u64 + xl as u64 + cl as u64;
    }
    out
}

fn classify_zip(r: &mut Reader, at: u64, names: &[String]) -> (&'static str, Category) {
    let has = |p: &str| names.iter().any(|n| n.starts_with(p));
    if has("[Content_Types].xml") {
        if has("word/") {
            return ("docx", Category::Document);
        }
        if has("xl/") {
            return ("xlsx", Category::Document);
        }
        if has("ppt/") {
            return ("pptx", Category::Document);
        }
    }
    if has("AndroidManifest.xml") {
        return ("apk", Category::Archive);
    }
    if names.first().map(|n| n == "mimetype").unwrap_or(false) {
        let nl = r.le16(at + 26).unwrap_or(0) as u64;
        let xl = r.le16(at + 28).unwrap_or(0) as u64;
        let mt = r.get(at + 30 + nl + xl, 46).map(|b| String::from_utf8_lossy(b).to_string()).unwrap_or_default();
        if mt.starts_with("application/epub+zip") {
            return ("epub", Category::Document);
        }
        if mt.contains("opendocument.text") {
            return ("odt", Category::Document);
        }
        if mt.contains("opendocument.spreadsheet") {
            return ("ods", Category::Document);
        }
        if mt.contains("opendocument.presentation") {
            return ("odp", Category::Document);
        }
    }
    if has("META-INF/MANIFEST.MF") {
        return ("jar", Category::Archive);
    }
    ("zip", Category::Archive)
}

// ---------------------------------------------------------------- OLE2 (legacy Office)

fn ole(r: &mut Reader, at: u64) -> Option<Measured> {
    let shift = r.le16(at + 30)?;
    if shift != 9 && shift != 12 {
        return None;
    }
    let ss = 1u64 << shift;
    let sect = |n: u64| at + (n + 1) * ss;
    let nfat = r.le32(at + 44)? as u64;
    let dir_start = r.le32(at + 48)? as u64;
    if nfat == 0 || nfat > 100_000 {
        return None;
    }
    let mut fat_sectors: Vec<u64> = vec![];
    for i in 0..109u64.min(nfat) {
        fat_sectors.push(r.le32(at + 76 + i * 4)? as u64);
    }
    // DIFAT chain for files larger than ~7 MB.
    let mut difat = r.le32(at + 68)? as u64;
    let mut guard = 0;
    while (fat_sectors.len() as u64) < nfat && difat < 0xFFFF_FFFA && guard < 10_000 {
        let per = ss / 4 - 1;
        for i in 0..per {
            if fat_sectors.len() as u64 >= nfat {
                break;
            }
            fat_sectors.push(r.le32(sect(difat) + i * 4)? as u64);
        }
        difat = r.le32(sect(difat) + per * 4)? as u64;
        guard += 1;
    }
    let mut max_used = 0u64;
    let mut max_listed = 0u64;
    for (fi, &fs) in fat_sectors.iter().enumerate() {
        if fs >= 0xFFFF_FFFA {
            continue;
        }
        max_listed = max_listed.max(fs);
        for i in 0..ss / 4 {
            let v = r.le32(sect(fs) + i * 4)?;
            if v != 0xFFFF_FFFF {
                max_used = max_used.max(fi as u64 * (ss / 4) + i);
            }
        }
    }
    let length = (max_used.max(max_listed).max(dir_start) + 2) * ss;
    if length > 2048 * MB {
        return None;
    }
    // Classify from the root directory entries.
    let mut names = vec![];
    for i in 0..(ss / 128).min(32) {
        let e = sect(dir_start) + i * 128;
        let nl = r.le16(e + 64)? as usize;
        if (2..=64).contains(&nl) {
            let raw = r.get(e, nl - 2)?.to_vec();
            let u: Vec<u16> = raw.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            names.push(String::from_utf16_lossy(&u));
        }
    }
    let has = |n: &str| names.iter().any(|x| x == n);
    let ext = if has("WordDocument") {
        "doc"
    } else if has("Workbook") || has("Book") {
        "xls"
    } else if has("PowerPoint Document") {
        "ppt"
    } else if names.iter().any(|n| n.starts_with("__substg1.0_")) {
        "msg"
    } else {
        "ole"
    };
    done(length, ext, String::new())
}

// ---------------------------------------------------------------- 7-Zip

fn sevenzip(r: &mut Reader, at: u64) -> Option<Measured> {
    let start = r.get(at + 12, 20)?.to_vec();
    if crc32fast::hash(&start) != r.le32(at + 8)? {
        return None;
    }
    let off = u64::from_le_bytes(start[0..8].try_into().ok()?);
    let size = u64::from_le_bytes(start[8..16].try_into().ok()?);
    let len = 32u64.checked_add(off)?.checked_add(size)?;
    (len <= 16 * 1024 * MB).then(|| Measured { length: len, ext: "7z".into(), complete: at + len <= r.size(), note: String::new(), category: None })
}

// ---------------------------------------------------------------- SQLite

fn sqlite(r: &mut Reader, at: u64) -> Option<Measured> {
    let ps = match r.be16(at + 16)? {
        1 => 65536u64,
        v if v >= 512 && v.is_power_of_two() => v as u64,
        _ => return None,
    };
    let pages = r.be32(at + 28)? as u64;
    let valid_for = r.be32(at + 92)?;
    let counter = r.be32(at + 24)?;
    if pages == 0 || valid_for != counter {
        return None;
    }
    let len = pages * ps;
    (len <= 8192 * MB).then(|| Measured {
        length: len,
        ext: "sqlite".into(),
        complete: at + len <= r.size(),
        note: format!("{pages} pages of {ps} bytes"),
        category: None,
    })
}
