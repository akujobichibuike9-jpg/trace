//! Carves the test images and checks every carved file against the known
//! originals. Skipped when `scripts/make-test-images.sh` has not been run.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use trace_carve::{carve, extract, CarveOptions};
use trace_core::hash::sha256_hex;
use trace_core::NoProgress;
use trace_disk::open_source;

#[test]
fn carves_known_files_exactly() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
    let Ok(m) = std::fs::read_to_string(dir.join("manifest.json")) else {
        eprintln!("testdata missing; run scripts/make-test-images.sh");
        return;
    };
    let want: HashMap<String, String> = m
        .lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.split('"').collect();
            (p.len() >= 4).then(|| (p[3].to_string(), p[1].to_string()))
        })
        .collect();

    for img in ["fat32.img", "exfat.img", "ntfs.img"] {
        let src = open_source(&dir.join(img)).unwrap();
        let mut found = vec![];
        let stats = carve(&*src, &CarveOptions::default(), &NoProgress, &mut |c| found.push(c)).unwrap();
        let mut matched = HashSet::new();
        for c in &found {
            let mut data = vec![];
            extract(&*src, c, &mut data).unwrap();
            if let Some(name) = want.get(&sha256_hex(&data)) {
                matched.insert(name.clone());
            }
            println!("{img}: {:>9} {:>8} {:5} {}", c.offset, c.length, c.ext, c.note);
        }
        for name in ["IMG_0001.jpg", "IMG_0002.jpg", "Quarterly report final.pdf", "Budget 2026.xlsx", "screenshot.png", "voice memo.wav"] {
            assert!(matched.contains(name), "{img}: {name} not carved exactly ({} found)", stats.found);
        }
    }
}
