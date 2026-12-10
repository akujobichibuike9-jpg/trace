import { useEffect, useMemo, useState } from "react";
import { api, bytes, num } from "../api";
import { useApp } from "../App";
import { Header, Icon } from "../components";
import type { Block, DriveInfo, DriveReport, Speed } from "../types";

const CELLS = 480;
const SPEED_COLOUR: Record<Speed, string> = { fast: "#DCE5FB", normal: "#6F8FE6", slow: "#F4B27A", very_slow: "#C2410C", unreadable: "#14171C" };
const RANK: Record<Speed, number> = { fast: 0, normal: 1, slow: 2, very_slow: 3, unreadable: 4 };

const norm = (s: string) => s.replace(/[^a-z0-9]/gi, "").toUpperCase();

/** Find the raw drive path for a smartctl device (by serial, then by letter). */
function matchDrive(r: DriveReport, drives: DriveInfo[]): DriveInfo | undefined {
  const serial = norm(r.smart?.serial ?? "");
  const bySerial = serial && drives.find((d) => d.serial && (norm(d.serial).includes(serial) || serial.includes(norm(d.serial))));
  if (bySerial) return bySerial;
  const m = /\/dev\/sd([a-z])$/.exec(r.device.name);
  if (m) return drives.find((d) => d.index === m[1].charCodeAt(0) - 97);
  return drives.find((d) => d.model && r.smart?.model && norm(d.model).includes(norm(r.smart.model)));
}

