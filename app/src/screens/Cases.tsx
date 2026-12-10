import { useEffect, useState } from "react";
import { api, bytes, num, when } from "../api";
import { useApp } from "../App";
import { Header, Icon, Modal } from "../components";
import type { CaseSummary, Sources } from "../types";

export default function Cases() {
  const { setCurrent, go, current, toast } = useApp();
  const [cases, setCases] = useState<CaseSummary[] | null>(null);
  const [sources, setSources] = useState<Sources | null>(null);
  const [creating, setCreating] = useState(false);

  const load = () => {
    api.listCases().then(setCases).catch((e) => toast(String(e)));
    api.listSources().then(setSources).catch(() => setSources({ drives: [], android: [], ios: [], backups: [], errors: [] }));
  };
  useEffect(load, []);

  const open = (c: CaseSummary, page: "evidence" | "acquire" = "evidence") => {
    setCurrent(c);
    go(c.items === 0 ? "acquire" : page);
  };

  const devices: { key: string; title: string; sub: string; chips: [string, string?][]; icon: string }[] = [];
  sources?.android.forEach((d) =>
    devices.push({ key: d.serial, title: d.model || d.serial, sub: `Android · ADB`, icon: "acquire", chips: [[d.state === "device" ? "Ready" : d.state === "unauthorized" ? "Allow USB debugging on the phone" : d.state, d.state === "device" ? "blue" : "del"]] }),
  );
  sources?.ios.forEach((d) =>
    devices.push({ key: d.udid, title: d.name || "iPhone", sub: `iOS ${d.ios_version || "?"} · USB`, icon: "acquire", chips: [[d.paired ? "Trusted" : "Tap Trust on the phone", d.paired ? "blue" : "del"], [d.backup_encrypted ? "Encrypted backup" : "Backups not encrypted"]] }),
  );
  sources?.drives
    .filter((d) => d.removable || d.bus === "USB" || d.bus === "SD")
    .forEach((d) => devices.push({ key: d.path, title: d.model || d.path, sub: `${d.bus === "SD" ? "SD card" : d.bus} · ${bytes(d.size)}`, icon: d.bus === "SD" ? "card" : "drive", chips: [["Deep scan ready"]] }));

  return (
    <>
      <Header title="Cases">
        <button className="btn primary" onClick={() => setCreating(true)}>
          <Icon name="plus" />
          New case
        </button>
      </Header>
      <p className="muted" style={{ margin: "-12px 0 0" }}>Each case keeps its own evidence, hashes and activity log.</p>

      <section className="col">
        <div className="row between">
          <h2 className="section-label">Connected devices</h2>
          <button className="btn small" onClick={load}>Refresh</button>
        </div>
        {devices.length === 0 ? (
          <div className="card pad muted small">
            No phones or removable drives detected. For Android, unlock the phone and turn on USB debugging. For iPhone, unlock it and tap
            Trust. Internal drives and disk images are under <b>Acquire device</b>.
          </div>
        ) : (
          <div className="grid g3">
            {devices.map((d) => (
              <div key={d.key} className="card" style={{ padding: 18, display: "flex", flexDirection: "column", gap: 12 }}>
                <div className="row" style={{ gap: 12, flexWrap: "nowrap" }}>
                  <Icon name={d.icon} size={28} color="var(--text-2)" width={1.6} />
                  <div className="grow">
                    <div style={{ fontWeight: 600, fontSize: 15 }}>{d.title}</div>
                    <div className="small muted">{d.sub}</div>
                  </div>
                </div>
                <div className="row" style={{ gap: 6 }}>
                  {d.chips.map(([t, c]) => (
                    <span key={t} className={`chip ${c ?? ""}`}>
                      {t}
                    </span>
                  ))}
                </div>
                <button
                  className="btn small"
                  style={{ alignSelf: "flex-start" }}
                  onClick={() => (current ? go("acquire") : setCreating(true))}
                >
                  {current ? "Extract →" : "New case to extract →"}
                </button>
              </div>
            ))}
          </div>
        )}
        {sources?.errors.length ? <div className="small muted">{sources.errors.join(" · ")}</div> : null}
      </section>

      <section className="col">
        <h2 className="section-label">Recent cases</h2>
        <div className="card scroll-x">
          {cases && cases.length === 0 ? (
            <div className="empty">No cases yet. Create one to start.</div>
          ) : (
            <table className="t">
              <thead>
                <tr>
                  <th style={{ width: "12%" }}>Case</th>
                  <th style={{ width: "30%" }}>Name</th>
                  <th style={{ width: "20%" }}>Sources</th>
                  <th style={{ width: "14%" }}>Created</th>
                  <th style={{ width: "12%" }}>Status</th>
                  <th style={{ width: "12%", textAlign: "right" }}>Recovered</th>
                </tr>
              </thead>
              <tbody>
                {(cases ?? []).map((c) => (
                  <tr key={c.path} className={current?.path === c.path ? "sel" : ""} onClick={() => open(c)}>
                    <td className="mono">{c.id}</td>
                    <td>{c.name}</td>
                    <td style={{ color: "var(--text-2)" }}>{c.sources.join(", ") || "–"}</td>
                    <td className="muted">{when(c.created)}</td>
                    <td>
                      <span className={`chip ${c.status === "In progress" ? "blue" : !c.log_ok ? "crit" : ""}`}>{c.log_ok ? c.status : "Log tampered"}</span>
                    </td>
                    <td className="num" style={{ textAlign: "right" }}>
                      {num(c.deleted)} deleted
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </section>
      {creating && (
        <NewCase
          onClose={() => setCreating(false)}
          onCreated={(c) => {
            setCreating(false);
            setCurrent(c);
            go("acquire");
          }}
        />
      )}
    </>
  );
}

function NewCase({ onClose, onCreated }: { onClose: () => void; onCreated: (c: CaseSummary) => void }) {
  const { toast } = useApp();
  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [examiner, setExaminer] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    api.nextCaseId().then(setId);
  }, []);
  const create = async () => {
    setBusy(true);
    try {
      onCreated(await api.createCase(id.trim(), name.trim() || "Untitled case", examiner.trim()));
    } catch (e) {
      toast(String(e));
      setBusy(false);
    }
  };
  return (
    <Modal title="New case" onClose={onClose}>
      <label className="col" style={{ gap: 6 }}>
        <span className="small muted">Case number</span>
        <span className="field">
          <input value={id} onChange={(e) => setId(e.target.value)} />
        </span>
      </label>
      <label className="col" style={{ gap: 6 }}>
        <span className="small muted">Name</span>
        <span className="field">
          <input autoFocus placeholder="e.g. Personal phone — lost chats" value={name} onChange={(e) => setName(e.target.value)} />
        </span>
      </label>
      <label className="col" style={{ gap: 6 }}>
        <span className="small muted">Examiner (optional)</span>
        <span className="field">
          <input value={examiner} onChange={(e) => setExaminer(e.target.value)} />
        </span>
      </label>
      <div className="row" style={{ justifyContent: "flex-end" }}>
        <button className="btn" onClick={onClose}>
          Cancel
        </button>
        <button className="btn primary" disabled={!id.trim() || busy} onClick={create}>
          Create case
        </button>
      </div>
    </Modal>
  );
}
