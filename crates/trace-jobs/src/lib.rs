//! High-level jobs shared by the `trace` CLI and the desktop app. Each job
//! works inside a case: it logs `<job>.start` and `<job>.done` (or
//! `.failed` / `.cancelled`) to the audit log, stores what it recovers
//! under `evidence/` or `sources/`, hashes every file and appends the
//! evidence items.

pub use trace_carve;
pub use trace_core;
pub use trace_disk;
pub use trace_fs;
pub use trace_health;
pub use trace_mobile;
pub use trace_sqlite;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use trace_carve::{CarveOptions, Category};
use trace_core::case::{sanitize_name, sanitize_rel_path};
use trace_core::progress::Scaled;
use trace_core::{Case, EvidenceItem, ItemKind, ItemState, Progress};
use trace_disk::{FsKind, ImageResult, Partition, Source, SubSource};
use trace_fs::DataStatus;
use trace_mobile::android::Method;

/// `Documents\Trace\<id>` (or `~/Documents/Trace/<id>`).
pub fn default_case_dir(id: &str) -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Documents").join("Trace").join(sanitize_name(id))
}

/// Partitions of a drive or image, each with a source limited to it.
pub fn describe_source(path: &Path) -> Result<Vec<(Partition, Arc<dyn Source>)>> {
    let src = trace_disk::open_shared(path)?;
    Ok(trace_disk::partitions(&*src)
        .into_iter()
        .map(|p| {
            let sub: Arc<dyn Source> = Arc::new(SubSource::new(
                src.clone(),
                p.offset,
                p.length,
                &format!("{} partition {}", src.name(), p.index),
            ));
            (p, sub)
        })
        .collect())
}

fn source_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

/// Runs `f` between `<action>.start` and `<action>.done/.failed/.cancelled`.
fn logged<T>(
    case: &Case,
    action: &str,
    start: Value,
    progress: &dyn Progress,
    f: impl FnOnce() -> Result<(T, Value)>,
) -> Result<T> {
    case.log(&format!("{action}.start"), start)?;
    match f() {
        Ok((t, done)) => {
            let tail = if progress.cancelled() {
                "cancelled"
            } else {
                "done"
            };
            case.log(&format!("{action}.{tail}"), done)?;
            Ok(t)
        }
        Err(e) => {
            let _ = case.log(
                &format!("{action}.failed"),
                json!({ "error": format!("{e:#}") }),
            );
            Err(e)
        }
    }
}

/// Collects items and writes them to the case in batches.
struct Sink<'a> {
    case: &'a Case,
    buf: Vec<EvidenceItem>,
    all: Vec<EvidenceItem>,
}

