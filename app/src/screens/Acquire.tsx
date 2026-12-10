import { useEffect, useState } from "react";
import { api, bytes, pickFile, pickFolder, when } from "../api";
import { useApp } from "../App";
import { Bar, Header, Icon } from "../components";
import type { AndroidInfo, DriveInfo, JobSpec, Partition, Sources } from "../types";

type Src =
  | { type: "android"; serial: string; label: string }
  | { type: "ios"; udid: string; label: string; paired: boolean; encrypted: boolean }
  | { type: "backup"; folder: string; label: string; encrypted: boolean }
  | { type: "drive"; path: string; label: string; drive?: DriveInfo }
  | { type: "folder"; folder: string; label: string };

const GROUPS: Record<string, string[]> = {
  Photos: ["jpg", "png", "gif", "bmp", "tiff", "isobmff", "riff"],
  Videos: ["isobmff", "riff"],
  Audio: ["mp3", "riff", "isobmff"],
  Documents: ["pdf", "zip", "ole"],
  Archives: ["zip", "7z"],
  Databases: ["sqlite"],
};

export default function Acquire() {
  const { current, job } = useApp();
  const [sources, setSources] = useState<Sources | null>(null);
  const [src, setSrc] = useState<Src | null>(null);
  const load = () => api.listSources().then(setSources);
  useEffect(() => {
    load();
  }, []);

  const options: Src[] = [];
  sources?.android.filter((d) => d.state === "device").forEach((d) => options.push({ type: "android", serial: d.serial, label: d.model || d.serial }));
  sources?.ios.forEach((d) => options.push({ type: "ios", udid: d.udid, label: d.name || "iPhone", paired: d.paired, encrypted: d.backup_encrypted }));
  sources?.drives.forEach((d) => options.push({ type: "drive", path: d.path, label: `${d.model || d.path} (${bytes(d.size)})`, drive: d }));
  sources?.backups.forEach((b) => options.push({ type: "backup", folder: b.path, label: `${b.device_name} backup · ${when(b.last_backup)}`, encrypted: b.encrypted }));

  const key = (s: Src) => ("serial" in s ? s.serial : "udid" in s ? s.udid : "path" in s ? s.path : s.folder);

  return (
    <>
      <Header crumb={`${current!.id} · Acquire device`} title={src ? src.label : "Choose a source"}>
        <button className="btn small" onClick={load}>
          Refresh devices
        </button>
      </Header>
      <div className="row" style={{ alignItems: "flex-start", gap: 24 }}>
        <div className="col" style={{ flex: "3 1 460px", minWidth: 0, gap: 20 }}>
          <section className="col" style={{ gap: 10 }}>
            <h2>Source</h2>
            <div className="row" style={{ gap: 8 }}>
              {options.map((o) => (
                <button key={key(o)} className={`pill ${src && key(src) === key(o) ? "on" : ""}`} onClick={() => setSrc(o)}>
                  {o.type === "android" ? "Android · " : o.type === "ios" ? "iPhone · " : o.type === "drive" ? (o.drive?.bus === "SD" ? "SD · " : "Drive · ") : ""}
                  {o.label}
                </button>
              ))}
              <button
                className="pill"
                onClick={async () => {
                  const f = await pickFile("Open a disk image");
                  if (f) setSrc({ type: "drive", path: f, label: f.split(/[\\/]/).pop() || f });
                }}
              >
                Disk image…
              </button>
              <button
                className="pill"
                onClick={async () => {
                  const f = await pickFolder("Choose an iPhone backup folder");
                  if (f) setSrc({ type: "backup", folder: f, label: f.split(/[\\/]/).pop() || f, encrypted: true });
                }}
              >
                iPhone backup folder…
              </button>
              <button
                className="pill"
                onClick={async () => {
                  const f = await pickFolder("Choose an extracted phone folder");
                  if (f) setSrc({ type: "folder", folder: f, label: f.split(/[\\/]/).pop() || f });
                }}
              >
                Extracted folder…
              </button>
            </div>
            {sources && options.length === 0 && (
              <div className="small muted">No devices found yet. Connect a phone or card, then press Refresh devices.</div>
            )}
          </section>
          {src?.type === "android" && <AndroidPanel serial={src.serial} />}
          {src?.type === "ios" && <IosPanel udid={src.udid} paired={src.paired} encrypted={src.encrypted} onPaired={load} />}
          {src?.type === "backup" && <BackupPanel folder={src.folder} encrypted={src.encrypted} />}
          {src?.type === "drive" && <DrivePanel path={src.path} drive={src.drive} />}
          {src?.type === "folder" && <FolderPanel folder={src.folder} />}
          {!src && (
            <div className="card pad muted" style={{ lineHeight: 1.6 }}>
              Pick a phone, drive, memory card, disk image or iPhone backup above. Trace only ever reads from the source; recovered data and an
              audit log go into this case's folder.
            </div>
          )}
        </div>
        <JobPanel />
      </div>
      {job && !job.done && <div style={{ height: 1 }} />}
    </>
  );
}

