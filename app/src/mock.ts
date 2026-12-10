// Demo data for running the UI in a plain browser (no Tauri backend).
// Every name, number and message here is made up.

import type { Block, CaseSummary, DriveReport, EvidenceItem, ItemPage, Sources } from "./types";

export const DEMO_FOLDER = "C:\\Users\\demo\\Apple\\MobileSync\\Backup\\00008110";
export const DEMO_IMAGE = "D:\\images\\sdcard.img";

const listeners: Record<string, ((p: unknown) => void)[]> = {};
export async function listen(event: string, cb: (p: unknown) => void) {
  (listeners[event] ||= []).push(cb);
  return () => {
    listeners[event] = listeners[event].filter((x) => x !== cb);
  };
}
function emit(event: string, payload: unknown) {
  (listeners[event] || []).forEach((cb) => cb(payload));
}

const now = Date.now();
const iso = (minsAgo: number) => new Date(now - minsAgo * 60000).toISOString();

const cases: CaseSummary[] = [
  { path: "C:\\Users\\demo\\Documents\\Trace\\C-0007", id: "C-0007", name: "Personal phone — lost chats", examiner: "Demo", created: iso(40), items: 15188, deleted: 517, sources: ["Pixel 7"], status: "Complete", log_ok: true },
  { path: "C:\\Users\\demo\\Documents\\Trace\\C-0006", id: "C-0006", name: "Camera card — wedding photos", examiner: "Demo", created: iso(60 * 24 * 2), items: 1384, deleted: 1384, sources: ["SD card 64 GB"], status: "Complete", log_ok: true },
  { path: "C:\\Users\\demo\\Documents\\Trace\\C-0005", id: "C-0005", name: "Old laptop drive", examiner: "Demo", created: iso(60 * 24 * 8), items: 9021, deleted: 9021, sources: ["HDD 500 GB (image)"], status: "Complete", log_ok: true },
];

function items(): EvidenceItem[] {
  const out: EvidenceItem[] = [];
  const add = (it: Partial<EvidenceItem> & Pick<EvidenceItem, "kind" | "state" | "app" | "title">) =>
    out.push({ id: `C-0007-${String(out.length + 1).padStart(6, "0")}`, confidence: 95, provenance: { source: "Pixel 7", detail: "" }, fields: {}, body: "", ...it });
  const chats = ["Sam K.", "Alex", "Mum", "Work group"];
  const texts = ["Running 10 min late, sorry", "Can you send me the address again?", "See you Saturday then", "Call me when you're free", "The meeting moved to 3pm", "lol", "Where are you?", "Photo from last night"];
  for (let i = 0; i < 60; i++) {
    const del = i % 5 === 1;
    add({
      kind: "message", state: del ? "deleted" : "live", app: i % 3 === 0 ? "SMS" : "WhatsApp",
      title: `${i % 2 ? "WhatsApp from" : "WhatsApp to"} ${chats[i % 4]}`, body: texts[i % 8], timestamp: iso(i * 37),
      fields: { chat: chats[i % 4], direction: i % 2 ? "incoming" : "outgoing" },
      provenance: { source: "Pixel 7", path: "data/data/com.whatsapp/databases/msgstore.db", detail: del ? `freeblock, page ${400 + i} offset ${1200 + i * 3} · message` : `page ${300 + i} · message rowid ${9000 + i}` },
      confidence: del ? 78 : 100,
    });
  }
  for (let i = 0; i < 18; i++)
    add({ kind: "call", state: i % 4 === 0 ? "deleted" : "live", app: "Calls", title: `${i % 2 ? "Incoming" : "Outgoing"} call · +44 7700 9009${String(i).padStart(2, "0")}`, timestamp: iso(i * 95 + 20), fields: { duration: `${i % 7} min ${i * 7 % 60} s`, number: `+44 7700 9009${String(i).padStart(2, "0")}` }, provenance: { source: "Pixel 7", path: "calllog.db", detail: i % 4 === 0 ? "unallocated space, page 12 offset 3216 · calls" : "page 4 · calls" } });
  const pts: [number, number, string][] = [[51.5072, -0.1276, "Trafalgar Square"], [51.5155, -0.0922, "Bank"], [51.5033, -0.1196, "London Eye"], [51.5308, -0.1238, "King's Cross"], [51.4995, -0.1248, "Westminster"]];
  pts.forEach(([lat, lon, place], i) =>
    add({ kind: "location", state: i % 2 ? "deleted" : "live", app: i === 2 ? "Photo GPS" : "WhatsApp", title: i === 2 ? "Photo taken · IMG_20261210_093102.jpg" : `Shared location · ${place}`, timestamp: iso(i * 50 + 10), fields: { latitude: String(lat), longitude: String(lon), place }, provenance: { source: "Pixel 7", path: i === 2 ? "sdcard/DCIM/Camera/IMG_20261210_093102.jpg" : "msgstore.db", detail: i === 2 ? "EXIF GPS" : "message_location" } }),
  );
  for (let i = 0; i < 12; i++)
    add({ kind: "file", state: i % 3 ? "carved" : "deleted", app: i % 3 ? "Deep scan" : "Trash", title: i % 3 ? `${(0x3a10 + i * 4096).toString(16).padStart(12, "0")}.jpg` : `IMG_202612${10 - i}_0931.jpg`, body: "Photos", timestamp: iso(i * 300), fields: { size: String(1_200_000 + i * 31_000), details: "4032×3024" }, file: { path: `evidence/carved/Photos/${i}.jpg`, digests: { sha256: "9e1c4fb25da07f" + "0".repeat(50), md5: "", bytes: 1200000 } } });
  for (let i = 0; i < 10; i++)
    add({ kind: "web_visit", state: i % 4 === 0 ? "deleted" : "live", app: "Chrome", title: ["Train times London to Leeds", "Weather", "Maps", "News"][i % 4], body: `https://example.com/page/${i}`, timestamp: iso(i * 140 + 5), fields: { url: `https://example.com/page/${i}` } });
  return out;
}
const ITEMS = items();