impl<'a> Sink<'a> {
    fn new(case: &'a Case) -> Self {
        Self {
            case,
            buf: vec![],
            all: vec![],
        }
    }
    fn push(&mut self, it: EvidenceItem) -> Result<()> {
        self.buf.push(it);
        if self.buf.len() >= 500 {
            self.flush()?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        let v = std::mem::take(&mut self.buf);
        self.all.extend(self.case.add_items(v)?);
        Ok(())
    }
    fn finish(mut self) -> Result<Vec<EvidenceItem>> {
        self.flush()?;
        Ok(self.all)
    }
}

fn summary(items: &[EvidenceItem]) -> Value {
    json!({ "items": items.len(), "deleted": items.iter().filter(|i| i.is_deleted()).count() })
}

// ------------------------------------------------------------------ imaging

/// Bit-for-bit, hashed image of a drive or image into `sources/`.
pub fn acquire(case: &Case, source: &Path, progress: &dyn Progress) -> Result<ImageResult> {
    let name = source_name(source);
    logged(
        case,
        "image",
        json!({ "source": source.display().to_string() }),
        progress,
        || {
            let src = trace_disk::open_source(source)?;
            let out = case.unique_path(&format!("sources/{}.img", sanitize_name(&name)));
            let r = trace_disk::image_to_file(&*src, &out, progress)?;
            let detail = json!({ "source": source.display().to_string(), "image": case.rel(&out), "bytes": r.bytes, "sha256": r.sha256, "md5": r.md5,
            "bad_bytes": r.bad_bytes, "bad_ranges": r.bad_ranges.len(), "seconds": r.seconds });
            Ok((r, detail))
        },
    )
}

// ------------------------------------------------------------------ deleted files

#[derive(Debug, Clone)]
pub struct RecoverOptions {
    /// Only this partition (1-based); `None` = every supported one.
    pub partition: Option<u32>,
    /// Copy file contents into the case (otherwise list only).
    pub extract: bool,
    /// Also copy files whose clusters now belong to other files.
    pub include_overwritten: bool,
}

/// Deleted files and folders from NTFS / FAT / exFAT records, with names.
pub fn recover_files(
    case: &Case,
    source: &Path,
    opts: &RecoverOptions,
    progress: &dyn Progress,
) -> Result<Vec<EvidenceItem>> {
    let name = source_name(source);
    logged(
        case,
        "recover",
        json!({ "source": source.display().to_string(), "partition": opts.partition, "include_overwritten": opts.include_overwritten }),
        progress,
        || {
            let parts: Vec<(Partition, Arc<dyn Source>)> = describe_source(source)?
                .into_iter()
                .filter(|(p, _)| p.fs.supported() && opts.partition.is_none_or(|i| i == p.index))
                .collect();
            if parts.is_empty() {
                bail!(
                    "no NTFS, FAT or exFAT file system found{}; use deep scan instead",
                    opts.partition
                        .map(|p| format!(" on partition {p}"))
                        .unwrap_or_default()
                );
            }
            let mut sink = Sink::new(case);
            let mut per_part = vec![];
            for (p, sub) in parts {
                if progress.cancelled() {
                    break;
                }
                let fs = trace_fs::open(sub).with_context(|| format!("partition {}", p.index))?;
                progress.message(&format!(
                    "Partition {} ({}{}): reading file system records",
                    p.index,
                    p.fs.label(),
                    if fs.label().is_empty() {
                        String::new()
                    } else {
                        format!(" \"{}\"", fs.label())
                    }
                ));
                let mut deleted = vec![];
                fs.walk(progress, &mut |e| {
                    if e.deleted && !e.is_dir {
                        deleted.push(e);
                    }
                })?;
                let wanted: Vec<_> = deleted
                    .into_iter()
                    .filter(|e| opts.include_overwritten || e.status != DataStatus::Overwritten)
                    .collect();
                let total: u64 = wanted.iter().map(|e| e.size).sum();
                progress.message(&format!(
                    "Partition {}: {} deleted files, {:.1} MB",
                    p.index,
                    wanted.len(),
                    total as f64 / 1e6
                ));
                progress.set_total(total.max(1));
                let mut done = 0u64;
                let mut count = 0usize;
                for e in &wanted {
                    if progress.cancelled() {
                        break;
                    }
                    let state = match e.status {
                        DataStatus::Intact => ItemState::Deleted,
                        _ => ItemState::Partial,
                    };
                    let confidence = match e.status {
                        DataStatus::Intact => 95,
                        DataStatus::Unknown => 60,
                        DataStatus::PartlyOverwritten => 40,
                        DataStatus::Overwritten => 10,
                    };
                    let detail = match p.fs {
                        FsKind::Ntfs => format!("MFT record {}", e.id),
                        _ => format!("directory entry at byte {}", p.offset + e.id),
                    };
                    let mut it =
                        EvidenceItem::new(ItemKind::File, state, "Deleted files", e.name.clone())
                            .body(if e.folder().is_empty() {
                                "/".to_string()
                            } else {
                                e.folder().to_string()
                            })
                            .at(e.modified.or(e.created))
                            .field("path", e.path.clone())
                            .field("size", e.size.to_string())
                            .field(
                                "created",
                                e.created.map(|t| t.to_rfc3339()).unwrap_or_default(),
                            )
                            .field(
                                "modified",
                                e.modified.map(|t| t.to_rfc3339()).unwrap_or_default(),
                            )
                            .field(
                                "accessed",
                                e.accessed.map(|t| t.to_rfc3339()).unwrap_or_default(),
                            )
                            .field("data", e.status.label())
                            .field(
                                "file system",
                                format!("{} partition {}", p.fs.label(), p.index),
                            )
                            .field("note", e.note.clone())
                            .source(&name, Some(e.path.clone()), detail)
                            .confidence(confidence);
                    if let Some(o) = e.first_offset() {
                        it = it.offset(p.offset + o);
                    }
                    if opts.extract {
                        let rel = format!(
                            "evidence/recovered/{}/p{}/{}",
                            sanitize_name(&name),
                            p.index,
                            sanitize_rel_path(&e.path)
                        );
                        let path = case.unique_path(&rel);
                        match case.store_with(&path, |w| fs.read(e, w).map(|_| ())) {
                            Ok(f) => {
                                if is_photo(&e.name) {
                                    if let Some(g) = trace_mobile::parsers::photo_gps(&path) {
                                        sink.push(gps_item(&name, &e.path, &e.name, &g, state))?;
                                    }
                                }
                                it = it.with_file(f);
                            }
                            Err(err) => progress.warn(&format!("{}: {err}", e.path)),
                        }
                    }
                    sink.push(it)?;
                    count += 1;
                    done += e.size;
                    progress.set_position(done);
                }
                per_part.push(
                    json!({ "partition": p.index, "fs": p.fs.label(), "deleted_files": count }),
                );
            }
            let items = sink.finish()?;
            let mut d = summary(&items);
            d["source"] = json!(source.display().to_string());
            d["partitions"] = json!(per_part);
            Ok((items, d))
        },
    )
}

fn is_photo(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        ".jpg", ".jpeg", ".heic", ".heif", ".tif", ".tiff", ".dng", ".png", ".webp", ".cr2",
        ".nef", ".arw",
    ]
    .iter()
    .any(|e| n.ends_with(e))
}