function Choice({ on, title, tag, desc, disabled, onClick }: { on: boolean; title: string; tag?: string; desc: string; disabled?: boolean; onClick: () => void }) {
  return (
    <button className={`choice ${on ? "on" : ""}`} disabled={disabled} onClick={onClick}>
      <span className="radio" />
      <span className="col grow" style={{ gap: 3 }}>
        <span style={{ fontWeight: 600 }}>
          {title}
          {tag && <span style={{ marginLeft: 8, fontSize: 12, fontWeight: 500, color: "var(--accent-dark)" }}>{tag}</span>}
        </span>
        <span className="small muted" style={{ fontSize: 13, lineHeight: 1.45 }}>
          {desc}
        </span>
      </span>
    </button>
  );
}

function StartButton({ label, spec, disabled }: { label: string; spec: JobSpec; disabled?: boolean }) {
  const { runJob, job } = useApp();
  const busy = !!job && !job.done;
  return (
    <button className="btn primary" style={{ alignSelf: "flex-start" }} disabled={busy || disabled} onClick={() => runJob(label, spec)}>
      {busy ? "A job is running…" : label}
    </button>
  );
}

function AndroidPanel({ serial }: { serial: string }) {
  const [info, setInfo] = useState<AndroidInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [method, setMethod] = useState<"logical" | "full_file_system" | "partition">("logical");
  useEffect(() => {
    setInfo(null);
    setError(null);
    api.androidInfo(serial).then((i) => {
      setInfo(i);
      if (i.rooted) setMethod("full_file_system");
    }, (e) => setError(String(e)));
  }, [serial]);
  if (error) return <div className="card pad">{error}</div>;
  if (!info) return <div className="card pad muted">Reading phone details…</div>;
  return (
    <>
      <div className="card pad grid g4" style={{ fontSize: 13 }}>
        <div>
          <div className="muted">Android</div>
          <div style={{ marginTop: 4, fontWeight: 500 }}>
            {info.android_version} (API {info.sdk})
          </div>
        </div>
        <div>
          <div className="muted">Root</div>
          <div style={{ marginTop: 4, fontWeight: 500 }}>{info.rooted ? "Detected" : "Not rooted"}</div>
        </div>
        <div>
          <div className="muted">Storage</div>
          <div style={{ marginTop: 4, fontWeight: 500 }}>
            {bytes(info.storage_total)} · {bytes(info.storage_used)} used
          </div>
        </div>
        <div>
          <div className="muted">Encryption</div>
          <div style={{ marginTop: 4, fontWeight: 500 }}>{info.encryption === "file" ? "File-based" : info.encryption === "block" ? "Full-disk" : "–"}</div>
        </div>
      </div>
      <section className="col" style={{ gap: 10 }}>
        <h2>Extraction method</h2>
        <Choice on={method === "logical"} title="Logical (ADB)" desc="Shared storage, photos, downloads, app media and the phone's trash. Works on any unlocked phone with USB debugging." onClick={() => setMethod("logical")} />
        <Choice
          on={method === "full_file_system"}
          title="Full file system"
          tag={info.rooted ? "Recommended · root" : "Needs root"}
          disabled={!info.rooted}
          desc="Every app's private databases. Needed to recover deleted chats, messages and calls."
          onClick={() => setMethod("full_file_system")}
        />
        <Choice
          on={method === "partition"}
          title="Partition image"
          tag="Root"
          disabled={!info.rooted}
          desc="Bit-for-bit copy of the data partition, then a deep scan. On encrypted phones deleted files stay unreadable; best for older devices."
          onClick={() => setMethod("partition")}
        />
      </section>
      <StartButton label={`Extract ${info.manufacturer} ${info.model}`} spec={{ kind: "android", serial, method }} />
    </>
  );
}