const sources: Sources = {
  drives: [
    { path: "\\\\.\\PhysicalDrive0", index: 0, model: "Samsung SSD 980 1TB", serial: "S64DNX0R", bus: "NVMe", removable: false, rotational: false, size: 1_000_204_886_016, sector_size: 512, volumes: ["C:"] },
    { path: "\\\\.\\PhysicalDrive1", index: 1, model: "WDC WD20EZAZ", serial: "WD-WX12", bus: "SATA", removable: false, rotational: true, size: 2_000_398_934_016, sector_size: 512, volumes: ["D:"] },
    { path: "\\\\.\\PhysicalDrive2", index: 2, model: "SanDisk Extreme", serial: "", bus: "SD", removable: true, rotational: false, size: 128_043_712_512, sector_size: 512, volumes: ["E:"] },
  ],
  android: [{ serial: "1A2B3C4D", state: "device", model: "Pixel 7", transport: "3" }],
  ios: [{ udid: "00008110-000A1B2C3D4E5F60", name: "Sam's iPhone", product_type: "iPhone15,2", ios_version: "18.2", serial: "F2LX", paired: true, backup_encrypted: true }],
  backups: [{ path: DEMO_FOLDER, device_name: "Sam's iPhone", product_type: "iPhone15,2", ios_version: "18.1", last_backup: iso(60 * 24 * 12), encrypted: true }],
  errors: [],
};

function health(): DriveReport[] {
  const temps = (base: number) => Array.from({ length: 25 }, (_, i) => ({ time: new Date(now - (24 - i) * 3600e3).toISOString(), serial: "x", celsius: Math.round(base + 5 * Math.sin(i / 3.2) + (i > 14 && i < 19 ? 6 : 0)) }));
  const attr = (id: number, name: string, value: number, worst: number, threshold: number, raw: number) => ({ id, name, value, worst, threshold, raw, raw_string: String(raw), failing_now: false });
  return [
    {
      device: { name: "/dev/sda", dev_type: "ata", info: "" },
      smart: { device: "/dev/sda", model: "WDC WD20EZAZ", serial: "WD-WX12", firmware: "80.00A80", protocol: "ATA", capacity: 2_000_398_934_016, rotation_rate: 5400, smart_passed: true, temperature: 38, power_on_hours: 18402, power_cycles: 1903, nvme: null, bytes_written: null,
        attributes: [attr(1, "Raw Read Error Rate", 200, 200, 51, 0), attr(3, "Spin Up Time", 172, 168, 21, 4375), attr(4, "Start Stop Count", 96, 96, 0, 4211), attr(5, "Reallocated Sector Ct", 199, 199, 140, 8), attr(9, "Power On Hours", 75, 75, 0, 18402), attr(194, "Temperature Celsius", 112, 99, 0, 38), attr(197, "Current Pending Sector", 200, 200, 0, 2), attr(199, "UDMA CRC Error Count", 200, 200, 0, 0)] },
      assessment: { health: 80, level: "watch", verdict: "Watch this drive.", reasons: ["8 reallocated sectors", "2 sectors pending reallocation"], temperature_warning: false },
      temperatures: temps(33), error: null,
    },
    {
      device: { name: "/dev/nvme0", dev_type: "nvme", info: "" },
      smart: { device: "/dev/nvme0", model: "Samsung SSD 980 1TB", serial: "S64DNX0R", firmware: "3B4QFXO7", protocol: "NVMe", capacity: 1_000_204_886_016, rotation_rate: 0, smart_passed: true, temperature: 44, power_on_hours: 6120, power_cycles: 612, attributes: [], bytes_written: 24.9e12,
        nvme: { percentage_used: 3, available_spare: 100, media_errors: 0, unsafe_shutdowns: 27, data_units_written: 48_632_812 } },
      assessment: { health: 97, level: "good", verdict: "Healthy.", reasons: [], temperature_warning: false },
      temperatures: temps(41), error: null,
    },
  ];
}

