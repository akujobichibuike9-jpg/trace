//! Trace desktop app: Tauri commands over the shared `trace-jobs` layer.
//!
//! Long-running work (imaging, recovery, carving, phone extraction, surface
//! scans) runs on background threads. Progress is pushed to the window as
//! events, and every job can be cancelled.

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};
use tauri::{AppHandle, Emitter, Manager, State};
use trace_jobs::trace_core::{Case, CancelToken, EvidenceItem, ItemKind, Progress};
use trace_jobs::trace_health::{self, surface};
use trace_jobs::trace_mobile::{self, android::Method};
use trace_jobs::{trace_disk, CarveJob, RecoverOptions};

type CmdResult<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    format!("{e:#}")
}

struct AppState {
    cases_root: PathBuf,
    temp_log: PathBuf,
    jobs: Mutex<HashMap<String, CancelToken>>,
    items: Mutex<HashMap<PathBuf, (SystemTime, Arc<Vec<EvidenceItem>>)>>,
    next_job: AtomicU64,
}

impl AppState {
    /// Items of a case, cached until `items.jsonl` changes.
    fn items(&self, case: &Path) -> anyhow::Result<Arc<Vec<EvidenceItem>>> {
        let file = case.join("items.jsonl");
        let mtime = std::fs::metadata(&file).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        let mut cache = self.items.lock().unwrap();
        if let Some((t, v)) = cache.get(case) {
            if *t == mtime {
                return Ok(v.clone());
            }
        }
        let v = Arc::new(Case::open(case)?.items()?);
        cache.insert(case.to_path_buf(), (mtime, v.clone()));
        Ok(v)
    }
}

// ------------------------------------------------------------------ progress

#[derive(Clone, Serialize)]
struct ProgressEvent {
    id: String,
    total: u64,
    position: u64,
    message: String,
}

struct JobProgress {
    app: AppHandle,
    id: String,
    total: AtomicU64,
    pos: AtomicU64,
    msg: Mutex<String>,
    last: Mutex<Instant>,
    cancel: CancelToken,
}

impl JobProgress {
    fn emit(&self, force: bool) {
        let mut last = self.last.lock().unwrap();
        if !force && last.elapsed().as_millis() < 150 {
            return;
        }
        *last = Instant::now();
        let _ = self.app.emit(
            "job-progress",
            ProgressEvent {
                id: self.id.clone(),
                total: self.total.load(Ordering::Relaxed),
                position: self.pos.load(Ordering::Relaxed),
                message: self.msg.lock().unwrap().clone(),
            },
        );
    }
}

impl Progress for JobProgress {
    fn set_total(&self, t: u64) {
        self.total.store(t, Ordering::Relaxed);
        self.pos.store(0, Ordering::Relaxed);
        self.emit(true);
    }
    fn set_position(&self, p: u64) {
        self.pos.store(p, Ordering::Relaxed);
        self.emit(false);
    }
    fn message(&self, m: &str) {
        *self.msg.lock().unwrap() = m.to_string();
        let _ = self.app.emit("job-log", json!({ "id": self.id, "level": "info", "text": m }));
        self.emit(true);
    }
    fn warn(&self, m: &str) {
        let _ = self.app.emit("job-log", json!({ "id": self.id, "level": "warn", "text": m }));
    }
    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

// ------------------------------------------------------------------ app info

#[derive(Serialize)]
struct AppInfo {
    version: String,
    cases_root: String,
    admin: bool,
    tools: HashMap<String, bool>,
}

#[tauri::command]
fn app_info(state: State<AppState>) -> AppInfo {
    let mut tools = HashMap::new();
    for t in ["adb", "idevice_id", "idevicebackup2", "ideviceinfo", "idevicepair"] {
        tools.insert(t.to_string(), trace_mobile::tools::find(t).is_some());
    }
    tools.insert("smartctl".into(), trace_health::scan_devices().is_ok());
    AppInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        cases_root: state.cases_root.display().to_string(),
        admin: is_admin(),
        tools,
    }
}

#[cfg(windows)]
fn is_admin() -> bool {
    // Opening a physical drive for reading only works with admin rights.
    std::fs::File::open(r"\\.\PhysicalDrive0").is_ok()
}
#[cfg(not(windows))]
fn is_admin() -> bool {
    std::fs::File::open("/dev/sda").is_ok() || std::fs::File::open("/dev/nvme0n1").is_ok()
}