function IosPanel({ udid, paired, encrypted, onPaired }: { udid: string; paired: boolean; encrypted: boolean; onPaired: () => void }) {
  const { toast } = useApp();
  const [pw, setPw] = useState("");
  if (!paired)
    return (
      <div className="card pad col">
        <div>This iPhone does not trust this computer yet. Unlock it, press the button, then tap <b>Trust</b> on the phone.</div>
        <button className="btn primary" style={{ alignSelf: "flex-start" }} onClick={() => api.iosPair(udid).then(onPaired, (e) => toast(String(e)))}>
          Ask iPhone to trust this computer
        </button>
      </div>
    );
  return (
    <>
      <div className="card pad col" style={{ gap: 10, lineHeight: 1.55 }}>
        <h2>Full backup over USB</h2>
        <div className="small muted" style={{ fontSize: 13 }}>
          Messages, WhatsApp, call history, contacts, notes, Safari, photos and their locations, including deleted records still inside the databases.
          {encrypted
            ? " This iPhone encrypts its backups, so enter its backup password to decrypt them."
            : " Backups from this iPhone are not encrypted. Encrypted backups also include call history, Health and saved passwords; you can turn that on in Finder or the Apple Devices app first."}
        </div>
        {encrypted && (
          <label className="col" style={{ gap: 6 }}>
            <span className="small muted">Backup password</span>
            <span className="field">
              <input type="password" value={pw} onChange={(e) => setPw(e.target.value)} />
            </span>
          </label>
        )}
      </div>
      <StartButton label="Back up and analyse iPhone" disabled={encrypted && !pw} spec={{ kind: "iphone", udid, password: encrypted ? pw : null }} />
    </>
  );
}

function BackupPanel({ folder, encrypted }: { folder: string; encrypted: boolean }) {
  const [pw, setPw] = useState("");
  return (
    <>
      <div className="card pad col" style={{ gap: 10 }}>
        <h2>Existing iPhone backup</h2>
        <div className="mono" style={{ color: "var(--text-2)", wordBreak: "break-all" }}>
          {folder}
        </div>
        <label className="col" style={{ gap: 6 }}>
          <span className="small muted">Backup password {encrypted ? "" : "(only if the backup is encrypted)"}</span>
          <span className="field">
            <input type="password" value={pw} onChange={(e) => setPw(e.target.value)} />
          </span>
        </label>
      </div>
      <StartButton label="Decrypt and analyse backup" spec={{ kind: "import_backup", folder, password: pw || null }} />
    </>
  );
}

