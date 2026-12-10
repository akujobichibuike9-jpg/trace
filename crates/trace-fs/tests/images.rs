//! Recovers the deleted files from the FAT32, exFAT and NTFS test images
//! and checks names, folders and exact content. Skipped when
//! `scripts/make-test-images.sh` has not been run.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use trace_core::hash::sha256_hex;
use trace_core::NoProgress;
use trace_fs::{open, DataStatus, Entry};

fn manifest(p: &std::path::Path) -> Option<HashMap<String, String>> {
    let m = std::fs::read_to_string(p).ok()?;
    Some(
        m.lines()
            .filter_map(|l| {
                let p: Vec<&str> = l.split('"').collect();
                (p.len() >= 4).then(|| (p[1].to_string(), p[3].to_string()))
            })
            .collect(),
    )
}

/// FAT short (8.3) names have no long-name entry, so deletion destroys
/// their first letter for good; Trace shows it as `_`.
fn same_path(got: &str, want: &str, note: &str) -> bool {
    if got.eq_ignore_ascii_case(want) {
        return true;
    }
    if !note.contains("first letter") {
        return false;
    }
    let (gd, gn) = got.rsplit_once('/').unwrap_or(("", got));
    let (wd, wn) = want.rsplit_once('/').unwrap_or(("", want));
    gd.eq_ignore_ascii_case(wd) && gn.starts_with('_') && gn[1..].eq_ignore_ascii_case(&wn[1..])
}

#[test]
fn recovers_deleted_files_with_names() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
    let Some(deleted) = manifest(&dir.join("deleted.json")) else {
        eprintln!("testdata missing; run scripts/make-test-images.sh");
        return;
    };
    for img in ["fat32.img", "exfat.img", "ntfs.img"] {
        let src: Arc<dyn trace_disk::Source> = trace_disk::open_shared(&dir.join(img)).unwrap();
        let fs = open(src).unwrap();
        let mut all: Vec<Entry> = vec![];
        fs.walk(&NoProgress, &mut |e| all.push(e)).unwrap();
        for e in &all {
            println!(
                "{img}: {:>4} {:6} {:9} {:?} {}",
                if e.deleted { "DEL" } else { "" },
                if e.is_dir { "dir" } else { "" },
                e.size,
                e.status,
                e.path
            );
        }
        for (path, sha) in &deleted {
            let e = all
                .iter()
                .find(|e| e.deleted && !e.is_dir && same_path(&e.path, path, &e.note))
                .unwrap_or_else(|| panic!("{img}: deleted {path} not found"));
            assert_eq!(e.status, DataStatus::Intact, "{img}: {path}");
            assert!(e.modified.is_some(), "{img}: {path} has no date");
            let mut data = vec![];
            fs.read(e, &mut data).unwrap();
            assert_eq!(&sha256_hex(&data), sha, "{img}: {path} content differs");
        }
        assert!(
            all.iter().any(|e| e.path == "keep.txt" && !e.deleted),
            "{img}: live file missing"
        );
        assert!(
            all.iter()
                .any(|e| e.path == "DCIM/Camera/IMG_0002.jpg" && !e.deleted),
            "{img}: live photo missing"
        );
        assert!(
            all.iter()
                .any(|e| e.path == "Recordings" && e.is_dir && e.deleted),
            "{img}: deleted folder missing"
        );
        let free: u64 = fs.unallocated().unwrap().iter().map(|r| r.1).sum();
        assert!(free > 1 << 20, "{img}: no free space found");
    }
}

#[test]
fn recovers_deleted_compressed_ntfs_file() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
    let Some(want) = manifest(&dir.join("compressed.json")) else {
        eprintln!("testdata missing; run scripts/make-test-images.sh");
        return;
    };
    let fs = open(trace_disk::open_shared(&dir.join("ntfs-compressed.img")).unwrap()).unwrap();
    let mut all: Vec<Entry> = vec![];
    fs.walk(&NoProgress, &mut |e| all.push(e)).unwrap();
    let e = all
        .iter()
        .find(|e| e.path == "log.txt")
        .expect("log.txt not found");
    assert!(e.deleted && e.note.contains("compressed"), "{e:?}");
    let mut data = vec![];
    fs.read(e, &mut data).unwrap();
    assert_eq!(sha256_hex(&data), want["log.txt"]);
}