// ------------------------------------------------------------------ cases

#[derive(Serialize)]
struct CaseSummary {
    path: String,
    id: String,
    name: String,
    examiner: String,
    created: String,
    items: usize,
    deleted: usize,
    sources: Vec<String>,
    status: String,
    log_ok: bool,
}

fn summarize(state: &AppState, dir: &Path) -> anyhow::Result<CaseSummary> {
    let case = Case::open(dir)?;
    let items = state.items(dir)?;
    let audit = case.audit_entries()?;
    let mut sources: Vec<String> = vec![];
    let mut running = false;
    for e in &audit {
        let src = e.detail.get("source").and_then(|v| v.as_str()).map(str::to_string).or_else(|| {
            e.detail.get("device").and_then(|d| d.get("model").or(d.get("device_name"))).and_then(|v| v.as_str()).map(str::to_string)
        });
        if let Some(s) = src {
            let s = Path::new(&s).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or(s);
            if !sources.contains(&s) {
                sources.push(s);
            }
        }
        running = e.action.ends_with(".start");
    }
    Ok(CaseSummary {
        path: dir.display().to_string(),
        id: case.info.id.clone(),
        name: case.info.name.clone(),
        examiner: case.info.examiner.clone(),
        created: case.info.created.to_rfc3339(),
        items: items.len(),
        deleted: items.iter().filter(|i| i.is_deleted()).count(),
        sources,
        status: if running { "In progress".into() } else if items.is_empty() { "Empty".into() } else { "Complete".into() },
        log_ok: matches!(case.verify_log(), Ok(Ok(_))),
    })
}

#[tauri::command]
async fn list_cases(state: State<'_, AppState>) -> CmdResult<Vec<CaseSummary>> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(&state.cases_root) {
        for e in rd.flatten() {
            if e.path().join("case.json").exists() {
                if let Ok(s) = summarize(&state, &e.path()) {
                    out.push(s);
                }
            }
        }
    }
    out.sort_by(|a, b| b.created.cmp(&a.created));
    Ok(out)
}

#[tauri::command]
fn next_case_id(state: State<AppState>) -> String {
    let mut max = 0u32;
    if let Ok(rd) = std::fs::read_dir(&state.cases_root) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().trim_start_matches("C-").parse::<u32>().unwrap_or(0);
            max = max.max(n);
        }
    }
    format!("C-{:04}", max + 1)
}

#[tauri::command]
async fn create_case(state: State<'_, AppState>, id: String, name: String, examiner: String, folder: Option<String>) -> CmdResult<CaseSummary> {
    let dir = folder.map(PathBuf::from).unwrap_or_else(|| state.cases_root.join(trace_jobs::trace_core::case::sanitize_name(&id)));
    Case::create(&dir, &id, &name, &examiner).map_err(err)?;
    summarize(&state, &dir).map_err(err)
}

