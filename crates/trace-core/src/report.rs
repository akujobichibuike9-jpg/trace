//! Self-contained HTML case report. Prints cleanly to PDF from any browser.

use crate::case::{Case, Result};
use crate::evidence::{EvidenceItem, ItemKind, ItemState};
use std::collections::BTreeMap;
use std::fmt::Write;

pub struct ReportOptions {
    /// Include live (not deleted) items as well.
    pub include_live: bool,
    pub include_audit_log: bool,
    /// Only these item ids (a selection made in the app).
    pub only_ids: Option<Vec<String>>,
}

impl Default for ReportOptions {
    fn default() -> Self {
        Self {
            include_live: true,
            include_audit_log: true,
            only_ids: None,
        }
    }
}

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '&' => o.push_str("&amp;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

const CSS: &str = r#"
:root{--text:#14171c;--muted:#5d6470;--line:#e4e6ea;--chip:#f3f4f6;--accent:#1f6f5c;--crit:#b42318;--watch:#a15c07}
*{box-sizing:border-box}
body{font:13px/1.5 Inter,"Segoe UI",system-ui,sans-serif;color:var(--text);margin:0;padding:40px 48px;max-width:1200px}
h1{font-size:24px;margin:0 0 4px;letter-spacing:-.01em}
h2{font-size:15px;margin:36px 0 10px;padding-bottom:6px;border-bottom:1px solid var(--line)}
.muted{color:var(--muted)}
.meta{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:16px;margin:24px 0}
.meta div span{display:block;color:var(--muted);font-size:12px}
.stat{font-size:20px;font-weight:600}
table{border-collapse:collapse;width:100%}
th{text-align:left;font-weight:600;font-size:12px;color:var(--muted);border-bottom:1px solid var(--line);padding:6px 8px}
td{border-bottom:1px solid var(--line);padding:6px 8px;vertical-align:top}
td.num,th.num{text-align:right;font-variant-numeric:tabular-nums}
.mono{font-family:"JetBrains Mono",Consolas,monospace;font-size:11px;word-break:break-all}
.tag{display:inline-block;padding:1px 7px;border-radius:9px;font-size:11px;background:var(--chip)}
.tag.deleted,.tag.partial{background:#fdecea;color:var(--crit)}
.tag.carved{background:#fff4e0;color:var(--watch)}
.ok{color:var(--accent);font-weight:600}.bad{color:var(--crit);font-weight:600}
.body{display:block;margin-top:2px;color:var(--muted);word-break:break-word}
@media print{body{padding:0}h2{break-after:avoid}tr{break-inside:avoid}}
"#;

pub fn render_html(case: &Case, opts: &ReportOptions) -> Result<String> {
    let all = case.items()?;
    let only: Option<std::collections::HashSet<&str>> = opts
        .only_ids
        .as_ref()
        .map(|v| v.iter().map(String::as_str).collect());
    let mut items: Vec<&EvidenceItem> = all
        .iter()
        .filter(|i| opts.include_live || i.is_deleted())
        .filter(|i| only.as_ref().is_none_or(|s| s.contains(i.id.as_str())))
        .collect();
    items.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)));
    let audit = case.audit_entries()?;
    let chain = case.verify_log()?;

    let mut h = String::with_capacity(4096 + items.len() * 600);
    let _ = write!(
        h,
        "<!doctype html><html lang=en><head><meta charset=utf-8><title>{} · {}</title><style>{CSS}</style></head><body>",
        esc(&case.info.id),
        esc(&case.info.name)
    );
    let _ = write!(
        h,
        "<div class=muted>Trace forensic report · case {}</div><h1>{}</h1>",
        esc(&case.info.id),
        esc(&case.info.name)
    );
    let deleted = items.iter().filter(|i| i.is_deleted()).count();
    let _ = write!(
        h,
        "<div class=meta><div><span>Examiner</span>{}</div><div><span>Case opened</span>{}</div><div><span>Report generated</span>{}</div><div><span>Trace version</span>{}</div>\
         <div><span>Items in report</span><div class=stat>{}</div></div><div><span>Deleted or recovered</span><div class=stat>{}</div></div>\
         <div><span>Audit log</span><div class=stat>{}</div></div><div><span>Scope</span>{}</div></div>",
        esc(&case.info.examiner),
        case.info.created.format("%d %b %Y %H:%M UTC"),
        chrono::Utc::now().format("%d %b %Y %H:%M UTC"),
        esc(crate::VERSION),
        items.len(),
        deleted,
        match chain {
            Ok(n) => format!("<span class=ok>Intact</span> <span class=muted style=font-size:12px>({n} entries)</span>"),
            Err(at) => format!("<span class=bad>Broken at entry {at}</span>"),
        },
        if only.is_some() {
            "Selected items"
        } else if opts.include_live {
            "All items"
        } else {
            "Deleted and recovered items only"
        }
    );

    // Summary by app.
    let mut by_app: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for i in &items {
        let e = by_app.entry(i.app.as_str()).or_default();
        e.0 += 1;
        e.1 += i.is_deleted() as usize;
    }
    h.push_str("<h2>Summary</h2><table><tr><th>Source / app</th><th class=num>Items</th><th class=num>Deleted or recovered</th></tr>");
    for (app, (n, d)) in &by_app {
        let _ = write!(
            h,
            "<tr><td>{}</td><td class=num>{n}</td><td class=num>{d}</td></tr>",
            esc(app)
        );
    }
    h.push_str("</table>");

    let sources: Vec<String> = audit
        .iter()
        .filter_map(|e| {
            e.detail
                .get("source")
                .and_then(|v| v.as_str())
                .map(|s| format!("{} · {}", e.action, s))
        })
        .collect();
    if !sources.is_empty() {
        h.push_str("<h2>Sources examined</h2><table>");
        for s in sources {
            let _ = write!(h, "<tr><td>{}</td></tr>", esc(&s));
        }
        h.push_str("</table>");
    }

    let locs: Vec<&&EvidenceItem> = items.iter().filter(|i| i.coordinates().is_some()).collect();
    if !locs.is_empty() {
        h.push_str("<h2>Locations</h2><table><tr><th>Time</th><th>Source</th><th>Place</th><th class=num>Latitude, longitude</th></tr>");
        for i in locs {
            let (la, lo) = i.coordinates().unwrap();
            let _ = write!(
                h,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td class='num mono'>{la:.6}, {lo:.6}</td></tr>",
                ts(i),
                esc(&i.app),
                esc(i.fields.get("place").unwrap_or(&i.title))
            );
        }
        h.push_str("</table>");
    }

    let kinds = [
        ItemKind::Message,
        ItemKind::Call,
        ItemKind::Contact,
        ItemKind::WebVisit,
        ItemKind::Note,
        ItemKind::Location,
        ItemKind::File,
        ItemKind::Record,
    ];
    for k in kinds {
        let list: Vec<&&EvidenceItem> = items.iter().filter(|i| i.kind == k).collect();
        if list.is_empty() {
            continue;
        }
        let _ = write!(
            h,
            "<h2>{}s <span class=muted>({})</span></h2>",
            k.label(),
            list.len()
        );
        h.push_str("<table><tr><th style=width:130px>Time</th><th>Item</th><th style=width:90px>State</th><th>Found</th>");
        if k == ItemKind::File {
            h.push_str("<th style=width:220px>SHA-256 / MD5</th>");
        }
        h.push_str("</tr>");
        for i in list {
            let state = match i.state {
                ItemState::Live => "live",
                ItemState::Deleted => "deleted",
                ItemState::Carved => "carved",
                ItemState::Partial => "partial",
            };
            let mut item = format!(
                "<b>{}</b> <span class=muted>· {}</span>",
                esc(&i.title),
                esc(&i.app)
            );
            if !i.body.is_empty() && i.body != i.title {
                let b = if i.kind == ItemKind::Message {
                    format!("“{}”", i.body)
                } else {
                    i.body.clone()
                };
                let _ = write!(item, "<span class=body>{}</span>", esc(&b));
            }
            let extra: Vec<String> = i
                .fields
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "latitude" | "longitude"))
                .take(6)
                .map(|(k, v)| format!("{}: {}", esc(k), esc(v)))
                .collect();
            if !extra.is_empty() {
                let _ = write!(
                    item,
                    "<span class=body style=font-size:12px>{}</span>",
                    extra.join(" · ")
                );
            }
            let found = format!(
                "{}<span class=body style=font-size:12px>{}{}</span><span class='mono muted'>{}</span>",
                esc(&i.provenance.source),
                esc(&i.provenance.detail),
                if i.confidence < 100 { format!(" · confidence {}%", i.confidence) } else { String::new() },
                esc(i.provenance.path.as_deref().unwrap_or(""))
            );
            let _ = write!(h, "<tr><td>{}<div class='mono muted'>{}</div></td><td>{item}</td><td><span class='tag {state}'>{}</span></td><td>{found}</td>", ts(i), esc(&i.id), i.state.label());
            if k == ItemKind::File {
                match &i.file {
                    Some(f) => {
                        let _ = write!(
                            h,
                            "<td class=mono>{}<br><span class=muted>{}</span></td>",
                            f.digests.sha256, f.digests.md5
                        );
                    }
                    None => h.push_str("<td></td>"),
                }
            }
            h.push_str("</tr>");
        }
        h.push_str("</table>");
    }

    if opts.include_audit_log {
        h.push_str("<h2>Audit log</h2><table><tr><th class=num>#</th><th style=width:170px>Time (UTC)</th><th>Action</th><th>Detail</th><th style=width:150px>Hash</th></tr>");
        for e in &audit {
            let d = serde_json::to_string(&e.detail).unwrap_or_default();
            let d: String = d.chars().take(400).collect();
            let _ = write!(
                h,
                "<tr><td class=num>{}</td><td>{}</td><td>{}</td><td class=mono>{}</td><td class='mono muted'>{}…</td></tr>",
                e.seq,
                e.time.format("%Y-%m-%d %H:%M:%S"),
                esc(&e.action),
                esc(&d),
                &e.hash.get(..16).unwrap_or("")
            );
        }
        h.push_str("</table>");
    }
    h.push_str("<p class=muted style=margin-top:32px>Every file was hashed with SHA-256 and MD5 when it was recovered. The audit log is hash-chained: each entry includes the hash of the one before, so any change to it is detectable with <span class=mono>trace case verify</span>.</p></body></html>");
    Ok(h)
}

fn ts(i: &EvidenceItem) -> String {
    i.timestamp
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "–".into())
}
