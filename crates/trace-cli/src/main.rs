//! `trace`: the Trace engines on the command line.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;
use trace_jobs::trace_core::{CancelToken, Case, ItemKind, Progress};
use trace_jobs::trace_health::{self, surface};
use trace_jobs::trace_mobile::{self, android::Method};
use trace_jobs::{trace_disk, trace_sqlite};

#[derive(Parser)]
#[command(
    name = "trace",
    version,
    about = "Forensic recovery for drives, memory cards and phones. Read-only, hashed and logged."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List physical drives.
    Drives,
    /// Show the partition table and file systems of a drive or image.
    Partitions { source: PathBuf },
    /// Make a hashed, bit-for-bit image of a drive into the case.
    Image {
        source: PathBuf,
        #[arg(long)]
        case: PathBuf,
    },
    /// Recover deleted files (with names) from NTFS, FAT and exFAT.
    Recover {
        source: PathBuf,
        #[arg(long)]
        case: PathBuf,
        /// Only this partition number.
        #[arg(long)]
        partition: Option<u32>,
        /// Also copy files whose data has been overwritten.
        #[arg(long)]
        include_overwritten: bool,
        /// List only; do not copy file contents.
        #[arg(long)]
        list_only: bool,
    },
    /// Deep scan: find files by structure anywhere on a source.
    Carve {
        source: PathBuf,
        #[arg(long)]
        case: PathBuf,
        /// Comma-separated formats (jpg,png,isobmff,pdf,zip,sqlite…); default all.
        #[arg(long, value_delimiter = ',')]
        types: Vec<String>,
        /// Only the free space of this partition.
        #[arg(long)]
        free_space: Option<u32>,
        /// Check every byte offset, not only sector starts (slow).
        #[arg(long)]
        any_offset: bool,
    },
    /// Android phones over ADB.
    Android {
        #[command(subcommand)]
        cmd: AndroidCmd,
    },
    /// iPhones and iPhone backups.
    Ios {
        #[command(subcommand)]
        cmd: IosCmd,
    },
    /// Run every app parser over a folder of extracted phone files.
    Analyze {
        folder: PathBuf,
        #[arg(long)]
        case: PathBuf,
        /// Source name shown on each item.
        #[arg(long)]
        name: Option<String>,
    },
    /// Read a SQLite database forensically.
    Sqlite {
        file: PathBuf,
        /// Show recovered (deleted or earlier-version) rows.
        #[arg(long)]
        deleted: bool,
        /// Show live rows of this table.
        #[arg(long)]
        table: Option<String>,
        /// One JSON object per row.
        #[arg(long)]
        json: bool,
    },
    /// S.M.A.R.T. health of every drive.
    Health,
    /// Read-only surface scan of a drive.
    Surface {
        source: PathBuf,
        /// Quick scan: read only this many blocks spread across the drive.
        #[arg(long)]
        quick: Option<u64>,
    },
    /// Case management.
    Case {
        #[command(subcommand)]
        cmd: CaseCmd,
    },
    /// Write the HTML report of a case.
    Report {
        case: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Only deleted and recovered items.
        #[arg(long)]
        deleted_only: bool,
    },
}

#[derive(Subcommand)]
enum AndroidCmd {
    /// List connected phones.
    Devices,
    /// Show details of one phone.
    Info { serial: String },
    /// Extract and analyse a phone.
    Extract {
        serial: String,
        /// logical, filesystem (root) or partition (root).
        #[arg(long, default_value = "logical")]
        method: String,
        #[arg(long)]
        case: PathBuf,
    },
}

#[derive(Subcommand)]
enum IosCmd {
    /// List connected iPhones.
    Devices,
    /// List backups on this computer.
    Backups,
    /// Ask an iPhone to trust this computer.
    Pair { udid: String },
    /// Back up an iPhone over USB and analyse the backup.
    Backup {
        udid: String,
        #[arg(long)]
        case: PathBuf,
        /// Backup password (or set TRACE_BACKUP_PASSWORD).
        #[arg(long, env = "TRACE_BACKUP_PASSWORD", hide_env_values = true)]
        password: Option<String>,
    },
    /// Decrypt and analyse an existing backup folder.
    Import {
        folder: PathBuf,
        #[arg(long)]
        case: PathBuf,
        #[arg(long, env = "TRACE_BACKUP_PASSWORD", hide_env_values = true)]
        password: Option<String>,
    },
}