#[tauri::command]
async fn case_summary(state: State<'_, AppState>, path: String) -> CmdResult<CaseSummary> {
    summarize(&state, Path::new(&path)).map_err(err)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ItemQuery {
    apps: Vec<String>,
    kinds: Vec<ItemKind>,
    deleted_only: bool,
    text: String,
    offset: usize,
    limit: usize,
    sort_desc: bool,
}

#[derive(Serialize)]
struct ItemPage {
    total: usize,
    items: Vec<EvidenceItem>,
    /// (app, items, deleted) across the whole case, for filter chips.
    apps: Vec<(String, usize, usize)>,
}

#[tauri::command]
async fn query_items(state: State<'_, AppState>, path: String, query: ItemQuery) -> CmdResult<ItemPage> {
    let all = state.items(Path::new(&path)).map_err(err)?;
    let mut apps: HashMap<String, (usize, usize)> = HashMap::new();
    for i in all.iter() {
        let e = apps.entry(i.app.clone()).or_default();
        e.0 += 1;
        e.1 += i.is_deleted() as usize;
    }
    let needle = query.text.to_lowercase();
    let mut hits: Vec<&EvidenceItem> = all
        .iter()
        .filter(|i| query.apps.is_empty() || query.apps.contains(&i.app))
        .filter(|i| query.kinds.is_empty() || query.kinds.contains(&i.kind))
        .filter(|i| !query.deleted_only || i.is_deleted())
        .filter(|i| {
            needle.is_empty()
                || i.title.to_lowercase().contains(&needle)
                || i.body.to_lowercase().contains(&needle)
                || i.fields.values().any(|v| v.to_lowercase().contains(&needle))
        })
        .collect();
    hits.sort_by(|a, b| if query.sort_desc { b.timestamp.cmp(&a.timestamp) } else { a.timestamp.cmp(&b.timestamp) });
    let total = hits.len();
    let limit = if query.limit == 0 { 200 } else { query.limit.min(5000) };
    let items = hits.into_iter().skip(query.offset).take(limit).cloned().collect();
    let mut apps: Vec<(String, usize, usize)> = apps.into_iter().map(|(k, (a, b))| (k, a, b)).collect();
    apps.sort_by(|a, b| b.1.cmp(&a.1));
    Ok(ItemPage { total, items, apps })
}

#[tauri::command]
async fn case_locations(state: State<'_, AppState>, path: String) -> CmdResult<Vec<EvidenceItem>> {
    let all = state.items(Path::new(&path)).map_err(err)?;
    let mut v: Vec<EvidenceItem> = all.iter().filter(|i| i.coordinates().is_some()).cloned().collect();
    v.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
    v.dedup_by(|a, b| a.coordinates() == b.coordinates() && a.timestamp == b.timestamp);
    Ok(v)
}

#[derive(Serialize)]
struct Verify {
    ok: bool,
    entries: u64,
    broken_at: Option<u64>,
    files_checked: u64,
    files_bad: Vec<String>,
}

#[tauri::command]
async fn verify_case(state: State<'_, AppState>, path: String) -> CmdResult<Verify> {
    let dir = PathBuf::from(&path);
    let case = Case::open(&dir).map_err(err)?;
    let chain = case.verify_log().map_err(err)?;
    let items = state.items(&dir).map_err(err)?;
    let mut checked = 0;
    let mut bad = vec![];
    for i in items.iter() {
        if let Some(f) = &i.file {
            checked += 1;
            match trace_jobs::trace_core::hash::hash_file(&dir.join(&f.path)) {
                Ok(d) if d.sha256 == f.digests.sha256 => {}
                _ => bad.push(f.path.clone()),
            }
        }
    }
    let (ok, entries, broken_at) = match chain {
        Ok(n) => (bad.is_empty(), n, None),
        Err(s) => (false, 0, Some(s)),
    };
    let _ = case.log("case.verified", json!({ "log_ok": broken_at.is_none(), "files_checked": checked, "files_bad": bad.len() }));
    Ok(Verify { ok, entries, broken_at, files_checked: checked, files_bad: bad })
}

#[tauri::command]
async fn export_report(path: String, deleted_only: bool, only_ids: Option<Vec<String>>) -> CmdResult<String> {
    let dir = PathBuf::from(&path);
    let case = Case::open(&dir).map_err(err)?;
    let html = trace_jobs::trace_core::report::render_html(
        &case,
        &trace_jobs::trace_core::report::ReportOptions { include_live: !deleted_only, include_audit_log: true, only_ids },
    )
    .map_err(err)?;
    let out = dir.join(format!("report-{}.html", chrono::Utc::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&out, html).map_err(err)?;
    case.log("report.html", json!({ "file": out.display().to_string(), "deleted_only": deleted_only })).map_err(err)?;
    Ok(out.display().to_string())
}

#[tauri::command]
fn evidence_file_path(path: String, rel: String) -> String {
    Path::new(&path).join(rel).display().to_string()
}

// ------------------------------------------------------------------ sources

#[derive(Serialize)]
struct Sources {
    drives: Vec<trace_disk::DriveInfo>,
    android: Vec<trace_mobile::android::AndroidDevice>,
    ios: Vec<trace_mobile::ios::IosDevice>,
    backups: Vec<trace_mobile::backup::BackupInfo>,
    errors: Vec<String>,
}

#[tauri::command]
async fn list_sources() -> CmdResult<Sources> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut errors = vec![];
        let drives = trace_disk::list_drives().unwrap_or_else(|e| {
            errors.push(format!("drives: {e}"));
            vec![]
        });
        let android = trace_mobile::android::devices().unwrap_or_else(|e| {
            errors.push(format!("Android: {e}"));
            vec![]
        });
        let ios = trace_mobile::ios::devices().unwrap_or_else(|e| {
            errors.push(format!("iPhone: {e}"));
            vec![]
        });
        let backups = trace_mobile::backup::list_backups(&[]);
        Sources { drives, android, ios, backups, errors }
    })
    .await
    .map_err(err)
}

