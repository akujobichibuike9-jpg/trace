//! MBR / GPT partition tables and file system detection from boot sectors.

use crate::source::Source;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scheme {
    Mbr,
    Gpt,
    /// No partition table: the file system starts at byte 0 (USB sticks,
    /// memory cards formatted as "superfloppy", partition images).
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FsKind {
    Ntfs,
    ExFat,
    Fat32,
    Fat16,
    Fat12,
    Unknown,
}

impl FsKind {
    pub fn label(self) -> &'static str {
        match self {
            FsKind::Ntfs => "NTFS",
            FsKind::ExFat => "exFAT",
            FsKind::Fat32 => "FAT32",
            FsKind::Fat16 => "FAT16",
            FsKind::Fat12 => "FAT12",
            FsKind::Unknown => "unknown",
        }
    }
    pub fn supported(self) -> bool {
        self != FsKind::Unknown
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Partition {
    /// 1-based partition number (as Windows numbers them).
    pub index: u32,
    pub scheme: Scheme,
    /// Byte offset and length on the source.
    pub offset: u64,
    pub length: u64,
    /// Partition type ("Basic data", "EFI System", "0x07") or detected
    /// file system name when it is not one Trace can read.
    pub type_name: String,
    /// GPT partition name, if any.
    pub name: String,
    pub fs: FsKind,
}

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Detects the file system from the first sector of a volume.
pub fn detect_fs(boot: &[u8]) -> FsKind {
    if boot.len() < 512 {
        return FsKind::Unknown;
    }
    if &boot[3..11] == b"NTFS    " {
        return FsKind::Ntfs;
    }
    if &boot[3..11] == b"EXFAT   " {
        return FsKind::ExFat;
    }
    if boot[510] != 0x55 || boot[511] != 0xAA {
        return FsKind::Unknown;
    }
    let bps = le16(boot, 11) as u64;
    let spc = boot[13] as u64;
    let reserved = le16(boot, 14) as u64;
    let nfats = boot[16] as u64;
    let root_entries = le16(boot, 17) as u64;
    let total = if le16(boot, 19) != 0 {
        le16(boot, 19) as u64
    } else {
        le32(boot, 32) as u64
    };
    let fatsz = if le16(boot, 22) != 0 {
        le16(boot, 22) as u64
    } else {
        le32(boot, 36) as u64
    };
    if ![512, 1024, 2048, 4096].contains(&bps)
        || spc == 0
        || !spc.is_power_of_two()
        || reserved == 0
        || !(1..=2).contains(&nfats)
        || fatsz == 0
        || total == 0
    {
        return FsKind::Unknown;
    }
    let root_secs = (root_entries * 32).div_ceil(bps);
    let data = total.saturating_sub(reserved + nfats * fatsz + root_secs);
    let clusters = data / spc;
    if clusters < 4085 {
        FsKind::Fat12
    } else if clusters < 65525 {
        FsKind::Fat16
    } else {
        FsKind::Fat32
    }
}

/// Names file systems Trace does not read, for display.
fn foreign_fs_name(src: &dyn Source, offset: u64) -> Option<&'static str> {
    let mut b = vec![0u8; 4096];
    let n = src.read_lenient(offset, &mut b).ok()?;
    let b = &b[..n];
    if b.len() >= 1082 && le16(b, 1080) == 0xEF53 {
        return Some("ext2/3/4");
    }
    if b.len() >= 36 && &b[32..36] == b"NXSB" {
        return Some("APFS");
    }
    if b.len() >= 1026 && (&b[1024..1026] == b"H+" || &b[1024..1026] == b"HX") {
        return Some("HFS+");
    }
    if b.len() >= 11 && &b[3..11] == b"-FVE-FS-" {
        return Some("BitLocker");
    }
    if b.len() >= 4096 && &b[4086..4096] == b"SWAPSPACE2" {
        return Some("Linux swap");
    }
    None
}

fn guid(b: &[u8]) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        le32(b, 0),
        le16(b, 4),
        le16(b, 6),
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

fn gpt_type_name(g: &str) -> String {
    match g {
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => "Basic data",
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => "EFI System",
        "E3C9E316-0B5C-4DB8-817D-F92DF00215AE" => "Microsoft reserved",
        "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC" => "Windows recovery",
        "5808C8AA-7E8F-42E0-85D2-E1E90434CFB3" => "LDM metadata",
        "AF9B60A0-1431-4F62-BC68-3311714A69AD" => "LDM data",
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4" => "Linux file system",
        "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F" => "Linux swap",
        "7C3457EF-0000-11AA-AA11-00306543ECAC" => "APFS",
        "48465300-0000-11AA-AA11-00306543ECAC" => "HFS+",
        "21686148-6449-6E6F-744E-656564454649" => "BIOS boot",
        _ => return g.to_string(),
    }
    .to_string()
}

fn mbr_type_name(t: u8) -> String {
    match t {
        0x01 => "FAT12",
        0x04 | 0x06 | 0x0E => "FAT16",
        0x0B | 0x0C => "FAT32",
        0x07 => "NTFS / exFAT",
        0x27 => "Windows recovery",
        0x82 => "Linux swap",
        0x83 => "Linux",
        0x8E => "Linux LVM",
        0xA5 => "FreeBSD",
        0xAF => "HFS+",
        0xEE => "GPT protective",
        0xEF => "EFI System",
        _ => return format!("0x{t:02X}"),
    }
    .to_string()
}

fn finish(src: &dyn Source, mut p: Partition) -> Partition {
    let mut boot = vec![0u8; 512];
    if src.read_lenient(p.offset, &mut boot).unwrap_or(0) == 512 {
        p.fs = detect_fs(&boot);
    }
    if p.fs == FsKind::Unknown {
        if let Some(n) = foreign_fs_name(src, p.offset) {
            p.type_name = n.to_string();
        }
    }
    p
}

/// Reads the partition table. A source with a file system at byte 0 is
/// returned as one partition with scheme `None`. An empty list means no
/// table and no known file system (deep scan still works).
pub fn partitions(src: &dyn Source) -> Vec<Partition> {
    let size = src.size();
    let mut s0 = vec![0u8; 512];
    if src.read_lenient(0, &mut s0).unwrap_or(0) < 512 {
        return vec![];
    }
    let fs0 = detect_fs(&s0);
    if fs0 != FsKind::Unknown {
        return vec![Partition {
            index: 1,
            scheme: Scheme::None,
            offset: 0,
            length: size,
            type_name: fs0.label().into(),
            name: String::new(),
            fs: fs0,
        }];
    }
    if s0[510] != 0x55 || s0[511] != 0xAA {
        return match foreign_fs_name(src, 0) {
            Some(n) => vec![Partition {
                index: 1,
                scheme: Scheme::None,
                offset: 0,
                length: size,
                type_name: n.into(),
                name: String::new(),
                fs: FsKind::Unknown,
            }],
            None => vec![],
        };
    }
    let entries: Vec<(u8, u8, u64, u64)> = (0..4)
        .map(|i| {
            let e = &s0[446 + i * 16..446 + i * 16 + 16];
            (e[0], e[4], le32(e, 8) as u64, le32(e, 12) as u64)
        })
        .collect();
    if entries.iter().any(|e| e.0 != 0 && e.0 != 0x80) {
        return vec![];
    }
    if entries.iter().any(|e| e.1 == 0xEE) {
        for ss in [512u64, 4096] {
            if let Some(v) = gpt(src, ss) {
                return v;
            }
        }
    }
    let mut out = vec![];
    let mut idx = 0u32;
    for &(_, t, lba, n) in &entries {
        if t == 0 || n == 0 {
            continue;
        }
        if matches!(t, 0x05 | 0x0F | 0x85) {
            // Extended partition: walk the chain of logical partitions.
            let ext_base = lba;
            let mut ebr = lba;
            for _ in 0..128 {
                let mut b = vec![0u8; 512];
                if src.read_lenient(ebr * 512, &mut b).unwrap_or(0) < 512
                    || b[510] != 0x55
                    || b[511] != 0xAA
                {
                    break;
                }
                let (t1, l1, n1) = (
                    b[446 + 4],
                    le32(&b, 446 + 8) as u64,
                    le32(&b, 446 + 12) as u64,
                );
                if t1 != 0 && n1 != 0 {
                    idx += 1;
                    out.push(finish(
                        src,
                        Partition {
                            index: idx,
                            scheme: Scheme::Mbr,
                            offset: (ebr + l1) * 512,
                            length: n1 * 512,
                            type_name: mbr_type_name(t1),
                            name: String::new(),
                            fs: FsKind::Unknown,
                        },
                    ));
                }
                let (t2, l2) = (b[462 + 4], le32(&b, 462 + 8) as u64);
                if !matches!(t2, 0x05 | 0x0F | 0x85) || l2 == 0 {
                    break;
                }
                ebr = ext_base + l2;
            }
            continue;
        }
        let offset = lba * 512;
        if offset >= size {
            continue;
        }
        idx += 1;
        out.push(finish(
            src,
            Partition {
                index: idx,
                scheme: Scheme::Mbr,
                offset,
                length: (n * 512).min(size - offset),
                type_name: mbr_type_name(t),
                name: String::new(),
                fs: FsKind::Unknown,
            },
        ));
    }
    out
}

fn gpt(src: &dyn Source, ss: u64) -> Option<Vec<Partition>> {
    let size = src.size();
    let primary = src.read_vec(ss, ss as usize).ok()?;
    let hdr = if valid_gpt_header(&primary) {
        primary
    } else {
        // Backup header in the last sector.
        let b = src.read_vec(size.checked_sub(ss)?, ss as usize).ok()?;
        valid_gpt_header(&b).then_some(b)?
    };
    let entries_lba = le64(&hdr, 72);
    let count = le32(&hdr, 80).min(1024) as usize;
    let esize = le32(&hdr, 84) as usize;
    if !(128..=4096).contains(&esize) {
        return None;
    }
    let table = src.read_vec(entries_lba * ss, count * esize).ok()?;
    let mut out = vec![];
    for i in 0..count {
        let e = table.get(i * esize..(i + 1) * esize)?;
        if e[..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first = le64(e, 32);
        let last = le64(e, 40);
        if last < first {
            continue;
        }
        let name: Vec<u16> = e[56..128]
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        out.push(finish(
            src,
            Partition {
                index: i as u32 + 1,
                scheme: Scheme::Gpt,
                offset: first * ss,
                length: (last - first + 1) * ss,
                type_name: gpt_type_name(&guid(&e[..16])),
                name: String::from_utf16_lossy(&name),
                fs: FsKind::Unknown,
            },
        ));
    }
    Some(out)
}

fn valid_gpt_header(b: &[u8]) -> bool {
    if b.len() < 92 || &b[..8] != b"EFI PART" {
        return false;
    }
    let hsize = le32(b, 12) as usize;
    if !(92..=b.len()).contains(&hsize) {
        return false;
    }
    let mut h = b[..hsize].to_vec();
    h[16..20].fill(0);
    crc32fast::hash(&h) == le32(b, 16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;

    fn fat32_boot() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
        b[11..13].copy_from_slice(&512u16.to_le_bytes());
        b[13] = 8;
        b[14..16].copy_from_slice(&32u16.to_le_bytes());
        b[16] = 2;
        b[32..36].copy_from_slice(&(1_000_000u32).to_le_bytes());
        b[36..40].copy_from_slice(&(1000u32).to_le_bytes());
        b[510] = 0x55;
        b[511] = 0xAA;
        b
    }

    #[test]
    fn mbr_with_fat32() {
        let mut disk = vec![0u8; 4 << 20];
        disk[446 + 4] = 0x0C;
        disk[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes());
        disk[446 + 12..446 + 16].copy_from_slice(&4096u32.to_le_bytes());
        disk[510] = 0x55;
        disk[511] = 0xAA;
        disk[2048 * 512..2049 * 512].copy_from_slice(&fat32_boot());
        let p = partitions(&MemSource::new(disk, "d"));
        assert_eq!(p.len(), 1);
        assert_eq!(
            (p[0].index, p[0].scheme, p[0].offset, p[0].fs),
            (1, Scheme::Mbr, 1 << 20, FsKind::Fat32)
        );
    }

    #[test]
    fn gpt_basic_data() {
        let mut disk = vec![0u8; 8 << 20];
        disk[446 + 4] = 0xEE;
        disk[446 + 8] = 1;
        disk[510] = 0x55;
        disk[511] = 0xAA;
        let mut e = vec![0u8; 128];
        e[..16].copy_from_slice(&[
            0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26,
            0x99, 0xC7,
        ]);
        e[16] = 1;
        e[32..40].copy_from_slice(&2048u64.to_le_bytes());
        e[40..48].copy_from_slice(&8191u64.to_le_bytes());
        for (i, c) in "Data".encode_utf16().enumerate() {
            e[56 + i * 2..58 + i * 2].copy_from_slice(&c.to_le_bytes());
        }
        disk[1024..1152].copy_from_slice(&e);
        let mut h = vec![0u8; 92];
        h[..8].copy_from_slice(b"EFI PART");
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        let crc = crc32fast::hash(&h);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        disk[512..604].copy_from_slice(&h);
        disk[2048 * 512..2049 * 512].copy_from_slice(&fat32_boot());
        let p = partitions(&MemSource::new(disk, "d"));
        assert_eq!(p.len(), 1);
        assert_eq!(
            (
                p[0].scheme,
                p[0].type_name.as_str(),
                p[0].name.as_str(),
                p[0].fs
            ),
            (Scheme::Gpt, "Basic data", "Data", FsKind::Fat32)
        );
    }
}
