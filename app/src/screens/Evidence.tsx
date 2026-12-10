import { useEffect, useMemo, useState } from "react";
import { api, bytes, num, openPath, revealPath, when } from "../api";
import { useApp } from "../App";
import { Header, Icon, StateChip, provenanceLine } from "../components";
import type { EvidenceItem, ItemPage } from "../types";

const PAGE = 200;

// Tagged items live in localStorage: a light per-user convenience; the
// report can include only tagged items.
export function tagsKey(casePath: string) {
  return `trace.tags.${casePath}`;
}
export function loadTags(casePath: string): string[] {
  try {
    return JSON.parse(localStorage.getItem(tagsKey(casePath)) || "[]");
  } catch {
    return [];
  }
}
function saveTags(casePath: string, ids: string[]) {
  try {
    localStorage.setItem(tagsKey(casePath), JSON.stringify(ids));
  } catch {
    /* storage unavailable */
  }
}

export default function Evidence() {
  const { current, job, toast } = useApp();
  const [page, setPage] = useState<ItemPage | null>(null);
  const [apps, setApps] = useState<string[]>([]);
  const [deletedOnly, setDeletedOnly] = useState(true);
  const [text, setText] = useState("");
  const [limit, setLimit] = useState(PAGE);
  const [sel, setSel] = useState<EvidenceItem | null>(null);
  const [tags, setTags] = useState<string[]>(() => loadTags(current!.path));

  useEffect(() => {
    const t = window.setTimeout(() => {
      api
        .queryItems(current!.path, { apps, deleted_only: deletedOnly, text, limit, offset: 0, sort_desc: true })
        .then((p) => {
          setPage(p);
          setSel((s) => (s && p.items.find((i) => i.id === s.id)) || p.items[0] || null);
        })
        .catch((e) => toast(String(e)));
    }, 150);
    return () => window.clearTimeout(t);
  }, [current, apps, deletedOnly, text, limit, job?.done, toast]);

  const totals = useMemo(() => {
    const all = page?.apps ?? [];
    return { items: all.reduce((a, x) => a + x[1], 0), deleted: all.reduce((a, x) => a + x[2], 0) };
  }, [page]);

  const toggleTag = (id: string) => {
    const next = tags.includes(id) ? tags.filter((t) => t !== id) : [...tags, id];
    setTags(next);
    saveTags(current!.path, next);
  };

  return (
    <>
      <Header crumb={`${current!.id} · ${current!.sources.join(", ") || "no sources yet"}`} title="Evidence">
        <div className="row" style={{ gap: 28, fontSize: 13, color: "var(--muted)" }}>
          <div>
            <div style={{ fontSize: 20, fontWeight: 600, color: "var(--text)" }} className="num">
              {num(totals.items)}
            </div>
            items
          </div>
          <div>
            <div style={{ fontSize: 20, fontWeight: 600, color: "var(--del)" }} className="num">
              {num(totals.deleted)}
            </div>
            deleted, recovered
          </div>
          <div>
            <div style={{ fontSize: 20, fontWeight: 600, color: "var(--text)" }}>{current!.log_ok ? "Intact" : "Tampered"}</div>
            audit log
          </div>
        </div>
      </Header>

      <div className="row" style={{ gap: 8 }}>
        <label className="field" style={{ flex: "1 1 220px", maxWidth: 320 }}>
          <Icon name="search" size={15} color="var(--muted)" />
          <input type="search" placeholder="Search messages, contacts, files" aria-label="Search evidence" value={text} onChange={(e) => setText(e.target.value)} />
        </label>
        <button className={`pill ${apps.length === 0 ? "on" : ""}`} onClick={() => setApps([])}>
          All apps
        </button>
        {(page?.apps ?? []).slice(0, 10).map(([app, n, d]) => (
          <button key={app} className={`pill ${apps.includes(app) ? "on" : ""}`} onClick={() => setApps((a) => (a.includes(app) ? a.filter((x) => x !== app) : [...a, app]))}>
            {app} {num(deletedOnly ? d : n)}
          </button>
        ))}
        <label className="check" style={{ marginLeft: "auto", fontSize: 13 }}>
          <input type="checkbox" checked={deletedOnly} onChange={(e) => setDeletedOnly(e.target.checked)} style={{ accentColor: "var(--del)" }} />
          Deleted only
        </label>
      </div>

      <div className="row" style={{ alignItems: "flex-start", gap: 20 }}>
        <div className="card scroll-x" style={{ flex: "999 1 520px", minWidth: 0, maxHeight: "calc(100vh - 250px)", overflowY: "auto" }}>
          {page && page.items.length === 0 ? (
            <div className="empty">{totals.items === 0 ? "Nothing in this case yet. Acquire a device first." : "No items match these filters."}</div>
          ) : (
            <table className="t">
              <thead>
                <tr>
                  <th style={{ width: "13%" }}>Status</th>
                  <th style={{ width: "13%" }}>Time</th>
                  <th style={{ width: "20%" }}>App · contact</th>
                  <th style={{ width: "32%" }}>Content</th>
                  <th style={{ width: "22%" }}>Recovered from</th>
                </tr>
              </thead>
              <tbody>
                {page?.items.map((i) => (
                  <tr key={i.id} className={sel?.id === i.id ? "sel" : ""} onClick={() => setSel(i)}>
                    <td>
                      <StateChip state={i.state} />
                    </td>
                    <td className="muted num">{when(i.timestamp)}</td>
                    <td>
                      {i.app}
                      <div className="muted">{i.fields?.chat ?? i.fields?.from ?? i.fields?.to ?? i.fields?.number ?? ""}</div>
                    </td>
                    <td style={{ wordBreak: "break-word" }}>
                      {i.kind === "message" ? i.body || i.title : i.title}
                      {i.kind !== "message" && i.body && <div className="muted small">{i.body.slice(0, 120)}</div>}
                    </td>
                    <td className="mono" style={{ color: "var(--text-2)", fontSize: 11.5, wordBreak: "break-all" }}>
                      {(i.provenance.path ?? "").split("/").pop() || i.provenance.source}
                      <div>{i.provenance.detail.split(" · ")[0]}</div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {page && page.total > page.items.length && (
            <div className="row" style={{ justifyContent: "center", padding: 12 }}>
              <button className="btn small" onClick={() => setLimit((l) => l + PAGE)}>
                Show more ({num(page.total - page.items.length)} left)
              </button>
            </div>
          )}
        </div>

        {sel && (
          <aside className="card pad col" style={{ flex: "1 1 280px", maxWidth: 360, minWidth: 0, gap: 16, fontSize: 13 }}>
            <div className="row between">
              <h2>{sel.state === "live" ? "Item" : `${sel.state === "carved" ? "Carved" : "Deleted"} ${sel.kind.replace("_", " ")}`}</h2>
              <span className={`chip ${sel.confidence >= 80 ? "blue" : "del"}`}>{sel.confidence >= 80 ? "Intact" : `${sel.confidence}% confidence`}</span>
            </div>
            {(sel.body || sel.title) && (
              <div style={{ padding: "12px 14px", borderRadius: 10, background: "var(--chip)", fontSize: 14, lineHeight: 1.5, wordBreak: "break-word" }}>{sel.kind === "message" ? sel.body : sel.title}</div>
            )}
            <dl className="kv">
              <div>
                <dt>App</dt>
                <dd>{sel.app}</dd>
              </div>
              <div>
                <dt>Time (local)</dt>
                <dd>{sel.timestamp ? new Date(sel.timestamp).toLocaleString() : "–"}</dd>
              </div>
              {Object.entries(sel.fields ?? {})
                .slice(0, 10)
                .map(([k, v]) => (
                  <div key={k}>
                    <dt>{k.replace(/_/g, " ")}</dt>
                    <dd>{k === "size" ? bytes(Number(v)) : v}</dd>
                  </div>
                ))}
            </dl>
            <div className="col" style={{ borderTop: "1px solid var(--divider)", paddingTop: 14, gap: 8 }}>
              <div className="muted">Recovered from</div>
              <div className="mono" style={{ lineHeight: 1.6, color: "var(--text-2)", wordBreak: "break-all" }}>
                {sel.provenance.source}
                <br />
                {provenanceLine(sel)}
                {sel.provenance.offset != null && (
                  <>
                    <br />
                    offset 0x{sel.provenance.offset.toString(16)}
                  </>
                )}
              </div>
              {sel.file && (
                <>
                  <div className="muted">Exported file SHA-256</div>
                  <div className="mono" style={{ wordBreak: "break-all", color: "var(--text-2)" }}>
                    {sel.file.digests.sha256}
                  </div>
                </>
              )}
            </div>
            <div className="row" style={{ gap: 8 }}>
              <button className={`btn ${tags.includes(sel.id) ? "" : "primary"}`} onClick={() => toggleTag(sel.id)}>
                {tags.includes(sel.id) ? "Remove from report" : "Add to report"}
              </button>
              {sel.file && (
                <>
                  <button className="btn" onClick={async () => openPath(await api.evidenceFilePath(current!.path, sel.file!.path))}>
                    Open
                  </button>
                  <button className="btn" onClick={async () => revealPath(await api.evidenceFilePath(current!.path, sel.file!.path))}>
                    Show in folder
                  </button>
                </>
              )}
            </div>
          </aside>
        )}
      </div>
    </>
  );
}