#[tauri::command]
async fn android_info(serial: String) -> CmdResult<trace_mobile::android::DeviceInfo> {
    tauri::async_runtime::spawn_blocking(move || trace_mobile::android::device_info(&serial)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
async fn describe_source(source: String) -> CmdResult<Vec<trace_disk::Partition>> {
    tauri::async_runtime::spawn_blocking(move || trace_jobs::describe_source(Path::new(&source)).map(|v| v.into_iter().map(|p| p.0).collect::<Vec<_>>()))
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
async fn ios_pair(udid: String) -> CmdResult<()> {
    tauri::async_runtime::spawn_blocking(move || trace_mobile::ios::pair(&udid)).await.map_err(err)?.map_err(err)
}

// ------------------------------------------------------------------ jobs

#[derive(Deserialize, Serialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JobSpec {
    Image { source: String },
    Recover { source: String, partition: Option<u32>, include_overwritten: bool },
    Carve { source: String, formats: Vec<String>, free_space_partition: Option<u32> },
    Android { serial: String, method: Method },
    Iphone { udid: String, password: Option<String> },
    ImportBackup { folder: String, password: Option<String> },
    AnalyzeFolder { folder: String, name: String },
}

#[tauri::command]
fn start_job(app: AppHandle, state: State<AppState>, case_path: String, spec: JobSpec) -> CmdResult<String> {
    let id = format!("job-{}", state.next_job.fetch_add(1, Ordering::Relaxed) + 1);
    let cancel = CancelToken::new();
    state.jobs.lock().unwrap().insert(id.clone(), cancel.clone());
    let (app2, id2) = (app.clone(), id.clone());
    std::thread::spawn(move || {
        let progress = JobProgress {
            app: app2.clone(),
            id: id2.clone(),
            total: 0.into(),
            pos: 0.into(),
            msg: Mutex::new(String::new()),
            last: Mutex::new(Instant::now()),
            cancel,
        };
        let result = (|| -> anyhow::Result<serde_json::Value> {
            let case = Case::open(Path::new(&case_path))?;
            let items = match &spec {
                JobSpec::Image { source } => {
                    let r = trace_jobs::acquire(&case, Path::new(source), &progress)?;
                    return Ok(serde_json::to_value(r)?);
                }
                JobSpec::Recover { source, partition, include_overwritten } => trace_jobs::recover_files(
                    &case,
                    Path::new(source),
                    &RecoverOptions { partition: *partition, extract: true, include_overwritten: *include_overwritten },
                    &progress,
                )?,
                JobSpec::Carve { source, formats, free_space_partition } => trace_jobs::carve(
                    &case,
                    Path::new(source),
                    &CarveJob { formats: formats.clone(), free_space_partition: *free_space_partition, any_offset: false },
                    &progress,
                )?,
                JobSpec::Android { serial, method } => trace_jobs::android(&case, serial, *method, &progress)?,
                JobSpec::Iphone { udid, password } => trace_jobs::iphone(&case, udid, password.as_deref(), &progress)?,
                JobSpec::ImportBackup { folder, password } => trace_jobs::import_backup(&case, Path::new(folder), password.as_deref(), &progress)?,
                JobSpec::AnalyzeFolder { folder, name } => trace_jobs::analyze_tree(&case, Path::new(folder), name, true, &progress)?,
            };
            Ok(json!({ "items": items.len(), "deleted": items.iter().filter(|i| i.is_deleted()).count() }))
        })();
        let payload = match result {
            Ok(summary) => json!({ "id": id2, "ok": true, "summary": summary, "cancelled": progress.cancelled() }),
            Err(e) => json!({ "id": id2, "ok": false, "error": format!("{e:#}"), "cancelled": progress.cancelled() }),
        };
        let _ = app2.emit("job-done", payload);
        if let Some(st) = app2.try_state::<AppState>() {
            st.jobs.lock().unwrap().remove(&id2);
        }
    });
    Ok(id)
}

#[tauri::command]
fn cancel_job(state: State<AppState>, id: String) -> bool {
    match state.jobs.lock().unwrap().get(&id) {
        Some(c) => {
            c.cancel();
            true
        }
        None => false,
    }
}

// ------------------------------------------------------------------ health

#[derive(Serialize)]
struct DriveReport {
    device: trace_health::SmartDevice,
    smart: Option<trace_health::DriveHealth>,
    assessment: Option<trace_health::Assessment>,
    temperatures: Vec<trace_health::templog::Reading>,
    error: Option<String>,
}

#[tauri::command]
async fn health_report(state: State<'_, AppState>) -> CmdResult<Vec<DriveReport>> {
    let log = state.temp_log.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let devs = trace_health::scan_devices().map_err(err)?;
        let mut out = vec![];
        for d in devs {
            match trace_health::read_smart(&d) {
                Ok(h) => {
                    if let Some(t) = h.temperature {
                        let _ = trace_health::templog::append(&log, &h.serial, t);
                    }
                    let temps = trace_health::templog::series(&log, &h.serial, 24);
                    let a = trace_health::assess(&h);
                    out.push(DriveReport { device: d, assessment: Some(a), smart: Some(h), temperatures: temps, error: None });
                }
                Err(e) => out.push(DriveReport { device: d, smart: None, assessment: None, temperatures: vec![], error: Some(err(e)) }),
            }
        }
        Ok(out)
    })
    .await
    .map_err(err)?
}