fn gps_item(
    source: &str,
    path: &str,
    name: &str,
    g: &trace_mobile::parsers::PhotoGps,
    state: ItemState,
) -> EvidenceItem {
    let mut it = EvidenceItem::new(
        ItemKind::Location,
        state,
        "Photo GPS",
        format!("Photo taken · {name}"),
    )
    .at(g.taken)
    .field("latitude", format!("{:.6}", g.latitude))
    .field("longitude", format!("{:.6}", g.longitude))
    .field("camera", g.camera.clone())
    .field("file", path.to_string())
    .source(source, Some(path.to_string()), "EXIF GPS");
    it.state = state;
    it
}

// ------------------------------------------------------------------ deep scan

#[derive(Debug, Clone, Default)]
pub struct CarveJob {
    /// Format ids (see `trace_carve::ALL_FORMATS`); empty = all.
    pub formats: Vec<String>,
    /// Only scan the free space of this partition.
    pub free_space_partition: Option<u32>,
    /// Look at every byte offset, not only sector starts (slower; finds
    /// files embedded in other files).
    pub any_offset: bool,
}

/// Signature carving with exact lengths.
pub fn carve(
    case: &Case,
    source: &Path,
    job: &CarveJob,
    progress: &dyn Progress,
) -> Result<Vec<EvidenceItem>> {
    let name = source_name(source);
    logged(
        case,
        "carve",
        json!({ "source": source.display().to_string(), "formats": job.formats, "free_space_partition": job.free_space_partition }),
        progress,
        || {
            let formats: Vec<&'static str> = job
                .formats
                .iter()
                .filter_map(|f| {
                    let f = f.to_ascii_lowercase();
                    let f = match f.as_str() {
                        "mp4" | "mov" | "heic" | "m4a" | "3gp" | "avif" => "isobmff",
                        "wav" | "avi" | "webp" => "riff",
                        "docx" | "xlsx" | "pptx" | "apk" | "jar" | "epub" | "odt" => "zip",
                        "doc" | "xls" | "ppt" | "msg" => "ole",
                        "jpeg" => "jpg",
                        "tif" => "tiff",
                        "db" => "sqlite",
                        o => o,
                    };
                    trace_carve::ALL_FORMATS
                        .iter()
                        .find(|x| x.id == f)
                        .map(|x| x.id)
                })
                .collect();
            if !job.formats.is_empty() && formats.is_empty() {
                bail!(
                    "unknown formats {:?}; known: {}",
                    job.formats,
                    trace_carve::ALL_FORMATS
                        .iter()
                        .map(|f| f.id)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            let whole = trace_disk::open_shared(source)?;
            let (src, base, ranges): (Arc<dyn Source>, u64, Option<Vec<(u64, u64)>>) =
                match job.free_space_partition {
                    Some(idx) => {
                        let (p, sub) = describe_source(source)?
                            .into_iter()
                            .find(|(p, _)| p.index == idx)
                            .ok_or_else(|| anyhow!("no partition {idx}"))?;
                        progress.message(&format!("Reading free space map of partition {idx}"));
                        let fs = trace_fs::open(sub.clone())?;
                        let free = fs.unallocated()?;
                        progress.message(&format!(
                            "Scanning {:.1} MB of free space",
                            free.iter().map(|r| r.1).sum::<u64>() as f64 / 1e6
                        ));
                        (sub, p.offset, Some(free))
                    }
                    None => (whole, 0, None),
                };
            let opts = CarveOptions {
                formats,
                alignment: if job.any_offset { 1 } else { 512 },
                ranges,
                ..Default::default()
            };
            let mut sink = Sink::new(case);
            let mut err: Option<anyhow::Error> = None;
            let stats = trace_carve::carve(&*src, &opts, progress, &mut |c| {
                if err.is_some() {
                    return;
                }
                let abs = base + c.offset;
                let fname = format!("{abs:012x}.{}", c.ext);
                let rel = format!(
                    "evidence/carved/{}/{}/{}",
                    sanitize_name(&name),
                    c.category.folder(),
                    fname
                );
                let path = case.unique_path(&rel);
                let r = case
                    .store_with(&path, |w| trace_carve::extract(&*src, &c, w).map(|_| ()))
                    .map_err(anyhow::Error::from)
                    .and_then(|f| {
                        let mut it = EvidenceItem::new(
                            ItemKind::File,
                            ItemState::Carved,
                            "Deep scan",
                            fname.clone(),
                        )
                        .body(c.category.folder())
                        .field("size", c.length.to_string())
                        .field("details", c.note.clone())
                        .field("complete", if c.complete { "yes" } else { "end estimated" })
                        .source(
                            &name,
                            None,
                            format!("{} at byte {abs}", c.ext.to_uppercase()),
                        )
                        .offset(abs)
                        .confidence(if c.complete { 95 } else { 60 })
                        .with_file(f);
                        if c.category == Category::Photo {
                            if let Some(g) = trace_mobile::parsers::photo_gps(&path) {
                                it.timestamp = g.taken;
                                sink.push(gps_item(
                                    &name,
                                    &format!("byte {abs}"),
                                    &fname,
                                    &g,
                                    ItemState::Carved,
                                ))?;
                            }
                        }
                        sink.push(it)
                    });
                if let Err(e) = r {
                    err = Some(e);
                }
            })?;
            if let Some(e) = err {
                return Err(e);
            }
            let items = sink.finish()?;
            let mut d = summary(&items);
            d["source"] = json!(source.display().to_string());
            d["scanned_bytes"] = json!(stats.scanned_bytes);
            Ok((items, d))
        },
    )
}

// ------------------------------------------------------------------ phones

/// Runs every parser over a folder of phone files.
pub fn analyze_tree(
    case: &Case,
    folder: &Path,
    name: &str,
    exif: bool,
    progress: &dyn Progress,
) -> Result<Vec<EvidenceItem>> {
    logged(
        case,
        "analyze",
        json!({ "source": name, "folder": folder.display().to_string() }),
        progress,
        || {
            let items = analyze_into(case, folder, name, exif, progress)?;
            let mut d = summary(&items);
            d["source"] = json!(name);
            Ok((items, d))
        },
    )
}

fn analyze_into(
    case: &Case,
    folder: &Path,
    name: &str,
    exif: bool,
    progress: &dyn Progress,
) -> Result<Vec<EvidenceItem>> {
    let opts = trace_mobile::AnalyzeOptions {
        source: name.to_string(),
        case_dir: case.dir.clone(),
        out_dir: case.path(&format!("evidence/extracted/{}", sanitize_name(name))),
        exif,
    };
    let mut sink = Sink::new(case);
    let mut err = None;
    let stats = trace_mobile::analyze_tree(folder, &opts, progress, &mut |it| {
        if err.is_none() {
            if let Err(e) = sink.push(it) {
                err = Some(e);
            }
        }
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    for e in stats.errors.iter().take(20) {
        progress.warn(e);
    }
    sink.finish()
}

/// Android extraction over ADB, then analysis.
pub fn android(
    case: &Case,
    serial: &str,
    method: Method,
    progress: &dyn Progress,
) -> Result<Vec<EvidenceItem>> {
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let out = case.path(&format!(
        "sources/android-{}-{stamp}",
        sanitize_name(serial)
    ));
    let info = trace_mobile::android::device_info(serial).ok();
    logged(
        case,
        "android",
        json!({ "serial": serial, "method": method, "device": info }),
        progress,
        || {
            let ex = {
                let p = Scaled::new(progress, 0, 700);
                trace_mobile::android::extract(serial, method, &out, &p)?
            };
            let label = format!("{} {}", ex.device.manufacturer, ex.device.model)
                .trim()
                .to_string();
            let label = if label.is_empty() {
                serial.to_string()
            } else {
                label
            };
            let mut items = vec![];
            if !progress.cancelled() {
                if let (Method::Partition, Some(img)) = (method, &ex.image) {
                    // Deleted files on modern phones are unrecoverable (per-file
                    // keys), but older or unencrypted phones still give results.
                    items = carve(case, img, &CarveJob::default(), progress)?;
                } else {
                    progress.set_total(1000);
                    let p = Scaled::new(progress, 700, 300);
                    items = analyze_into(case, &ex.folder, &label, true, &p)?;
                }
            }
            let mut d = summary(&items);
            d["device"] =
                json!({ "model": label, "android": ex.device.android_version, "serial": serial });
            d["extracted_bytes"] = json!(ex.bytes);
            d["folder"] = json!(case.rel(&ex.folder));
            if let Some(dg) = &ex.image_digests {
                d["image_sha256"] = json!(dg.sha256);
                d["image_md5"] = json!(dg.md5);
            }
            d["notes"] = json!(ex.notes);
            Ok((items, d))
        },
    )
}

/// Full iPhone backup over USB, then decryption and analysis.
pub fn iphone(
    case: &Case,
    udid: &str,
    password: Option<&str>,
    progress: &dyn Progress,
) -> Result<Vec<EvidenceItem>> {
    let dev = trace_mobile::ios::devices()
        .ok()
        .and_then(|v| v.into_iter().find(|d| d.udid == udid));
    let out = case.path(&format!("sources/iphone-{}", sanitize_name(udid)));
    let folder = logged(
        case,
        "iphone.backup",
        json!({ "udid": udid, "device": dev.as_ref().map(|d| json!({ "device_name": d.name, "model": d.product_type, "ios": d.ios_version })) }),
        progress,
        || {
            let p = Scaled::new(progress, 0, 500);
            let f = trace_mobile::ios::backup(udid, &out, &p)?;
            Ok((f.clone(), json!({ "backup": case.rel(&f) })))
        },
    )?;
    if progress.cancelled() {
        return Ok(vec![]);
    }
    import_backup(case, &folder, password, progress)
}

/// Opens (decrypts) an iPhone backup, unpacks it into the case and analyses it.
pub fn import_backup(
    case: &Case,
    folder: &Path,
    password: Option<&str>,
    progress: &dyn Progress,
) -> Result<Vec<EvidenceItem>> {
    let info = trace_mobile::backup::backup_info(folder)
        .ok_or_else(|| anyhow!("{} is not an iPhone backup folder", folder.display()))?;
    let label = if info.device_name.is_empty() {
        "iPhone backup".to_string()
    } else {
        format!("{} backup", info.device_name)
    };
    // The password itself is never logged.
    logged(
        case,
        "ios.import",
        json!({ "source": folder.display().to_string(), "device": { "device_name": info.device_name, "model": info.product_type, "ios": info.ios_version }, "encrypted": info.encrypted }),
        progress,
        || {
            let b = trace_mobile::backup::Backup::open(folder, password, progress)?;
            let out = case.path(&format!("sources/{}-files", sanitize_name(&label)));
            progress.set_total(1000);
            let (n, bytes, errs) = {
                let p = Scaled::new(progress, 0, 500);
                b.unpack(&out, &p)?
            };
            let items = if progress.cancelled() {
                vec![]
            } else {
                let p = Scaled::new(progress, 500, 500);
                analyze_into(case, &out, &label, true, &p)?
            };
            let mut d = summary(&items);
            d["files"] = json!(n);
            d["bytes"] = json!(bytes);
            d["unreadable_files"] = json!(errs.len());
            d["folder"] = json!(case.rel(&out));
            d["source"] = json!(folder.display().to_string());
            Ok((items, d))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use trace_core::NoProgress;

    #[test]
    fn recover_and_carve_into_a_case() {
        let img = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/ntfs.img");
        if !img.exists() {
            eprintln!("testdata missing; run scripts/make-test-images.sh");
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let case = Case::create(&d.path().join("C-0001"), "C-0001", "Test", "CI").unwrap();
        let rec = recover_files(
            &case,
            &img,
            &RecoverOptions {
                partition: None,
                extract: true,
                include_overwritten: false,
            },
            &NoProgress,
        )
        .unwrap();
        let pdf = rec
            .iter()
            .find(|i| i.title == "Quarterly report final.pdf")
            .expect("pdf recovered");
        assert_eq!(pdf.state, ItemState::Deleted);
        assert_eq!(pdf.body, "Documents");
        let f = pdf.file.as_ref().unwrap();
        assert_eq!(
            trace_core::hash::hash_file(&case.path(&f.path)).unwrap(),
            f.digests
        );
        // GPS from the recovered photo.
        assert!(rec
            .iter()
            .any(|i| i.app == "Photo GPS" && i.coordinates().is_some()));
        let carved = carve(
            &case,
            &img,
            &CarveJob {
                formats: vec!["jpg".into()],
                free_space_partition: Some(1),
                any_offset: false,
            },
            &NoProgress,
        )
        .unwrap();
        assert!(carved
            .iter()
            .any(|i| i.kind == ItemKind::File && i.state == ItemState::Carved));
        let all = case.items().unwrap();
        assert_eq!(all.len(), rec.len() + carved.len());
        assert_eq!(case.verify_log().unwrap(), Ok(5));
        let acts: Vec<String> = case
            .audit_entries()
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert_eq!(
            acts,
            [
                "case.created",
                "recover.start",
                "recover.done",
                "carve.start",
                "carve.done"
            ]
        );
        let html = trace_core::report::render_html(&case, &Default::default()).unwrap();
        assert!(html.contains("Quarterly report final.pdf"));
    }
}
