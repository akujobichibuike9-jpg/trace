import { useEffect, useMemo, useState } from "react";
import { api, num, openPath, revealPath, when } from "../api";
import { useApp } from "../App";
import { Header, Icon } from "../components";
import type { EvidenceItem } from "../types";
import { loadTags } from "./Evidence";

export default function Report() {
  const { current, toast, job } = useApp();
  const [items, setItems] = useState<EvidenceItem[]>([]);
  const [deletedOnly, setDeletedOnly] = useState(false);
  const [taggedOnly, setTaggedOnly] = useState(false);
  const [verify, setVerify] = useState<Awaited<ReturnType<typeof api.verifyCase>> | null>(null);
  const [busy, setBusy] = useState(false);
  const tags = useMemo(() => loadTags(current!.path), [current]);

  useEffect(() => {
    api
      .queryItems(current!.path, { deleted_only: deletedOnly, limit: 400, sort_desc: true, kinds: ["message", "call", "location", "web_visit", "note", "file"] })
      .then((p) => setItems(p.items.filter((i) => i.timestamp)))
      .catch((e) => toast(String(e)));
  }, [current, deletedOnly, job?.done, toast]);

  const days = useMemo(() => {
    const m = new Map<string, EvidenceItem[]>();
    for (const i of items) {
      const d = new Date(i.timestamp!).toLocaleDateString([], { weekday: "long", day: "numeric", month: "long", year: "numeric" });
      if (!m.has(d)) m.set(d, []);
      m.get(d)!.push(i);
    }
    return [...m.entries()];
  }, [items]);

  const runVerify = async () => {
    setBusy(true);
    try {
      setVerify(await api.verifyCase(current!.path));
    } catch (e) {
      toast(String(e));
    }
    setBusy(false);
  };

  const exportReport = async (open: boolean) => {
    setBusy(true);
    try {
      const file = await api.exportReport(current!.path, deletedOnly, taggedOnly ? tags : undefined);
      if (open) await openPath(file);
      else await revealPath(file);
      toast(open ? "Report opened. Use Print → Save as PDF for a PDF copy." : `Report saved: ${file}`);
    } catch (e) {
      toast(String(e));
    }
    setBusy(false);
  };

  return (
    <>
      <Header crumb={`${current!.id} · ${new Date().toLocaleDateString([], { day: "numeric", month: "short", year: "numeric" })}`} title="Timeline & report" />
      <div className="row" style={{ alignItems: "flex-start", gap: 24 }}>
        <section className="card" style={{ flex: "999 1 480px", minWidth: 0, padding: "8px 20px" }}>
          <div className="row between" style={{ padding: "10px 0" }}>
            <span className="small muted">Most recent {num(items.length)} timed events across every app</span>
            <label className="check" style={{ fontSize: 13, minHeight: 0 }}>
              <input type="checkbox" checked={deletedOnly} onChange={(e) => setDeletedOnly(e.target.checked)} style={{ accentColor: "var(--del)" }} />
              Deleted only
            </label>
          </div>
          {days.length === 0 && <div className="empty">No timed events yet.</div>}
          {days.map(([day, list]) => (
            <div key={day}>
              <div className="section-label" style={{ padding: "12px 0 6px", fontSize: 12 }}>
                {day}
              </div>
              <ol style={{ margin: 0, padding: 0, listStyle: "none" }}>
                {list.map((i) => (
                  <li key={i.id} className="row" style={{ gap: 16, padding: "12px 0", borderBottom: "1px solid var(--divider)", fontSize: 13, flexWrap: "nowrap", alignItems: "flex-start" }}>
                    <span className="muted num" style={{ width: 72, flex: "none", whiteSpace: "nowrap" }}>
                      {when(i.timestamp, false)}
                    </span>
                    <span style={{ flex: "none", width: 8, height: 8, marginTop: 5, borderRadius: "50%", background: i.state === "live" ? "var(--accent)" : "var(--del-dot)" }} />
                    <span className="grow">
                      <span style={{ fontWeight: 500 }}>{i.title}</span>
                      {i.body && i.body !== i.title && <span className="muted" style={{ display: "block", marginTop: 2, wordBreak: "break-word" }}>{i.kind === "message" ? `“${i.body}”` : i.body}</span>}
                    </span>
                    <span className={`chip ${i.state === "live" ? "" : "del"}`} style={{ flex: "none" }}>
                      {i.state === "live" ? "Live" : i.state === "carved" ? "Carved" : "Deleted"}
                    </span>
                  </li>
                ))}
              </ol>
            </div>
          ))}
        </section>
        <aside className="card pad col" style={{ flex: "1 1 300px", maxWidth: 360, minWidth: 0, gap: 18, fontSize: 13 }}>
          <h2>Export report</h2>
          <div className="col" style={{ gap: 0 }}>
            <div className="muted" style={{ marginBottom: 4 }}>
              Include
            </div>
            <label className="check" style={{ minHeight: 36 }}>
              <input type="checkbox" checked readOnly /> Case summary, examiner and sources
            </label>
            <label className="check" style={{ minHeight: 36 }}>
              <input type="checkbox" checked={deletedOnly} onChange={(e) => setDeletedOnly(e.target.checked)} /> Deleted and recovered items only
            </label>
            <label className="check" style={{ minHeight: 36 }}>
              <input type="checkbox" checked={taggedOnly} disabled={!tags.length} onChange={(e) => setTaggedOnly(e.target.checked)} /> Only items added to report ({tags.length})
            </label>
            <label className="check" style={{ minHeight: 36 }}>
              <input type="checkbox" checked readOnly /> Hashes and full audit log
            </label>
          </div>
          {verify ? (
            <div className={`banner ${verify.ok ? "good" : "critical"}`} style={{ flexDirection: "column", alignItems: "flex-start", gap: 2 }}>
              <b>{verify.ok ? "Integrity verified" : "Integrity problem"}</b>
              <span style={{ color: "var(--text-2)" }}>
                {verify.broken_at != null ? `Audit log edited at entry ${verify.broken_at}. ` : `${verify.entries} log entries intact. `}
                {verify.files_checked} files re-hashed{verify.files_bad.length ? `, ${verify.files_bad.length} changed since export` : ", all match"}.
              </span>
            </div>
          ) : (
            <button className="btn" onClick={runVerify} disabled={busy}>
              <Icon name="shield" /> Verify integrity
            </button>
          )}
          <button className="btn primary" style={{ minHeight: 44 }} disabled={busy} onClick={() => exportReport(true)}>
            Export and open (print to PDF)
          </button>
          <button className="btn" disabled={busy} onClick={() => exportReport(false)}>
            Save HTML report to case folder
          </button>
        </aside>
      </div>
    </>
  );
}
