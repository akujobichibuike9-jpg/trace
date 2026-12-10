// Mirrors the Rust types returned by the Tauri commands.

export type ItemKind = "file" | "message" | "call" | "contact" | "location" | "web_visit" | "note" | "record";
export type ItemState = "live" | "deleted" | "carved" | "partial";

export interface Digests { sha256: string; md5: string; bytes: number }
export interface EvidenceItem {
  id: string;
  kind: ItemKind;
  state: ItemState;
  app: string;
  timestamp?: string;
  title: string;
  body?: string;
  fields?: Record<string, string>;
  provenance: { source: string; path?: string; offset?: number; detail: string };
  file?: { path: string; digests: Digests };
  confidence: number;
}

export interface CaseSummary {
  path: string; id: string; name: string; examiner: string; created: string;
  items: number; deleted: number; sources: string[]; status: string; log_ok: boolean;
}

export interface ItemPage { total: number; items: EvidenceItem[]; apps: [string, number, number][] }

export interface DriveInfo {
  path: string; index: number; model: string; serial: string; bus: string; removable: boolean;
  rotational: boolean | null; size: number; sector_size: number; volumes: string[];
}
export interface AndroidDevice { serial: string; state: string; model: string; transport: string }
export interface AndroidInfo {
  serial: string; manufacturer: string; model: string; android_version: string; sdk: number;
  security_patch: string; encryption: string; rooted: boolean; root_method: string | null;
  storage_total: number; storage_used: number;
}
export interface IosDevice { udid: string; name: string; product_type: string; ios_version: string; serial: string; paired: boolean; backup_encrypted: boolean }
export interface BackupInfo { path: string; device_name: string; product_type: string; ios_version: string; last_backup: string | null; encrypted: boolean }
export interface Sources { drives: DriveInfo[]; android: AndroidDevice[]; ios: IosDevice[]; backups: BackupInfo[]; errors: string[] }
export interface Partition { index: number; scheme: string; offset: number; length: number; type_name: string; name: string; fs: string }

export type JobSpec =
  | { kind: "image"; source: string }
  | { kind: "recover"; source: string; partition: number | null; include_overwritten: boolean }
  | { kind: "carve"; source: string; formats: string[]; free_space_partition: number | null }
  | { kind: "android"; serial: string; method: "logical" | "full_file_system" | "partition" }
  | { kind: "iphone"; udid: string; password: string | null }
  | { kind: "import_backup"; folder: string; password: string | null }
  | { kind: "analyze_folder"; folder: string; name: string };

export interface JobProgress { id: string; total: number; position: number; message: string }
export interface JobDone { id: string; ok: boolean; error?: string; cancelled?: boolean; summary?: Record<string, unknown> }

export interface Attribute { id: number; name: string; value: number; worst: number; threshold: number; raw: number; raw_string: string; failing_now: boolean }
export interface DriveHealth {
  device: string; model: string; serial: string; firmware: string; protocol: string; capacity: number;
  rotation_rate: number | null; smart_passed: boolean | null; temperature: number | null; power_on_hours: number | null;
  power_cycles: number | null; attributes: Attribute[];
  nvme: { percentage_used: number; available_spare: number; media_errors: number; unsafe_shutdowns: number; data_units_written: number } | null;
  bytes_written: number | null;
}
export interface Assessment { health: number; level: "good" | "watch" | "critical"; verdict: string; reasons: string[]; temperature_warning: boolean }
export interface DriveReport {
  device: { name: string; dev_type: string; info: string };
  smart: DriveHealth | null; assessment: Assessment | null;
  temperatures: { time: string; serial: string; celsius: number }[]; error: string | null;
}
export type Speed = "fast" | "normal" | "slow" | "very_slow" | "unreadable";
export interface Block { offset: number; length: number; ms: number; speed: Speed }
export interface AppInfo { version: string; cases_root: string; admin: boolean; tools: Record<string, boolean> }