#[derive(Subcommand)]
enum CaseCmd {
    /// Create a case folder.
    New {
        dir: PathBuf,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "")]
        examiner: String,
    },
    /// Check the audit log chain and every evidence file's hash.
    Verify { dir: PathBuf },
    /// Summary of a case.
    Show { dir: PathBuf },
}

// ------------------------------------------------------------------ progress

struct Console {
    cancel: CancelToken,
    total: AtomicU64,
    pos: AtomicU64,
    msg: Mutex<String>,
    last: Mutex<Instant>,
    tty: bool,
}

impl Console {
    fn new(cancel: CancelToken) -> Self {
        Self {
            cancel,
            total: 0.into(),
            pos: 0.into(),
            msg: Mutex::new(String::new()),
            last: Mutex::new(Instant::now()),
            tty: std::io::stderr().is_terminal(),
        }
    }
    fn draw(&self, force: bool) {
        if !self.tty {
            return;
        }
        let mut last = self.last.lock().unwrap();
        if !force && last.elapsed().as_millis() < 200 {
            return;
        }
        *last = Instant::now();
        let t = self.total.load(Ordering::Relaxed);
        let p = self.pos.load(Ordering::Relaxed);
        let pct = if t > 0 {
            format!("{:>3}%", (p.min(t) * 100 / t))
        } else {
            "    ".into()
        };
        let m: String = self.msg.lock().unwrap().chars().take(90).collect();
        eprint!("\r\x1b[2K[{pct}] {m}");
        let _ = std::io::stderr().flush();
    }
    fn done(&self) {
        if self.tty {
            eprint!("\r\x1b[2K");
        }
    }
}

impl Progress for Console {
    fn set_total(&self, t: u64) {
        self.total.store(t, Ordering::Relaxed);
        self.pos.store(0, Ordering::Relaxed);
        self.draw(true);
    }
    fn set_position(&self, p: u64) {
        self.pos.store(p, Ordering::Relaxed);
        self.draw(false);
    }
    fn message(&self, m: &str) {
        *self.msg.lock().unwrap() = m.to_string();
        if self.tty {
            self.draw(true);
        } else {
            eprintln!("{m}");
        }
    }
    fn warn(&self, m: &str) {
        if self.tty {
            eprint!("\r\x1b[2K");
        }
        eprintln!("warning: {m}");
        self.draw(true);
    }
    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

// ------------------------------------------------------------------ helpers

fn open_case(dir: &Path) -> Result<Case> {
    let examiner = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    Case::open_or_create(dir, &examiner).with_context(|| format!("case {}", dir.display()))
}

fn mb(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1} GB", n as f64 / 1e9)
    } else if n >= 1_000_000 {
        format!("{:.1} MB", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.0} KB", n as f64 / 1e3)
    } else {
        format!("{n} B")
    }
}

fn report_items(
    case: &Case,
    items: &[trace_jobs::trace_core::EvidenceItem],
    what: &str,
    cancelled: bool,
) {
    let deleted = items.iter().filter(|i| i.is_deleted()).count();
    println!(
        "{} {what}: {} items, {} deleted or recovered{}",
        case.info.id,
        items.len(),
        deleted,
        if cancelled { " (stopped early)" } else { "" }
    );
    let mut by: std::collections::BTreeMap<(&str, &str), usize> = Default::default();
    for i in items {
        *by.entry((i.app.as_str(), i.kind.label())).or_default() += 1;
    }
    for ((app, kind), n) in by {
        println!("  {n:>7}  {app} · {kind}");
    }
}

fn method(s: &str) -> Result<Method> {
    Ok(match s.to_ascii_lowercase().replace('-', "_").as_str() {
        "logical" | "adb" => Method::Logical,
        "filesystem" | "full_file_system" | "ffs" | "root" => Method::FullFileSystem,
        "partition" | "physical" | "image" => Method::Partition,
        _ => bail!("unknown method {s}: use logical, filesystem or partition"),
    })
}

