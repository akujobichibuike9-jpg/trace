import { useEffect, useMemo, useRef, useState } from "react";
import L from "leaflet";
import { api, openUrl, when } from "../api";
import { useApp } from "../App";
import { Header } from "../components";
import type { EvidenceItem } from "../types";

// Offline base map: Natural Earth land and country borders (public domain),
// shipped with the app. Street-level tiles are optional and only load when
// the user turns them on, because they come from the internet.

function colour(i: EvidenceItem) {
  if (i.state !== "live") return "#C2410C";
  if (i.app === "Photo GPS" || i.app === "Photos") return "#14171C";
  return "#2350D0";
}

function pin(i: EvidenceItem, selected: boolean) {
  const size = selected ? 22 : 16;
  const square = i.app === "Photo GPS" || i.app === "Photos";
  const ring = selected ? "0 0 0 3px #14171C" : "0 0 0 1px rgba(20,23,28,.25)";
  return L.divIcon({
    className: "",
    iconSize: [size, size],
    html: `<span style="display:block;width:${size}px;height:${size}px;border-radius:${square ? "4px" : "50%"};background:${colour(i)};border:3px solid #fff;box-sizing:border-box;box-shadow:${ring}"></span>`,
  });
}

export default function Locations() {
  const { current, toast } = useApp();
  const [points, setPoints] = useState<EvidenceItem[]>([]);
  const [sel, setSel] = useState<string | null>(null);
  const [range, setRange] = useState<[number, number]>([0, 100]);
  const [online, setOnline] = useState(false);
  const el = useRef<HTMLDivElement>(null);
  const map = useRef<L.Map | null>(null);
  const layer = useRef<L.LayerGroup | null>(null);
  const tiles = useRef<L.TileLayer | null>(null);

  useEffect(() => {
    api.caseLocations(current!.path).then(setPoints).catch((e) => toast(String(e)));
  }, [current, toast]);

  // Time window over the points (they arrive sorted by time).
  const visible = useMemo(() => {
    if (points.length === 0) return [];
    const a = Math.floor((range[0] / 100) * (points.length - 1));
    const b = Math.ceil((range[1] / 100) * (points.length - 1));
    return points.slice(a, b + 1);
  }, [points, range]);

  useEffect(() => {
    if (!el.current || map.current) return;
    const m = L.map(el.current, { zoomControl: true, attributionControl: true, worldCopyJump: true }).setView([20, 0], 2);
    map.current = m;
    m.attributionControl.setPrefix("Natural Earth");
    Promise.all([fetch("/map/land.json").then((r) => r.json()), fetch("/map/countries.json").then((r) => r.json())]).then(([land, countries]) => {
      L.geoJSON(land, { style: { color: "#d8d3c8", weight: 0.6, fillColor: "#f1efea", fillOpacity: 1 } }).addTo(m);
      L.geoJSON(countries, { style: { color: "#c9c3b6", weight: 0.8, fill: false } }).addTo(m);
    });
    layer.current = L.layerGroup().addTo(m);
    return () => {
      m.remove();
      map.current = null;
    };
  }, []);

  useEffect(() => {
    const m = map.current;
    if (!m) return;
    if (online && !tiles.current) {
      tiles.current = L.tileLayer("https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png", { maxZoom: 19, attribution: "© OpenStreetMap contributors" }).addTo(m);
    } else if (!online && tiles.current) {
      tiles.current.remove();
      tiles.current = null;
    }
  }, [online]);

  useEffect(() => {
    const m = map.current;
    const g = layer.current;
    if (!m || !g) return;
    g.clearLayers();
    const coords: L.LatLngExpression[] = [];
    visible.forEach((i) => {
      const [lat, lon] = [Number(i.fields?.latitude), Number(i.fields?.longitude)];
      coords.push([lat, lon]);
      const mk = L.marker([lat, lon], { icon: pin(i, i.id === sel), keyboard: true, title: `${when(i.timestamp)} ${i.title}` });
      mk.on("click", () => setSel(i.id));
      g.addLayer(mk);
    });
    if (coords.length && !sel) m.fitBounds(L.latLngBounds(coords).pad(0.3), { maxZoom: 15 });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [visible, sel]);

  const cur = points.find((p) => p.id === sel) ?? null;
  useEffect(() => {
    if (cur && map.current) map.current.panTo([Number(cur.fields?.latitude), Number(cur.fields?.longitude)]);
  }, [cur]);

  const first = visible[0]?.timestamp;
  const last = visible[visible.length - 1]?.timestamp;

  return (
    <>
      <Header crumb={`${current!.id} · ${points.length} location points`} title="Locations">
        <div className="row" style={{ gap: 8, fontSize: 13 }}>
          <span className="chip" style={{ background: "#fff", border: "1px solid var(--input)" }}>
            <span style={{ width: 10, height: 10, borderRadius: "50%", background: "#2350D0" }} /> Location history / shared
          </span>
          <span className="chip" style={{ background: "#fff", border: "1px solid var(--input)" }}>
            <span style={{ width: 10, height: 10, borderRadius: 2, background: "#14171C" }} /> Photo GPS
          </span>
          <span className="chip" style={{ background: "#fff", border: "1px solid var(--input)" }}>
            <span style={{ width: 10, height: 10, borderRadius: "50%", background: "#C2410C" }} /> From deleted data
          </span>
        </div>
      </Header>
      <div className="row" style={{ alignItems: "stretch", gap: 20 }}>
        <section className="card" style={{ flex: "999 1 480px", minWidth: 0, overflow: "hidden", display: "flex", flexDirection: "column" }}>
          <div ref={el} style={{ height: 460, width: "100%" }} aria-label="Map of recovered locations" />
          <div className="row" style={{ padding: "12px 20px", borderTop: "1px solid var(--divider)", gap: 14, fontSize: 13 }}>
            <span className="muted">Time window</span>
            <input type="range" min={0} max={100} value={range[0]} aria-label="Start of time window" onChange={(e) => setRange([Math.min(Number(e.target.value), range[1]), range[1]])} style={{ flex: 1, minWidth: 100, accentColor: "var(--accent)" }} />
            <input type="range" min={0} max={100} value={range[1]} aria-label="End of time window" onChange={(e) => setRange([range[0], Math.max(Number(e.target.value), range[0])])} style={{ flex: 1, minWidth: 100, accentColor: "var(--accent)" }} />
            <span style={{ fontWeight: 500 }}>
              {visible.length ? `${when(first)} – ${when(last)}` : "No points"}
            </span>
            <label className="check" style={{ fontSize: 13, minHeight: 0, marginLeft: "auto" }}>
              <input type="checkbox" checked={online} onChange={(e) => setOnline(e.target.checked)} />
              Street map (online)
            </label>
          </div>
        </section>
        <aside className="col" style={{ flex: "1 1 300px", maxWidth: 360, minWidth: 0, gap: 16 }}>
          {cur ? (
            <div className="card pad col" style={{ gap: 12, fontSize: 13 }}>
              <div className="row between">
                <h2>{cur.title}</h2>
                <span className={`chip ${cur.state === "live" ? "" : "del"}`}>{cur.state === "live" ? "Live" : "Deleted"}</span>
              </div>
              <dl className="kv">
                <div>
                  <dt>Time</dt>
                  <dd>{cur.timestamp ? new Date(cur.timestamp).toLocaleString() : "–"}</dd>
                </div>
                <div>
                  <dt>Source</dt>
                  <dd>{cur.app}</dd>
                </div>
                <div style={{ gridColumn: "span 2" }}>
                  <dt>Coordinates</dt>
                  <dd className="mono">
                    {Number(cur.fields?.latitude).toFixed(6)}, {Number(cur.fields?.longitude).toFixed(6)}
                  </dd>
                </div>
                <div style={{ gridColumn: "span 2" }}>
                  <dt>Recovered from</dt>
                  <dd className="mono" style={{ wordBreak: "break-all" }}>
                    {cur.provenance.path} · {cur.provenance.detail}
                  </dd>
                </div>
              </dl>
              <button className="btn small" style={{ alignSelf: "flex-start" }} onClick={() => openUrl(`https://www.openstreetmap.org/?mlat=${cur.fields?.latitude}&mlon=${cur.fields?.longitude}#map=17/${cur.fields?.latitude}/${cur.fields?.longitude}`)}>
                Open in OpenStreetMap
              </button>
            </div>
          ) : (
            <div className="card pad muted small">{points.length ? "Select a point on the map or in the list." : "No GPS data recovered in this case yet. Locations come from photo EXIF, shared locations in chats and phone location records."}</div>
          )}
          <div className="card" style={{ padding: "8px 0", fontSize: 13, maxHeight: 360, overflowY: "auto" }}>
            <div className="section-label" style={{ padding: "8px 20px", fontSize: 12 }}>
              Points ({visible.length})
            </div>
            {visible.map((p) => (
              <button
                key={p.id}
                onClick={() => setSel(p.id)}
                style={{ all: "unset", boxSizing: "border-box", cursor: "pointer", display: "flex", alignItems: "center", gap: 12, width: "100%", minHeight: 44, padding: "0 20px", background: p.id === sel ? "var(--accent-bg-2)" : undefined, boxShadow: p.id === sel ? "inset 3px 0 0 var(--accent)" : undefined }}
              >
                <span className="muted num" style={{ width: 70, flex: "none" }}>
                  {when(p.timestamp, false)}
                </span>
                <span className="grow" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                  {p.title}
                </span>
                <span style={{ width: 8, height: 8, borderRadius: "50%", background: colour(p), flex: "none" }} />
              </button>
            ))}
          </div>
        </aside>
      </div>
    </>
  );
}