export default function Health() {
  const { toast, info } = useApp();
  const [reports, setReports] = useState<DriveReport[] | null>(null);
  const [drives, setDrives] = useState<DriveInfo[]>([]);
  const [pick, setPick] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [scan, setScan] = useState<{ id: string; size: number; cells: (Speed | null)[]; done: boolean; summary?: Record<string, number> } | null>(null);

  const load = () => {
    setError(null);
    api.healthReport().then(setReports, (e) => setError(String(e)));
    api.listSources().then((s) => setDrives(s.drives)).catch(() => {});
  };
  useEffect(load, []);

  useEffect(() => {
    const offs = [
      api.onSurface((p) =>
        setScan((s) => {
          if (!s || s.id !== p.id) return s;
          const cells = s.cells.slice();
          for (const b of p.blocks as Block[]) {
            const c = Math.min(CELLS - 1, Math.floor((b.offset / Math.max(1, p.size)) * CELLS));
            if (cells[c] == null || RANK[b.speed] > RANK[cells[c]!]) cells[c] = b.speed;
          }
          return { ...s, size: p.size, cells };
        }),
      ),
      api.onDone((d) => setScan((s) => (s && s.id === d.id ? { ...s, done: true, summary: d.summary as Record<string, number> } : s))),
    ];
    return () => {
      offs.forEach((o) => o.then((f) => f()));
    };
  }, []);

  const r = reports?.[pick];
  const h = r?.smart;
  const a = r?.assessment;
  const drive = r ? matchDrive(r, drives) : undefined;
  const isSsd = h ? h.protocol === "NVMe" || h.rotation_rate === 0 : false;
  const temps = r?.temperatures ?? [];
  const tvals = temps.map((t) => t.celsius);

  const startScan = async (quick: boolean) => {
    if (!drive) return;
    try {
      const id = await api.startSurface(drive.path, quick ? 4096 : null);
      setScan({ id, size: drive.size, cells: Array(CELLS).fill(null), done: false });
    } catch (e) {
      toast(String(e));
    }
  };

  const rows = useMemo(() => {
    if (!h) return [];
    if (h.nvme)
      return [
        ["—", "Percentage used", `${h.nvme.percentage_used}%`, "", "100%", String(h.nvme.percentage_used), h.nvme.percentage_used < 90],
        ["—", "Available spare", `${h.nvme.available_spare}%`, "", "10%", String(h.nvme.available_spare), h.nvme.available_spare > 10],
        ["—", "Media errors", "", "", "", String(h.nvme.media_errors), h.nvme.media_errors === 0],
        ["—", "Unsafe shutdowns", "", "", "", num(h.nvme.unsafe_shutdowns), true],
        ["—", "Data written", "", "", "", bytes(h.bytes_written), true],
        ["—", "Power-on hours", "", "", "", num(h.power_on_hours ?? 0), true],
      ] as [string, string, string, string, string, string, boolean][];
    return h.attributes.map((x) => [x.id.toString(16).toUpperCase().padStart(2, "0"), x.name, String(x.value), String(x.worst), String(x.threshold), x.raw_string || String(x.raw), !(x.failing_now || ([5, 197, 198, 187, 10].includes(x.id) && x.raw > 0))] as [string, string, string, string, string, string, boolean]);
  }, [h]);

  const tChart = useMemo(() => {
    if (tvals.length < 2) return null;
    const lo = 10, hi = 60;
    const pts = tvals.map((v, i) => `${((i / (tvals.length - 1)) * 300).toFixed(1)},${(150 - ((Math.min(hi, Math.max(lo, v)) - lo) / (hi - lo)) * 150).toFixed(1)}`).join(" ");
    return { pts, min: Math.min(...tvals), max: Math.max(...tvals), avg: Math.round(tvals.reduce((x, y) => x + y, 0) / tvals.length) };
  }, [tvals]);
  const limit = h?.protocol === "NVMe" ? 70 : isSsd ? 65 : 55;
  const limitY = 150 - ((Math.min(60, limit) - 10) / 50) * 150;

  return (
    <>
      <Header crumb="S.M.A.R.T. · surface scan · temperature" title="Drive health">
        <div className="row" style={{ gap: 8 }}>
          {(reports ?? []).map((x, i) => (
            <button key={x.device.name} className={`pill ${i === pick ? "on" : ""}`} onClick={() => setPick(i)}>
              <b style={{ fontWeight: 500 }}>{x.smart?.model || x.device.name}</b>{" "}
              <span style={{ opacity: 0.7 }}>{x.smart ? (x.smart.protocol === "NVMe" ? "NVMe SSD" : x.smart.rotation_rate === 0 ? "SSD" : "HDD") : ""}</span>
            </button>
          ))}
          <button className="btn small" onClick={load}>
            Refresh
          </button>
        </div>
      </Header>

      {error && (
        <div className="banner watch">
          <Icon name="warn" size={18} />
          {error.includes("smartctl") ? "smartctl is missing from Trace's tools folder, so health data can't be read." : error}
          {info && !info.admin ? " Trace also needs to run as administrator." : ""}
        </div>
      )}
      {reports && reports.length === 0 && <div className="card empty">No drives reported S.M.A.R.T. data. Run Trace as administrator.</div>}
      {!reports && !error && <div className="card pad muted">Reading drives…</div>}
      {r?.error && <div className="banner watch">{r.device.name}: {r.error}</div>}

      {h && a && (
        <>
          <div className={`banner ${a.level}`}>
            <Icon name="warn" size={18} />
            <span>
              <b>{a.verdict}</b> {a.reasons.length ? a.reasons.join(" · ") : "No warning signs in S.M.A.R.T. data."}
            </span>
          </div>
          <div className="grid g6" style={{ gap: 12 }}>
            <div className="card stat">
              <span className="k">Health</span>
              <span className="v">{a.health}%</span>
              <div className="bar" style={{ height: 6 }}>
                <div style={{ width: `${a.health}%`, background: a.health >= 90 ? "var(--accent)" : a.health >= 50 ? "#E08A3C" : "var(--del-dot)" }} />
              </div>
            </div>
            <div className="card stat">
              <span className="k">Performance</span>
              <span className="v">{scan?.summary?.mb_per_sec ? `${Math.round(scan.summary.mb_per_sec)}` : "–"}</span>
              <span className="small muted">{scan?.summary?.mb_per_sec ? "MB/s read (scan)" : "Run a scan"}</span>
            </div>
            <div className="card stat">
              <span className="k">Temperature</span>
              <span className="v">{h.temperature ?? "–"}°C</span>
              <span className="small muted">{a.temperature_warning ? "Running hot" : `Warns at ${limit}°C`}</span>
            </div>
            <div className="card stat">
              <span className="k">Power-on time</span>
              <span className="v">{h.power_on_hours != null ? `${num(h.power_on_hours)} h` : "–"}</span>
              <span className="small muted">{h.power_on_hours != null ? `${(h.power_on_hours / 8766).toFixed(1)} years` : ""}</span>
            </div>
            <div className="card stat">
              <span className="k">{isSsd ? "Wear" : "Spin-ups"}</span>
              <span className="v">{isSsd ? `${h.nvme?.percentage_used ?? "–"}%` : num(h.attributes.find((x) => x.id === 4)?.raw ?? 0)}</span>
              <span className="small muted">{isSsd ? "of rated life used" : `Head loads ${num(h.attributes.find((x) => x.id === 193)?.raw ?? 0)}`}</span>
            </div>
            <div className="card stat">
              <span className="k">Power cycles</span>
              <span className="v">{h.power_cycles != null ? num(h.power_cycles) : "–"}</span>
              <span className="small muted">{h.bytes_written ? `${bytes(h.bytes_written)} written` : `${bytes(h.capacity)} drive`}</span>
            </div>
          </div>

          <div className="row" style={{ alignItems: "stretch", gap: 20 }}>
            <section className="card pad col" style={{ flex: "3 1 440px", minWidth: 0, gap: 14 }}>
              <div className="row between">
                <div>
                  <h2>Surface heat map</h2>
                  <div className="small muted" style={{ marginTop: 3 }}>
                    Read time per block across the whole disk. Read-only, safe on evidence drives.
                    {!drive && " (This drive could not be matched to a raw device.)"}
                  </div>
                </div>
                <div className="row" style={{ gap: 8 }}>
                  <button className="btn small" disabled={!drive || (scan != null && !scan.done)} onClick={() => startScan(true)}>
                    Quick scan
                  </button>
                  <button className="btn small" disabled={!drive || (scan != null && !scan.done)} onClick={() => startScan(false)}>
                    Full scan
                  </button>
                  {scan && !scan.done && (
                    <button className="btn small" onClick={() => api.cancelJob(scan.id)}>
                      Stop
                    </button>
                  )}
                </div>
              </div>
              <div role="img" aria-label="Surface heat map" style={{ display: "grid", gridTemplateColumns: "repeat(40, minmax(0, 1fr))", gap: 2 }}>
                {(scan?.cells ?? Array(CELLS).fill(null)).map((c, i) => (
                  <span key={i} style={{ display: "block", aspectRatio: "1", borderRadius: 2, background: c ? SPEED_COLOUR[c as Speed] : "#EEF0F3" }} />
                ))}
              </div>
              <div className="row small" style={{ gap: 16, color: "var(--text-2)" }}>
                {(
                  [
                    ["fast", "< 5 ms"],
                    ["normal", "5–20 ms"],
                    ["slow", "20–150 ms"],
                    ["very_slow", "> 150 ms"],
                    ["unreadable", "Unreadable"],
                  ] as [Speed, string][]
                ).map(([s, l]) => (
                  <span key={s} className="row" style={{ gap: 6 }}>
                    <span style={{ width: 12, height: 12, borderRadius: 2, background: SPEED_COLOUR[s] }} />
                    {l}
                  </span>
                ))}
                {scan?.summary && (
                  <span className="muted">
                    {num(scan.summary.blocks)} blocks · {num(scan.summary.unreadable)} unreadable
                  </span>
                )}
              </div>
            </section>
            <section className="card pad col" style={{ flex: "2 1 300px", minWidth: 0, gap: 12 }}>
              <div>
                <h2>Temperature, last 24 h</h2>
                <div className="small muted" style={{ marginTop: 3 }}>
                  {tChart ? `Min ${tChart.min}°C · avg ${tChart.avg}°C · max ${tChart.max}°C` : "Trace records a reading every time this screen is opened."}
                </div>
              </div>
              <svg viewBox="0 0 300 160" role="img" aria-label="Temperature over the last 24 hours" style={{ width: "100%", height: "auto" }}>
                <rect x="0" y="0" width="300" height={limitY} fill="#FEF3E7" />
                <line x1="0" y1={limitY} x2="300" y2={limitY} stroke="#F4B27A" strokeDasharray="4 4" />
                <text x="296" y={Math.max(10, limitY - 6)} textAnchor="end" fontSize="10" fill="#9A3B06">
                  {limit}°C warning
                </text>
                <line x1="0" y1="75" x2="300" y2="75" stroke="#EEF0F3" />
                <line x1="0" y1="120" x2="300" y2="120" stroke="#EEF0F3" />
                {tChart && <polyline points={tChart.pts} fill="none" stroke="#2350D0" strokeWidth="2" strokeLinejoin="round" />}
                <text x="2" y="72" fontSize="10" fill="#5B6370">
                  35°
                </text>
                <text x="2" y="117" fontSize="10" fill="#5B6370">
                  20°
                </text>
              </svg>
            </section>
          </div>

          <section className="card scroll-x">
            <div className="row between" style={{ padding: "16px 20px 6px" }}>
              <h2>S.M.A.R.T. attributes</h2>
              <span className="small muted">
                {h.model} · firmware {h.firmware} · {h.protocol}
              </span>
            </div>
            <table className="t">
              <thead>
                <tr>
                  <th style={{ width: "7%" }}>ID</th>
                  <th style={{ width: "35%" }}>Attribute</th>
                  <th style={{ width: "10%" }}>Current</th>
                  <th style={{ width: "10%" }}>Worst</th>
                  <th style={{ width: "10%" }}>Threshold</th>
                  <th style={{ width: "14%" }}>Raw</th>
                  <th style={{ width: "14%" }}>Status</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((x, i) => (
                  <tr key={i} style={{ cursor: "default" }}>
                    <td className="mono muted">{x[0]}</td>
                    <td>{x[1]}</td>
                    <td className="num">{x[2]}</td>
                    <td className="num">{x[3]}</td>
                    <td className="num muted">{x[4]}</td>
                    <td className="mono">{x[5]}</td>
                    <td>
                      <span className={`chip ${x[6] ? "" : "del"}`}>{x[6] ? "OK" : "Watch"}</span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>
        </>
      )}
    </>
  );
}
