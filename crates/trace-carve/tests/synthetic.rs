//! Builds a fake disk with hand-made files of every format at sector
//! boundaries, separated by junk, and checks each is carved exactly.

use trace_carve::{carve, extract, CarveOptions, Category};
use trace_core::NoProgress;
use trace_disk::MemSource;

fn be32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn gif() -> Vec<u8> {
    let mut g = b"GIF89a".to_vec();
    g.extend_from_slice(&[4, 0, 4, 0, 0x80, 0, 0]); // 4x4, global table of 2 colours
    g.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
    g.extend_from_slice(&[0x21, 0xF9, 4, 0, 0, 0, 0, 0]); // graphic control ext
    g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 4, 0, 4, 0, 0]); // image descriptor
    g.extend_from_slice(&[2, 2, 0x84, 0x51, 0]); // LZW data
    g.push(0x3B);
    g.resize(g.len(), 0);
    let mut big = g.clone();
    // Pad with a comment extension so it passes the minimum size.
    big.truncate(big.len() - 1);
    big.extend_from_slice(&[0x21, 0xFE]);
    for _ in 0..4 {
        big.push(255);
        big.extend(std::iter::repeat_n(b'x', 255));
    }
    big.push(0);
    big.push(0x3B);
    big
}

fn boxed(ty: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = be32(body.len() as u32 + 8).to_vec();
    v.extend_from_slice(ty);
    v.extend_from_slice(body);
    v
}

fn mp4(brand: &[u8; 4], second: &[u8; 4]) -> Vec<u8> {
    let mut v = boxed(b"ftyp", &[brand.as_slice(), &[0, 0, 2, 0], b"isom"].concat());
    v.extend(boxed(second, &[7u8; 900]));
    v.extend(boxed(b"mdat", &[9u8; 3000]));
    v
}

fn mp3() -> Vec<u8> {
    let mut v = b"ID3\x03\x00\x00\x00\x00\x00\x0A".to_vec();
    v.extend_from_slice(&[0u8; 10]);
    for i in 0..20u8 {
        let mut frame = vec![0xFF, 0xFB, 0x90, 0x64]; // MPEG1 L3 128 kbps 44.1 kHz → 417 bytes
        frame.resize(417, i);
        v.extend(frame);
    }
    v
}

fn zip(names: &[&str]) -> Vec<u8> {
    let mut v = vec![];
    let mut cd = vec![];
    for n in names {
        let data = format!("<x>{n}</x>").repeat(40).into_bytes();
        let off = v.len() as u32;
        let crc = crc32(&data);
        let mut local = b"PK\x03\x04\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&(data.len() as u32).to_le_bytes());
        local.extend_from_slice(&(data.len() as u32).to_le_bytes());
        local.extend_from_slice(&(n.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(n.as_bytes());
        local.extend_from_slice(&data);
        v.extend(local);
        let mut c = b"PK\x01\x02\x14\x00\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();
        c.extend_from_slice(&crc.to_le_bytes());
        c.extend_from_slice(&(data.len() as u32).to_le_bytes());
        c.extend_from_slice(&(data.len() as u32).to_le_bytes());
        c.extend_from_slice(&(n.len() as u16).to_le_bytes());
        c.extend_from_slice(&[0u8; 12]);
        c.extend_from_slice(&off.to_le_bytes());
        c.extend_from_slice(n.as_bytes());
        cd.extend(c);
    }
    let cd_off = v.len() as u32;
    v.extend_from_slice(&cd);
    v.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    v.extend_from_slice(&(names.len() as u16).to_le_bytes());
    v.extend_from_slice(&(names.len() as u16).to_le_bytes());
    v.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    v.extend_from_slice(&cd_off.to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes());
    v
}

fn crc32(d: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(d);
    h.finalize()
}

fn sevenz() -> Vec<u8> {
    let body = vec![0x42u8; 2000];
    let next_off = body.len() as u64 - 100;
    let next_size = 100u64;
    let mut start = next_off.to_le_bytes().to_vec();
    start.extend_from_slice(&next_size.to_le_bytes());
    start.extend_from_slice(&crc32(&body[body.len() - 100..]).to_le_bytes());
    let mut v = b"7z\xBC\xAF\x27\x1C\x00\x04".to_vec();
    v.extend_from_slice(&crc32(&start).to_le_bytes());
    v.extend_from_slice(&start);
    v.extend_from_slice(&body);
    v
}

fn sqlite_db() -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("t.db");
    let c = rusqlite::Connection::open(&p).unwrap();
    c.execute_batch("CREATE TABLE m(id INTEGER PRIMARY KEY, body TEXT); INSERT INTO m(body) VALUES ('hello'),('world');").unwrap();
    drop(c);
    std::fs::read(p).unwrap()
}

#[test]
fn every_format() {
    let files: Vec<(&str, Category, Vec<u8>)> = vec![
        ("gif", Category::Photo, gif()),
        ("mp4", Category::Video, mp4(b"isom", b"moov")),
        ("mov", Category::Video, mp4(b"qt  ", b"moov")),
        ("heic", Category::Photo, mp4(b"heic", b"meta")),
        ("mp3", Category::Audio, mp3()),
        ("docx", Category::Document, zip(&["[Content_Types].xml", "word/document.xml"])),
        ("apk", Category::Archive, zip(&["AndroidManifest.xml", "classes.dex"])),
        ("7z", Category::Archive, sevenz()),
        ("sqlite", Category::Database, sqlite_db()),
    ];
    let mut disk = vec![];
    let mut expect = vec![];
    for (i, (ext, cat, data)) in files.iter().enumerate() {
        disk.extend((0..1536).map(|k| ((k * 7 + i * 13) % 251) as u8)); // junk
        disk.resize(disk.len().div_ceil(512) * 512, 0xEE);
        expect.push((disk.len() as u64, data.len() as u64, *ext, *cat));
        disk.extend_from_slice(data);
    }
    disk.resize(disk.len() + 4096, 0);
    let src = MemSource::new(disk, "synthetic");
    let mut found = vec![];
    carve(&src, &CarveOptions::default(), &NoProgress, &mut |c| found.push(c)).unwrap();
    for (off, len, ext, cat) in expect {
        let c = found.iter().find(|c| c.offset == off).unwrap_or_else(|| panic!("{ext} at {off} not found; found {found:?}"));
        assert_eq!((c.length, c.ext.as_str(), c.category), (len, ext, cat), "{ext}");
        let mut out = vec![];
        extract(&src, c, &mut out).unwrap();
        assert_eq!(out.len() as u64, len);
    }
    assert_eq!(found.len(), files.len(), "unexpected extra hits: {found:?}");
}