function FolderPanel({ folder }: { folder: string }) {
  return (
    <>
      <div className="card pad col" style={{ gap: 8 }}>
        <h2>Analyse an extracted folder</h2>
        <div className="small muted" style={{ fontSize: 13 }}>
          Runs every app parser and the deleted-record engine over a folder of phone files (an unpacked extraction or a decrypted backup).
        </div>
        <div className="mono" style={{ color: "var(--text-2)", wordBreak: "break-all" }}>
          {folder}
        </div>
      </div>
      <StartButton label="Analyse folder" spec={{ kind: "analyze_folder", folder, name: folder.split(/[\\/]/).pop() || "Folder" }} />
    </>
  );
}

function DrivePanel({ path, drive }: { path: string; drive?: DriveInfo }) {
  const [parts, setParts] = useState<Partition[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [action, setAction] = useState<"recover" | "carve" | "image">("recover");
  const [groups, setGroups] = useState<string[]>(Object.keys(GROUPS));
  const [freeOnly, setFreeOnly] = useState(false);
  const [overwritten, setOverwritten] = useState(false);
  useEffect(() => {
    setParts(null);
    setError(null);
    api.describeSource(path).then(setParts, (e) => setError(String(e)));
  }, [path]);
  const supported = (parts ?? []).filter((p) => ["Ntfs", "ExFat", "Fat32", "Fat16", "Fat12"].includes(p.fs));
  useEffect(() => {
    if (parts && supported.length === 0) setAction("carve");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [parts]);
  const formats = groups.length === Object.keys(GROUPS).length ? [] : Array.from(new Set(groups.flatMap((g) => GROUPS[g])));
  const ssd = drive && drive.rotational === false && drive.bus !== "SD" && drive.bus !== "USB";

  return (
    <>
      <div className="card pad col" style={{ gap: 10, fontSize: 13 }}>
        <div className="row between">
          <h2>Volumes</h2>
          {drive && <span className="small muted">{drive.volumes.join(" ")}</span>}
        </div>
        {error && <div style={{ color: "var(--crit)" }}>{error}</div>}
        {!parts && !error && <div className="muted">Reading partition table…</div>}
        {parts && parts.length === 0 && <div className="muted">No partition table or known file system. Deep scan still works.</div>}
        {parts?.map((p) => (
          <div key={p.index} className="row between" style={{ borderTop: "1px solid var(--divider)", paddingTop: 8 }}>
            <span>
              #{p.index} · {p.fs === "Unknown" ? p.type_name : p.fs.replace("ExFat", "exFAT").replace("Ntfs", "NTFS").toUpperCase().replace("EXFAT", "exFAT")} {p.name}
            </span>
            <span className="muted num">{bytes(p.length)}</span>
          </div>
        ))}
        {ssd && <div className="banner watch small">SSD: Windows usually wipes deleted blocks (TRIM) soon after deletion, so recovery is often limited.</div>}
      </div>
      <section className="col" style={{ gap: 10 }}>
        <h2>What to do</h2>
        <Choice
          on={action === "recover"}
          title="Recover deleted files"
          tag={supported.length ? "Names and folders" : "No supported file system"}
          disabled={!supported.length}
          desc="Reads the file system's own records (NTFS, FAT32, exFAT) to bring files back with their original names, folders and dates."
          onClick={() => setAction("recover")}
        />
        <Choice on={action === "carve"} title="Deep scan" desc="Finds files by their structure anywhere on the source, even after a format. Names are lost; content is exact." onClick={() => setAction("carve")} />
        <Choice on={action === "image"} title="Image first" tag="Safest for failing drives" desc="Bit-for-bit, hashed copy into the case. Then run recovery on the image instead of the original." onClick={() => setAction("image")} />
      </section>
      {action === "recover" && (
        <label className="check">
          <input type="checkbox" checked={overwritten} onChange={(e) => setOverwritten(e.target.checked)} />
          Also copy files whose data has been overwritten (usually unusable)
        </label>
      )}
      {action === "carve" && (
        <div className="card pad col" style={{ gap: 8 }}>
          <div className="row" style={{ gap: 8 }}>
            {Object.keys(GROUPS).map((g) => (
              <button key={g} className={`pill ${groups.includes(g) ? "on" : ""}`} onClick={() => setGroups((v) => (v.includes(g) ? v.filter((x) => x !== g) : [...v, g]))}>
                {g}
              </button>
            ))}
          </div>
          {supported.length > 0 && (
            <label className="check">
              <input type="checkbox" checked={freeOnly} onChange={(e) => setFreeOnly(e.target.checked)} />
              Only scan free space of {supported[0].fs.replace("Ntfs", "NTFS").replace("ExFat", "exFAT").replace("Fat", "FAT")} partition #{supported[0].index} (faster, skips existing files)
            </label>
          )}
        </div>
      )}
      {action === "recover" && <StartButton label="Recover deleted files" spec={{ kind: "recover", source: path, partition: null, include_overwritten: overwritten }} />}
      {action === "carve" && (
        <StartButton label="Start deep scan" disabled={groups.length === 0} spec={{ kind: "carve", source: path, formats, free_space_partition: freeOnly && supported.length ? supported[0].index : null }} />
      )}
      {action === "image" && <StartButton label="Create hashed image" spec={{ kind: "image", source: path }} />}
    </>
  );
}

function JobPanel() {
  const { job, cancelJob, go } = useApp();
  const [started] = useState(() => Date.now());
  if (!job)
    return (
      <aside className="card pad col" style={{ flex: "2 1 320px", minWidth: 0, gap: 12 }}>
        <h2>Progress</h2>
        <div className="small muted" style={{ fontSize: 13, lineHeight: 1.55 }}>
          Nothing running. Every job is logged in the case's tamper-evident audit log, and every recovered file is hashed with SHA-256 and MD5.
        </div>
        <div className="row small muted" style={{ gap: 8 }}>
          <Icon name="shield" size={15} color="var(--accent)" /> Read-only: sources are never written to.
        </div>
      </aside>
    );
  const pct = job.total > 0 ? (job.position / job.total) * 100 : 0;
  const elapsed = (Date.now() - started) / 1000;
  const eta = pct > 2 && !job.done ? Math.max(0, (elapsed / pct) * (100 - pct)) : null;
  return (
    <aside className="card pad col" style={{ flex: "2 1 320px", minWidth: 0, gap: 16 }}>
      <div className="row between" style={{ alignItems: "baseline" }}>
        <h2>{job.title}</h2>
        <span className="small muted num">
          {job.done ? (job.done.ok ? (job.done.cancelled ? "Stopped" : "Done") : "Failed") : `${pct.toFixed(0)}%${eta != null ? ` · ~${Math.ceil(eta / 60)} min left` : ""}`}
        </span>
      </div>
      <Bar value={job.done?.ok ? 1 : job.position} total={job.done?.ok ? 1 : job.total} />
      <div className="row small" style={{ gap: 10 }}>
        <Icon name={job.done ? (job.done.ok ? "check" : "warn") : "clock"} color={job.done && !job.done.ok ? "var(--crit)" : "var(--accent)"} />
        <span>{job.done?.error ?? job.message}</span>
      </div>
      {job.done?.ok && job.done.summary && "items" in job.done.summary && (
        <div className="banner good small">
          {String(job.done.summary.items)} items · {String(job.done.summary.deleted)} deleted or recovered
        </div>
      )}
      <div className="log" aria-live="polite">
        {job.log.length === 0 && <div>waiting for output…</div>}
        {job.log.slice(-60).map((l, i) => (
          <div key={i} className={l.level === "warn" ? "warn" : ""}>
            {l.at} {l.text}
          </div>
        ))}
      </div>
      <div className="row">
        {!job.done && (
          <button className="btn" onClick={cancelJob}>
            Stop
          </button>
        )}
        <button className="btn primary" onClick={() => go("evidence")}>
          {job.done ? "View evidence" : "View evidence so far"}
        </button>
      </div>
    </aside>
  );
}
