import type { ReactNode } from "react";
import type { EvidenceItem, ItemState } from "./types";

// Inline stroke icons (no icon font, nothing fetched at runtime).
const paths: Record<string, ReactNode> = {
  logo: (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="M16 16l5 5M8 11h6M11 8v6" />
    </>
  ),
  cases: <path d="M3 7h18v12H3zM8 7V5h8v2" />,
  acquire: (
    <>
      <rect x="6" y="2" width="12" height="20" rx="3" />
      <path d="M11 18h2" />
    </>
  ),
  evidence: <path d="M4 6h16M4 12h16M4 18h10" />,
  map: <path d="M9 4 3 6v14l6-2 6 2 6-2V4l-6 2-6-2zM9 4v14M15 6v14" />,
  report: <path d="M6 3h9l3 3v15H6zM9 9h6M9 13h6M9 17h4" />,
  health: <path d="M3 12h4l2-5 4 10 2-5h6" />,
  plus: <path d="M12 5v14M5 12h14" />,
  check: <path d="M5 12l5 5 9-10" />,
  clock: (
    <>
      <circle cx="12" cy="12" r="8" />
      <path d="M12 8v4l3 2" />
    </>
  ),
  circle: <circle cx="12" cy="12" r="8" />,
  search: (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="M16 16l5 5" />
    </>
  ),
  drive: (
    <>
      <rect x="3" y="6" width="18" height="12" rx="2" />
      <path d="M7 14h.01M11 14h6" />
    </>
  ),
  card: <path d="M7 2h8l4 4v16H7zM10 6v3M13 6v3M16 7v2" />,
  warn: <path d="M12 3l10 18H2zM12 10v5M12 18v.5" />,
  folder: <path d="M3 6h7l2 2h9v11H3z" />,
  shield: <path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z" />,
  x: <path d="M6 6l12 12M18 6 6 18" />,
};

export function Icon({ name, size = 16, color = "currentColor", width = 2 }: { name: string; size?: number; color?: string; width?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke={color} strokeWidth={width} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" style={{ flex: "none" }}>
      {paths[name]}
    </svg>
  );
}

export function StateChip({ state }: { state: ItemState }) {
  const label = { live: "Live", deleted: "Deleted", carved: "Carved", partial: "Partial" }[state];
  return <span className={`chip ${state === "live" ? "" : "del"}`}>{label}</span>;
}

export function Bar({ value, total }: { value: number; total: number }) {
  const pct = total > 0 ? Math.min(100, (value / total) * 100) : 0;
  return (
    <div className="bar" role="progressbar" aria-valuenow={Math.round(pct)} aria-valuemin={0} aria-valuemax={100}>
      <div style={{ width: `${pct}%` }} />
    </div>
  );
}

export function Header({ crumb, title, children }: { crumb?: string; title: string; children?: ReactNode }) {
  return (
    <header className="row between" style={{ alignItems: "flex-end" }}>
      <div>
        {crumb && <div className="crumb">{crumb}</div>}
        <h1>{title}</h1>
      </div>
      {children}
    </header>
  );
}

export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="card empty">
      <div style={{ fontWeight: 600, color: "var(--text)", marginBottom: 6 }}>{title}</div>
      {children}
    </div>
  );
}

export function Modal({ title, children, onClose }: { title: string; children: ReactNode; onClose: () => void }) {
  return (
    <div className="modal-bg" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal" role="dialog" aria-modal="true" aria-label={title}>
        <div className="row between">
          <h2>{title}</h2>
          <button className="btn small" aria-label="Close" onClick={onClose}>
            <Icon name="x" />
          </button>
        </div>
        {children}
      </div>
    </div>
  );
}

/** Where an item came from, as one readable line. */
export function provenanceLine(i: EvidenceItem): string {
  return [i.provenance.path, i.provenance.detail].filter(Boolean).join(" · ");
}
