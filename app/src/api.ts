// Thin typed wrappers over the Tauri commands. When the UI runs in a normal
// browser (`npm run dev` without Tauri) it falls back to demo data so the
// screens can be designed and reviewed without a phone or drive attached.

import type {
  AndroidInfo, AppInfo, Block, CaseSummary, DriveReport, EvidenceItem, ItemPage, JobDone, JobProgress, JobSpec,
  Partition, Sources,
} from "./types";
import * as mock from "./mock";

export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauri) return mock.call(cmd, args) as Promise<T>;
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

async function listen<T>(event: string, cb: (p: T) => void): Promise<() => void> {
  if (!isTauri) return mock.listen(event, cb as (p: unknown) => void);
  const { listen } = await import("@tauri-apps/api/event");
  return listen<T>(event, (e) => cb(e.payload));
}

export interface ItemQuery {
  apps?: string[];
  kinds?: string[];
  deleted_only?: boolean;
  text?: string;
  offset?: number;
  limit?: number;
  sort_desc?: boolean;
}

export const api = {
  appInfo: () => call<AppInfo>("app_info"),
  listCases: () => call<CaseSummary[]>("list_cases"),
  nextCaseId: () => call<string>("next_case_id"),
  createCase: (id: string, name: string, examiner: string, folder?: string) =>
    call<CaseSummary>("create_case", { id, name, examiner, folder: folder ?? null }),
  caseSummary: (path: string) => call<CaseSummary>("case_summary", { path }),
  queryItems: (path: string, query: ItemQuery) => call<ItemPage>("query_items", { path, query }),
  caseLocations: (path: string) => call<EvidenceItem[]>("case_locations", { path }),
  verifyCase: (path: string) =>
    call<{ ok: boolean; entries: number; broken_at: number | null; files_checked: number; files_bad: string[] }>("verify_case", { path }),
  exportReport: (path: string, deletedOnly: boolean, onlyIds?: string[]) =>
    call<string>("export_report", { path, deletedOnly, onlyIds: onlyIds ?? null }),
  evidenceFilePath: (path: string, rel: string) => call<string>("evidence_file_path", { path, rel }),
  listSources: () => call<Sources>("list_sources"),
  androidInfo: (serial: string) => call<AndroidInfo>("android_info", { serial }),
  describeSource: (source: string) => call<Partition[]>("describe_source", { source }),
  iosPair: (udid: string) => call<void>("ios_pair", { udid }),
  startJob: (casePath: string, spec: JobSpec) => call<string>("start_job", { casePath, spec }),
  cancelJob: (id: string) => call<boolean>("cancel_job", { id }),
  healthReport: () => call<DriveReport[]>("health_report"),
  startSurface: (source: string, samples: number | null) => call<string>("start_surface", { source, samples }),

  onProgress: (cb: (p: JobProgress) => void) => listen<JobProgress>("job-progress", cb),
  onLog: (cb: (p: { id: string; level: string; text: string }) => void) => listen("job-log", cb),
  onDone: (cb: (p: JobDone) => void) => listen<JobDone>("job-done", cb),
  onSurface: (cb: (p: { id: string; size: number; blocks: Block[] }) => void) => listen("surface-blocks", cb),
};

export async function pickFolder(title: string): Promise<string | null> {
  if (!isTauri) return mock.DEMO_FOLDER;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const r = await open({ directory: true, title });
  return typeof r === "string" ? r : null;
}

export async function pickFile(title: string): Promise<string | null> {
  if (!isTauri) return mock.DEMO_IMAGE;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const r = await open({ directory: false, title, filters: [{ name: "Disk images", extensions: ["img", "dd", "raw", "bin", "001", "iso"] }, { name: "All files", extensions: ["*"] }] });
  return typeof r === "string" ? r : null;
}

export async function openPath(path: string) {
  if (!isTauri) return;
  const { openPath } = await import("@tauri-apps/plugin-opener");
  await openPath(path);
}

export async function revealPath(path: string) {
  if (!isTauri) return;
  const { revealItemInDir } = await import("@tauri-apps/plugin-opener");
  await revealItemInDir(path);
}

export async function openUrl(url: string) {
  if (!isTauri) {
    window.open(url, "_blank");
    return;
  }
  const { openUrl } = await import("@tauri-apps/plugin-opener");
  await openUrl(url);
}

// ---------------------------------------------------------------- formatting

export function bytes(n: number | null | undefined): string {
  if (n == null) return "–";
  if (n >= 1e12) return `${(n / 1e12).toFixed(1)} TB`;
  if (n >= 1e9) return `${(n / 1e9).toFixed(1)} GB`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)} MB`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(0)} KB`;
  return `${n} B`;
}

export function when(ts?: string | null, withDate = true): string {
  if (!ts) return "–";
  const d = new Date(ts);
  if (isNaN(d.getTime())) return "–";
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (!withDate) return time;
  const today = new Date();
  if (d.toDateString() === today.toDateString()) return `Today ${time}`;
  return `${d.toLocaleDateString([], { day: "numeric", month: "short", year: "numeric" })} ${time}`;
}

export function num(n: number | null | undefined): string {
  return n == null || isNaN(n) ? "–" : n.toLocaleString();
}