let jobN = 0;
function fakeJob(kind: string) {
  const id = `job-${++jobN}`;
  let pos = 0;
  const steps = ["Connected", "Copying data", "Recovering deleted records", "Hashing evidence"];
  const t = setInterval(() => {
    pos += 4;
    emit("job-progress", { id, total: 100, position: Math.min(pos, 100), message: steps[Math.min(3, Math.floor(pos / 26))] });
    if (pos % 24 === 0) emit("job-log", { id, level: "info", text: `${steps[Math.min(3, Math.floor(pos / 26))]} (${kind})` });
    if (kind === "surface") {
      const blocks: Block[] = Array.from({ length: 20 }, (_, i) => {
        const r = Math.abs(Math.sin((pos * 20 + i) * 12.9898) * 43758.5453) % 1;
        return { offset: (pos * 20 + i) * 1e9 / 100 / 20 * 100, length: 1 << 20, ms: r * 30, speed: r > 0.97 ? "slow" : r > 0.8 ? "normal" : "fast" };
      });
      emit("surface-blocks", { id, size: 1e9 * 100, blocks });
    }
    if (pos >= 100) {
      clearInterval(t);
      emit("job-done", { id, ok: true, summary: { items: 1204, deleted: 87 } });
    }
  }, 120);
  return id;
}

export async function call(cmd: string, args?: Record<string, unknown>): Promise<unknown> {
  await new Promise((r) => setTimeout(r, 60));
  const a = (args || {}) as Record<string, any>;
  switch (cmd) {
    case "app_info":
      return { version: "0.1.0 (browser preview)", cases_root: "C:\\Users\\demo\\Documents\\Trace", admin: true, tools: { adb: true, idevice_id: true, idevicebackup2: true, ideviceinfo: true, idevicepair: true, smartctl: true } };
    case "list_cases":
      return cases;
    case "next_case_id":
      return `C-${String(cases.length + 5).padStart(4, "0")}`;
    case "create_case": {
      const c: CaseSummary = { path: `C:\\Users\\demo\\Documents\\Trace\\${a.id}`, id: a.id, name: a.name, examiner: a.examiner, created: new Date().toISOString(), items: 0, deleted: 0, sources: [], status: "Empty", log_ok: true };
      cases.unshift(c);
      return c;
    }
    case "case_summary":
      return cases.find((c) => c.path === a.path) ?? cases[0];
    case "query_items": {
      const q = a.query || {};
      let list = ITEMS.filter((i) => (!q.apps?.length || q.apps.includes(i.app)) && (!q.deleted_only || i.state !== "live"))
        .filter((i) => !q.kinds?.length || q.kinds.includes(i.kind))
        .filter((i) => !q.text || `${i.title} ${i.body}`.toLowerCase().includes(String(q.text).toLowerCase()));
      list = list.sort((x, y) => (q.sort_desc ? -1 : 1) * String(x.timestamp).localeCompare(String(y.timestamp)));
      const apps: Record<string, [number, number]> = {};
      ITEMS.forEach((i) => {
        apps[i.app] ||= [0, 0];
        apps[i.app][0]++;
        if (i.state !== "live") apps[i.app][1]++;
      });
      const page: ItemPage = { total: list.length, items: list.slice(q.offset || 0, (q.offset || 0) + (q.limit || 200)), apps: Object.entries(apps).map(([k, [n, d]]) => [k, n, d] as [string, number, number]).sort((x, y) => y[1] - x[1]) };
      return page;
    }
    case "case_locations":
      return ITEMS.filter((i) => i.kind === "location");
    case "verify_case":
      return { ok: true, entries: 14, broken_at: null, files_checked: 12, files_bad: [] };
    case "export_report":
      return `${a.path}\\report.html`;
    case "evidence_file_path":
      return `${a.path}\\${a.rel}`;
    case "list_sources":
      return sources;
    case "android_info":
      return { serial: a.serial, manufacturer: "Google", model: "Pixel 7", android_version: "15", sdk: 35, security_patch: "2026-11-05", encryption: "file", rooted: true, root_method: "su -c", storage_total: 128e9, storage_used: 61e9 };
    case "describe_source":
      return [{ index: 1, scheme: "Mbr", offset: 1048576, length: 128e9, type_name: "exFAT", name: "", fs: "ExFat" }];
    case "ios_pair":
      return null;
    case "start_job":
      return fakeJob(a.spec?.kind ?? "job");
    case "start_surface":
      return fakeJob("surface");
    case "cancel_job":
      return true;
    case "health_report":
      return health();
  }
  throw new Error(`no mock for ${cmd}`);
}