/// Surface scan; blocks are sent in batches as `surface-blocks` events.
#[tauri::command]
fn start_surface(app: AppHandle, state: State<AppState>, source: String, samples: Option<u64>) -> CmdResult<String> {
    let id = format!("job-{}", state.next_job.fetch_add(1, Ordering::Relaxed) + 1);
    let cancel = CancelToken::new();
    state.jobs.lock().unwrap().insert(id.clone(), cancel.clone());
    let (app2, id2) = (app.clone(), id.clone());
    std::thread::spawn(move || {
        let progress = JobProgress {
            app: app2.clone(),
            id: id2.clone(),
            total: 0.into(),
            pos: 0.into(),
            msg: Mutex::new(String::new()),
            last: Mutex::new(Instant::now()),
            cancel,
        };
        let res = trace_disk::open_source(Path::new(&source)).map(|src| {
            let size = src.size();
            let mut batch: Vec<surface::Block> = vec![];
            let mut last = Instant::now();
            let s = surface::scan(&*src, &surface::SurfaceOptions { samples, ..Default::default() }, &progress, &mut |b| {
                batch.push(b.clone());
                if last.elapsed().as_millis() > 250 {
                    let _ = app2.emit("surface-blocks", json!({ "id": id2, "size": size, "blocks": std::mem::take(&mut batch) }));
                    last = Instant::now();
                }
            });
            let _ = app2.emit("surface-blocks", json!({ "id": id2, "size": size, "blocks": batch }));
            s
        });
        let payload = match res {
            Ok(s) => json!({ "id": id2, "ok": true, "summary": s, "cancelled": s.cancelled }),
            Err(e) => json!({ "id": id2, "ok": false, "error": format!("{e} (run Trace as administrator to read drives)") }),
        };
        let _ = app2.emit("job-done", payload);
        if let Some(st) = app2.try_state::<AppState>() {
            st.jobs.lock().unwrap().remove(&id2);
        }
    });
    Ok(id)
}

// ------------------------------------------------------------------ entry

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // Make the bundled tools folder visible to the engines.
            if let Ok(res) = app.path().resource_dir() {
                let tools = res.join("tools");
                if tools.is_dir() {
                    std::env::set_var("TRACE_TOOLS", &tools);
                }
            }
            let cases_root = trace_jobs::default_case_dir("x").parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("Trace"));
            let _ = std::fs::create_dir_all(&cases_root);
            let temp_log = app.path().app_data_dir().map(|d| d.join("temperatures.jsonl")).unwrap_or_else(|_| cases_root.join("temperatures.jsonl"));
            app.manage(AppState { cases_root, temp_log, jobs: Default::default(), items: Default::default(), next_job: AtomicU64::new(0) });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            list_cases,
            next_case_id,
            create_case,
            case_summary,
            query_items,
            case_locations,
            verify_case,
            export_report,
            evidence_file_path,
            list_sources,
            android_info,
            describe_source,
            ios_pair,
            start_job,
            cancel_job,
            health_report,
            start_surface,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Trace");
}