fn main() {
    let cli = Cli::parse();
    let cancel = CancelToken::new();
    {
        let c = cancel.clone();
        let _ = ctrlc::set_handler(move || {
            if c.is_cancelled() {
                std::process::exit(130);
            }
            eprintln!("\nStopping… (press Ctrl+C again to quit at once)");
            c.cancel();
        });
    }
    let p = Console::new(cancel);
    let r = run(cli, &p);
    p.done();
    if let Err(e) = r {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli, p: &Console) -> Result<()> {
    match cli.cmd {
        Cmd::Drives => {
            let d = trace_disk::list_drives()?;
            if d.is_empty() {
                println!("No drives found.");
            }
            for x in d {
                let kind = match x.rotational {
                    Some(true) => "HDD",
                    Some(false) => "SSD/flash",
                    None => "",
                };
                println!(
                    "{:<22} {:>9}  {:<6} {:<10} {}  {}",
                    x.path,
                    mb(x.size),
                    x.bus,
                    kind,
                    x.model,
                    x.volumes.join(" ")
                );
            }
        }
        Cmd::Partitions { source } => {
            let src = trace_disk::open_source(&source)?;
            println!("{}: {}", src.name(), mb(src.size()));
            let parts = trace_disk::partitions(&*src);
            if parts.is_empty() {
                println!("  No partition table or known file system (deep scan still works).");
            }
            for x in parts {
                println!(
                    "  #{:<3} {:?}  offset {:>12}  {:>9}  {:<8} {} {}",
                    x.index,
                    x.scheme,
                    x.offset,
                    mb(x.length),
                    x.fs.label(),
                    x.type_name,
                    x.name
                );
            }
        }
        Cmd::Image { source, case } => {
            let c = open_case(&case)?;
            let r = trace_jobs::acquire(&c, &source, p)?;
            p.done();
            println!(
                "Image: {}\n  {} bytes\n  SHA-256 {}\n  MD5     {}",
                r.path, r.bytes, r.sha256, r.md5
            );
            if r.bad_bytes > 0 {
                println!(
                    "  {} unreadable bytes in {} ranges were zero-filled",
                    r.bad_bytes,
                    r.bad_ranges.len()
                );
            }
            if r.cancelled {
                println!("  Stopped early: the image is incomplete.");
            }
        }
        Cmd::Recover {
            source,
            case,
            partition,
            include_overwritten,
            list_only,
        } => {
            let c = open_case(&case)?;
            let items = trace_jobs::recover_files(
                &c,
                &source,
                &trace_jobs::RecoverOptions {
                    partition,
                    extract: !list_only,
                    include_overwritten,
                },
                p,
            )?;
            p.done();
            for i in items.iter().filter(|i| i.kind == ItemKind::File).take(50) {
                println!(
                    "  {:<8} {:>10}  {}",
                    i.state.label(),
                    i.fields.get("size").cloned().unwrap_or_default(),
                    i.fields.get("path").cloned().unwrap_or_default()
                );
            }
            if items.len() > 50 {
                println!("  … and {} more", items.len() - 50);
            }
            report_items(&c, &items, "recover", p.cancelled());
        }
        Cmd::Carve {
            source,
            case,
            types,
            free_space,
            any_offset,
        } => {
            let c = open_case(&case)?;
            let items = trace_jobs::carve(
                &c,
                &source,
                &trace_jobs::CarveJob {
                    formats: types,
                    free_space_partition: free_space,
                    any_offset,
                },
                p,
            )?;
            p.done();
            report_items(&c, &items, "deep scan", p.cancelled());
        }
        Cmd::Android { cmd } => match cmd {
            AndroidCmd::Devices => {
                let d = trace_mobile::android::devices()?;
                if d.is_empty() {
                    println!("No Android phones found. Unlock the phone, turn on USB debugging and allow this computer.");
                }
                for x in d {
                    let hint = match x.state.as_str() {
                        "unauthorized" => "  (tap Allow on the phone)",
                        "offline" => "  (reconnect the cable)",
                        _ => "",
                    };
                    println!("{:<20} {:<12} {}{hint}", x.serial, x.state, x.model);
                }
            }
            AndroidCmd::Info { serial } => println!(
                "{}",
                serde_json::to_string_pretty(&trace_mobile::android::device_info(&serial)?)?
            ),
            AndroidCmd::Extract {
                serial,
                method: m,
                case,
            } => {
                let c = open_case(&case)?;
                let items = trace_jobs::android(&c, &serial, method(&m)?, p)?;
                p.done();
                report_items(&c, &items, "Android extraction", p.cancelled());
            }
        },
        Cmd::Ios { cmd } => match cmd {
            IosCmd::Devices => {
                let d = trace_mobile::ios::devices()?;
                if d.is_empty() {
                    println!("No iPhones found. Install Apple Devices (or iTunes), unlock the iPhone and connect it.");
                }
                for x in d {
                    println!(
                        "{}  {:<20} {} iOS {}{}{}",
                        x.udid,
                        x.name,
                        x.product_type,
                        x.ios_version,
                        if x.paired {
                            ""
                        } else {
                            "  (not trusted yet: run `trace ios pair`)"
                        },
                        if x.backup_encrypted {
                            "  backups encrypted"
                        } else {
                            ""
                        }
                    );
                }
            }
            IosCmd::Backups => {
                let b = trace_mobile::backup::list_backups(&[]);
                if b.is_empty() {
                    println!("No iPhone backups found in the usual places.");
                }
                for x in b {
                    println!(
                        "{}  {} ({} iOS {}){}  {}",
                        x.last_backup
                            .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
                            .unwrap_or_else(|| "?".into()),
                        x.device_name,
                        x.product_type,
                        x.ios_version,
                        if x.encrypted { " encrypted" } else { "" },
                        x.path
                    );
                }
            }
            IosCmd::Pair { udid } => {
                trace_mobile::ios::pair(&udid)?;
                println!("Paired.");
            }
            IosCmd::Backup {
                udid,
                case,
                password,
            } => {
                let c = open_case(&case)?;
                let items = trace_jobs::iphone(&c, &udid, password.as_deref(), p)?;
                p.done();
                report_items(&c, &items, "iPhone backup", p.cancelled());
            }
            IosCmd::Import {
                folder,
                case,
                password,
            } => {
                let c = open_case(&case)?;
                let items = trace_jobs::import_backup(&c, &folder, password.as_deref(), p)?;
                p.done();
                report_items(&c, &items, "iPhone backup import", p.cancelled());
            }
        },
        Cmd::Analyze { folder, case, name } => {
            let c = open_case(&case)?;
            let name = name.unwrap_or_else(|| {
                folder
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Folder".into())
            });
            let items = trace_jobs::analyze_tree(&c, &folder, &name, true, p)?;
            p.done();
            report_items(&c, &items, "analysis", p.cancelled());
        }
        Cmd::Sqlite {
            file,
            deleted,
            table,
            json,
        } => {
            let db = trace_sqlite::Database::open(&file)?;
            let print = |r: &trace_sqlite::Row| {
                let t = r.table.as_deref().and_then(|n| db.table(n));
                if json {
                    let mut o = serde_json::Map::new();
                    o.insert("_table".into(), serde_json::json!(r.table));
                    o.insert("_origin".into(), serde_json::json!(r.origin.label()));
                    o.insert("_page".into(), serde_json::json!(r.page));
                    o.insert("_offset".into(), serde_json::json!(r.offset));
                    o.insert("_confidence".into(), serde_json::json!(r.confidence));
                    if r.earlier_version {
                        o.insert("_earlier_version".into(), serde_json::json!(true));
                    }
                    for (i, v) in r.values.iter().enumerate() {
                        let k = t
                            .and_then(|t| t.columns.get(i).cloned())
                            .unwrap_or_else(|| format!("c{i}"));
                        o.insert(k, serde_json::to_value(v).unwrap_or_default());
                    }
                    println!("{}", serde_json::Value::Object(o));
                } else {
                    let vals: Vec<String> = r
                        .values
                        .iter()
                        .map(|v| v.text().chars().take(60).collect())
                        .collect();
                    println!(
                        "{:<14} {:<34} {}",
                        r.table.as_deref().unwrap_or("?"),
                        r.detail().split(" · ").next().unwrap_or(""),
                        vals.join(" | ")
                    );
                }
            };
            if let Some(t) = &table {
                for r in db.live_rows(t) {
                    print(&r);
                }
            } else if !deleted {
                for t in &db.tables {
                    println!(
                        "{:<30} {:>8} rows   {}",
                        t.name,
                        db.live_rows(&t.name).len(),
                        t.columns.join(", ")
                    );
                }
            }
            if deleted {
                let rows = db.recovered_rows();
                for r in &rows {
                    print(r);
                }
                if !json {
                    eprintln!("{} recovered rows", rows.len());
                }
            }
        }
        Cmd::Health => {
            let devs = trace_health::scan_devices()?;
            if devs.is_empty() {
                println!("No drives reported S.M.A.R.T. data (run as administrator).");
            }
            for d in devs {
                match trace_health::read_smart(&d) {
                    Ok(h) => {
                        let a = trace_health::assess(&h);
                        println!(
                            "{} {} ({}, {})",
                            d.name,
                            h.model,
                            h.protocol,
                            mb(h.capacity)
                        );
                        println!(
                            "  Health {}%: {} {}\n  Temperature {} · power-on {} h · power cycles {}",
                            a.health,
                            a.verdict,
                            a.reasons.join(" · "),
                            h.temperature.map(|t| format!("{t}°C")).unwrap_or_else(|| "–".into()),
                            h.power_on_hours.map(|v| v.to_string()).unwrap_or_else(|| "–".into()),
                            h.power_cycles.map(|v| v.to_string()).unwrap_or_else(|| "–".into())
                        );
                    }
                    Err(e) => println!("{}: {e}", d.name),
                }
            }
        }
        Cmd::Surface { source, quick } => {
            let src = trace_disk::open_source(&source)?;
            let opts = surface::SurfaceOptions {
                samples: quick,
                ..Default::default()
            };
            let s = surface::scan(&*src, &opts, p, &mut |_| {});
            p.done();
            println!(
                "{} blocks · {:.0} MB/s · fast {} · normal {} · slow {} · very slow {} · unreadable {}{}",
                s.blocks,
                s.mb_per_sec,
                s.fast,
                s.normal,
                s.slow,
                s.very_slow,
                s.unreadable,
                if s.cancelled { " (stopped early)" } else { "" }
            );
        }
        Cmd::Case { cmd } => match cmd {
            CaseCmd::New {
                dir,
                id,
                name,
                examiner,
            } => {
                let id = id.unwrap_or_else(|| {
                    dir.file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "CASE".into())
                });
                let c = Case::create(&dir, &id, name.as_deref().unwrap_or(&id), &examiner)?;
                println!("Created case {} in {}", c.info.id, c.dir.display());
            }
            CaseCmd::Verify { dir } => {
                let c = Case::open(&dir)?;
                let chain = c.verify_log()?;
                let mut bad = vec![];
                let items = c.items()?;
                let files: Vec<_> = items.iter().filter_map(|i| i.file.as_ref()).collect();
                p.set_total(files.len() as u64);
                p.message("Checking evidence file hashes");
                for (k, f) in files.iter().enumerate() {
                    match trace_jobs::trace_core::hash::hash_file(&c.path(&f.path)) {
                        Ok(d) if d.sha256 == f.digests.sha256 => {}
                        _ => bad.push(f.path.clone()),
                    }
                    p.set_position(k as u64 + 1);
                }
                p.done();
                let _ = c.log("case.verified", serde_json::json!({ "log_ok": chain.is_ok(), "files_checked": files.len(), "files_bad": bad.len() }));
                match chain {
                    Ok(n) => println!("Audit log intact ({n} entries)."),
                    Err(at) => println!("Audit log BROKEN at entry {at}: it has been edited."),
                }
                println!(
                    "{} evidence files checked, {} changed or missing.",
                    files.len(),
                    bad.len()
                );
                for b in bad.iter().take(20) {
                    println!("  {b}");
                }
                if chain.is_err() || !bad.is_empty() {
                    std::process::exit(2);
                }
            }
            CaseCmd::Show { dir } => {
                let c = Case::open(&dir)?;
                let items = c.items()?;
                println!(
                    "{} · {} · examiner {} · opened {}",
                    c.info.id,
                    c.info.name,
                    c.info.examiner,
                    c.info.created.format("%Y-%m-%d %H:%M UTC")
                );
                report_items(&c, &items, "contents", false);
            }
        },
        Cmd::Report {
            case,
            out,
            deleted_only,
        } => {
            let c = Case::open(&case)?;
            let html = trace_jobs::trace_core::report::render_html(
                &c,
                &trace_jobs::trace_core::report::ReportOptions {
                    include_live: !deleted_only,
                    include_audit_log: true,
                    only_ids: None,
                },
            )?;
            let out = out.unwrap_or_else(|| case.join(format!("report-{}.html", chrono_stamp())));
            std::fs::write(&out, html)?;
            c.log("report.html", serde_json::json!({ "file": out.display().to_string(), "deleted_only": deleted_only }))?;
            println!("Report written to {}", out.display());
        }
    }
    Ok(())
}

fn chrono_stamp() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{t}")
}
