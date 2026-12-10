import { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import { api } from "./api";
import { Icon } from "./components";
import type { AppInfo, CaseSummary, JobSpec } from "./types";
import Cases from "./screens/Cases";
import Acquire from "./screens/Acquire";
import Evidence from "./screens/Evidence";
import Locations from "./screens/Locations";
import Report from "./screens/Report";
import Health from "./screens/Health";

export type Page = "cases" | "acquire" | "evidence" | "map" | "report" | "health";

export interface Job {
  id: string;
  title: string;
  total: number;
  position: number;
  message: string;
  log: { level: string; text: string; at: string }[];
  done?: { ok: boolean; error?: string; cancelled?: boolean; summary?: Record<string, unknown> };
}

interface Ctx {
  info: AppInfo | null;
  current: CaseSummary | null;
  setCurrent: (c: CaseSummary | null) => void;
  refreshCase: () => Promise<void>;
  go: (p: Page) => void;
  job: Job | null;
  runJob: (title: string, spec: JobSpec) => Promise<void>;
  cancelJob: () => void;
  toast: (msg: string) => void;
}

const AppCtx = createContext<Ctx>(null as unknown as Ctx);
export const useApp = () => useContext(AppCtx);

const NAV: { page: Page; label: string; icon: string; needsCase: boolean }[] = [
  { page: "cases", label: "Cases", icon: "cases", needsCase: false },
  { page: "acquire", label: "Acquire device", icon: "acquire", needsCase: true },
  { page: "evidence", label: "Evidence", icon: "evidence", needsCase: true },
  { page: "map", label: "Locations", icon: "map", needsCase: true },
  { page: "report", label: "Timeline & report", icon: "report", needsCase: true },
];

export default function App() {
  const [page, setPage] = useState<Page>("cases");
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [current, setCurrent] = useState<CaseSummary | null>(null);
  const [job, setJob] = useState<Job | null>(null);
  const [toastMsg, setToast] = useState<string | null>(null);

  useEffect(() => {
    api.appInfo().then(setInfo).catch(() => {});
  }, []);

  const toast = useCallback((m: string) => {
    setToast(m);
    window.setTimeout(() => setToast((t) => (t === m ? null : t)), 4500);
  }, []);

  const refreshCase = useCallback(async () => {
    if (current) setCurrent(await api.caseSummary(current.path));
  }, [current]);

  // Job events → state.
  useEffect(() => {
    const offs: Promise<() => void>[] = [
      api.onProgress((p) => setJob((j) => (j && j.id === p.id ? { ...j, total: p.total, position: p.position, message: p.message || j.message } : j))),
      api.onLog((l) => setJob((j) => (j && j.id === l.id ? { ...j, log: [...j.log.slice(-200), { level: l.level, text: l.text, at: new Date().toLocaleTimeString() }] } : j))),
      api.onDone((d) =>
        setJob((j) => {
          if (!j || j.id !== d.id) return j;
          return { ...j, done: d, position: d.ok ? j.total || 1 : j.position, total: j.total || 1 };
        }),
      ),
    ];
    return () => {
      offs.forEach((o) => o.then((f) => f()));
    };
  }, []);

  useEffect(() => {
    if (job?.done) {
      refreshCase();
      if (job.done.ok && !job.done.cancelled) toast(`${job.title} finished`);
      else if (job.done.error) toast(`${job.title} failed: ${job.done.error}`);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [job?.done]);

  const runJob = useCallback(
    async (title: string, spec: JobSpec) => {
      if (!current) return;
      try {
        const id = await api.startJob(current.path, spec);
        setJob({ id, title, total: 0, position: 0, message: "Starting…", log: [] });
      } catch (e) {
        toast(String(e));
      }
    },
    [current, toast],
  );

  const cancelJob = useCallback(() => {
    if (job && !job.done) api.cancelJob(job.id);
  }, [job]);

  const ctx = useMemo<Ctx>(() => ({ info, current, setCurrent, refreshCase, go: setPage, job, runJob, cancelJob, toast }), [info, current, refreshCase, job, runJob, cancelJob, toast]);

  const running = job && !job.done;

  return (
    <AppCtx.Provider value={ctx}>
      <div className="shell">
        <nav className="nav" aria-label="Main">
          <div className="brand">
            <Icon name="logo" size={22} color="var(--accent)" />
            Trace
          </div>
          {NAV.map((n) => (
            <button key={n.page} className={`nav-item ${page === n.page ? "on" : ""}`} disabled={n.needsCase && !current} onClick={() => setPage(n.page)}>
              <Icon name={n.icon} />
              {n.label}
            </button>
          ))}
          <div className="nav-sep" />
          <button className={`nav-item ${page === "health" ? "on" : ""}`} onClick={() => setPage("health")}>
            <Icon name="health" />
            Drive health
          </button>
          <div className="nav-card">
            {running ? (
              <>
                <b>{job!.title}</b>
                {job!.total > 0 ? `${Math.round((job!.position / job!.total) * 100)}% · ` : ""}
                {job!.message}
              </>
            ) : current ? (
              <>
                <b>Case {current.id}</b>
                {current.name}
              </>
            ) : (
              <>
                <b>Read-only mode</b>
                Sources are never written to. Every extraction is hashed.
              </>
            )}
          </div>
          {info && !info.admin && (
            <div className="nav-card" style={{ marginTop: 8, borderColor: "#f4b27a", background: "var(--del-bg)", color: "var(--del)" }}>
              <b style={{ color: "var(--del)" }}>Not running as administrator</b>
              Drives can't be read. Restart Trace with "Run as administrator".
            </div>
          )}
        </nav>
        <main className="main">
          {page === "cases" && <Cases />}
          {page === "acquire" && current && <Acquire />}
          {page === "evidence" && current && <Evidence />}
          {page === "map" && current && <Locations />}
          {page === "report" && current && <Report />}
          {page === "health" && <Health />}
        </main>
      </div>
      {toastMsg && (
        <div className="toast" role="status">
          {toastMsg}
        </div>
      )}
    </AppCtx.Provider>
  );
}
