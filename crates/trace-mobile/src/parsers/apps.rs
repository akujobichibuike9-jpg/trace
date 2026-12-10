//! Parsers for specific apps: SMS/MMS, iMessage, calls, contacts,
//! WhatsApp (Android and iPhone), Chrome and Safari history, iPhone Photos
//! and Notes.

use super::{cocoa, unix_ms, Ctx, Db, R};
use std::collections::{HashMap, HashSet};
use trace_core::{ItemKind, ItemState};
use trace_sqlite::Value;

/// Returns true if a dedicated parser handled the database.
pub(crate) fn parse(ctx: &mut Ctx, db: &Db, name: &str) -> bool {
    match name {
        "mmssms.db" => android_sms(ctx, db),
        "calllog.db" => android_calls(ctx, db),
        "contacts2.db" => {
            android_contacts(ctx, db);
            if db.has("calls") {
                android_calls(ctx, db);
            }
        }
        "msgstore.db" => whatsapp_android(ctx, db),
        "sms.db" => ios_messages(ctx, db),
        "callhistory.storedata" => ios_calls(ctx, db),
        "addressbook.sqlitedb" => ios_contacts(ctx, db),
        "chatstorage.sqlite" => whatsapp_ios(ctx, db),
        "photos.sqlite" => ios_photos(ctx, db),
        "notestore.sqlite" => ios_notes(ctx, db),
        "history.db" if db.has("history_visits") => safari(ctx, db),
        "history" if db.has("urls") && db.has("visits") => chrome(ctx, db),
        _ => return false,
    }
    true
}

fn emit_all(ctx: &mut Ctx, items: Vec<trace_core::EvidenceItem>) {
    for i in items {
        ctx.emit(i);
    }
}

fn direction(out: bool) -> &'static str {
    if out {
        "outgoing"
    } else {
        "incoming"
    }
}

fn duration(secs: i64) -> String {
    if secs >= 60 {
        format!("{} min {} s", secs / 60, secs % 60)
    } else {
        format!("{secs} s")
    }
}

// ------------------------------------------------------------------ Android SMS / MMS

fn android_sms(ctx: &mut Ctx, db: &Db) {
    let mut items = vec![];
    if let Some(t) = db.table("sms") {
        for r in db.rows("sms") {
            let x = R { t, r: &r };
            let addr = x.s("address");
            let ty = x.i("type").unwrap_or(1);
            let out = matches!(ty, 2 | 4 | 5 | 6);
            let title = format!(
                "SMS {} {}",
                if out { "to" } else { "from" },
                if addr.is_empty() { "unknown" } else { &addr }
            );
            let it = ctx
                .row_item(db, &r, ItemKind::Message, "SMS", title)
                .body(x.s("body"))
                .at(unix_ms(x.i("date")))
                .field("number", addr)
                .field("direction", if ty == 3 { "draft" } else { direction(out) })
                .field("thread", x.s("thread_id"))
                .field("read", if x.i("read") == Some(1) { "yes" } else { "" });
            items.push(it);
        }
    }
    // MMS: text parts joined to their message header and addresses.
    if let (Some(pt), Some(part_t)) = (db.table("pdu"), db.table("part")) {
        let mut pdus: HashMap<i64, (Option<i64>, i64, String)> = HashMap::new();
        for r in db.rows("pdu") {
            let x = R { t: pt, r: &r };
            if let Some(id) = x.id() {
                pdus.entry(id).or_insert((
                    x.i("date"),
                    x.i("msg_box").unwrap_or(1),
                    x.s("thread_id"),
                ));
            }
        }
        let mut addrs: HashMap<i64, String> = HashMap::new();
        if let Some(at) = db.table("addr") {
            for r in db.rows("addr") {
                let x = R { t: at, r: &r };
                let a = x.s("address");
                if a.is_empty() || a.contains("insert-address-token") {
                    continue;
                }
                if let Some(m) = x.i("msg_id") {
                    addrs.entry(m).or_insert(a);
                }
            }
        }
        for r in db.rows("part") {
            let x = R { t: part_t, r: &r };
            let text = x.s("text");
            if text.is_empty() || !x.s("ct").starts_with("text/") {
                continue;
            }
            let mid = x.i("mid").unwrap_or(-1);
            let (date, boxn, thread) = pdus.get(&mid).cloned().unwrap_or((None, 1, String::new()));
            let out = boxn == 2 || boxn == 4;
            let who = addrs.get(&mid).cloned().unwrap_or_else(|| "unknown".into());
            let it = ctx
                .row_item(
                    db,
                    &r,
                    ItemKind::Message,
                    "MMS",
                    format!("MMS {} {who}", if out { "to" } else { "from" }),
                )
                .body(text)
                .at(date.and_then(|d| trace_core::time::from_unix_auto(d)))
                .field("number", who)
                .field("direction", direction(out))
                .field("thread", thread);
            items.push(it);
        }
    }
    emit_all(ctx, items);
}

fn call_dir(ty: i64) -> &'static str {
    match ty {
        1 => "Incoming",
        2 => "Outgoing",
        3 => "Missed",
        4 => "Voicemail",
        5 => "Rejected",
        6 => "Blocked",
        7 => "Answered elsewhere",
        _ => "Call",
    }
}

fn android_calls(ctx: &mut Ctx, db: &Db) {
    let Some(t) = db.table("calls") else { return };
    let mut items = vec![];
    for r in db.rows("calls") {
        let x = R { t, r: &r };
        let num = x.s("number");
        let name = x.s("name");
        let who = if !name.is_empty() {
            name.clone()
        } else if num.is_empty() {
            "private number".into()
        } else {
            num.clone()
        };
        let ty = x.i("type").unwrap_or(0);
        let it = ctx
            .row_item(
                db,
                &r,
                ItemKind::Call,
                "Calls",
                format!("{} call · {who}", call_dir(ty)),
            )
            .at(unix_ms(x.i("date")))
            .field("number", num)
            .field("name", name)
            .field(
                "duration",
                x.i("duration").map(duration).unwrap_or_default(),
            )
            .field("location", x.s("geocoded_location"));
        items.push(it);
    }
    emit_all(ctx, items);
}

fn android_contacts(ctx: &mut Ctx, db: &Db) {
    let (Some(rt), Some(dt)) = (db.table("raw_contacts"), db.table("data")) else {
        return;
    };
    let mut mimes: HashMap<i64, String> = HashMap::new();
    if let Some(mt) = db.table("mimetypes") {
        for r in db.rows("mimetypes") {
            let x = R { t: mt, r: &r };
            if let Some(id) = x.id() {
                mimes.insert(id, x.s("mimetype"));
            }
        }
    }
    let mut details: HashMap<i64, (Vec<String>, Vec<String>, String)> = HashMap::new();
    let mut deleted_details = vec![];
    for r in db.rows("data") {
        let x = R { t: dt, r: &r };
        let mime = x
            .i("mimetype_id")
            .and_then(|m| mimes.get(&m).cloned())
            .unwrap_or_else(|| x.s("mimetype"));
        let v = x.s("data1");
        if v.is_empty() {
            continue;
        }
        let rc = x.i("raw_contact_id").unwrap_or(-1);
        let e = details.entry(rc).or_default();
        match mime.as_str() {
            "vnd.android.cursor.item/phone_v2" => e.0.push(v.clone()),
            "vnd.android.cursor.item/email_v2" => e.1.push(v.clone()),
            "vnd.android.cursor.item/name" => e.2 = v.clone(),
            _ => continue,
        }
        if !r.is_live() && mime != "vnd.android.cursor.item/name" {
            deleted_details.push((r.clone(), rc, mime, v));
        }
    }
    let mut items = vec![];
    let mut names: HashMap<i64, String> = HashMap::new();
    for r in db.rows("raw_contacts") {
        let x = R { t: rt, r: &r };
        let id = x.id().unwrap_or(-1);
        let d = details.get(&id).cloned().unwrap_or_default();
        let name = [x.s("display_name"), d.2.clone()]
            .into_iter()
            .find(|s| !s.is_empty())
            .or_else(|| d.0.first().cloned())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        names.insert(id, name.clone());
        let mut it = ctx
            .row_item(db, &r, ItemKind::Contact, "Contacts", name)
            .body(d.0.join(", "))
            .field("phone", d.0.join(", "))
            .field("email", d.1.join(", "))
            .field("account", x.s("account_name"));
        if x.i("deleted") == Some(1) && it.state == ItemState::Live {
            it.state = ItemState::Deleted;
            it = it.field("status", "deleted on the phone, waiting to sync");
        }
        items.push(it);
    }
    for (r, rc, mime, v) in deleted_details {
        let who = names
            .get(&rc)
            .cloned()
            .unwrap_or_else(|| "unknown contact".into());
        let kind = if mime.contains("phone") {
            "phone number"
        } else {
            "email"
        };
        items.push(
            ctx.row_item(
                db,
                &r,
                ItemKind::Contact,
                "Contacts",
                format!("Deleted {kind} · {who}"),
            )
            .body(v.clone())
            .field(kind, v),
        );
    }
    emit_all(ctx, items);
}

// ------------------------------------------------------------------ iPhone Messages

/// Text of an iMessage stored only in `attributedBody` (typedstream).
pub(crate) fn attributed_text(b: &[u8]) -> Option<String> {
    let i = b.windows(8).position(|w| w == b"NSString")? + 8;
    let j = i + b.get(i..i + 8)?.iter().position(|&c| c == b'+')? + 1;
    let (len, start) = match *b.get(j)? {
        0x81 => (
            u16::from_le_bytes([*b.get(j + 1)?, *b.get(j + 2)?]) as usize,
            j + 3,
        ),
        0x82 => (
            u32::from_le_bytes([*b.get(j + 1)?, *b.get(j + 2)?, *b.get(j + 3)?, 0]) as usize,
            j + 4,
        ),
        n => (n as usize, j + 1),
    };
    String::from_utf8(b.get(start..start + len)?.to_vec()).ok()
}

fn ios_messages(ctx: &mut Ctx, db: &Db) {
    let Some(mt) = db.table("message") else {
        return;
    };
    let mut handles: HashMap<i64, String> = HashMap::new();
    if let Some(ht) = db.table("handle") {
        for r in db.rows("handle") {
            let x = R { t: ht, r: &r };
            if let Some(id) = x.id() {
                handles.entry(id).or_insert(x.s("id"));
            }
        }
    }
    let mut chat_names: HashMap<i64, String> = HashMap::new();
    if let Some(ct) = db.table("chat") {
        for r in db.rows("chat") {
            let x = R { t: ct, r: &r };
            if let Some(id) = x.id() {
                let n = [x.s("display_name"), x.s("chat_identifier")]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or_default();
                chat_names.entry(id).or_insert(n);
            }
        }
    }
    let mut msg_chat: HashMap<i64, i64> = HashMap::new();
    if let Some(jt) = db.table("chat_message_join") {
        for r in db.rows("chat_message_join") {
            let x = R { t: jt, r: &r };
            if let (Some(c), Some(m)) = (x.i("chat_id"), x.i("message_id")) {
                msg_chat.entry(m).or_insert(c);
            }
        }
    }
    // iOS 16+: "Recently Deleted" messages.
    let mut recently_deleted: HashSet<i64> = HashSet::new();
    if let Some(rt) = db.table("chat_recoverable_message_join") {
        for r in db.db.live_rows("chat_recoverable_message_join") {
            if let Some(m) = (R { t: rt, r: &r }).i("message_id") {
                recently_deleted.insert(m);
            }
        }
    }
    let mut items = vec![];
    for r in db.rows("message") {
        let x = R { t: mt, r: &r };
        let mut text = x.s("text");
        if text.is_empty() {
            if let Some(Value::Blob(b)) = x.v("attributedBody") {
                text = attributed_text(b).unwrap_or_default();
            }
        }
        let id = x.id().unwrap_or(-1);
        let who = x
            .i("handle_id")
            .and_then(|h| handles.get(&h).cloned())
            .filter(|s| !s.is_empty());
        let chat = msg_chat
            .get(&id)
            .and_then(|c| chat_names.get(c))
            .cloned()
            .unwrap_or_default();
        let who = who.unwrap_or_else(|| {
            if chat.is_empty() {
                "unknown".into()
            } else {
                chat.clone()
            }
        });
        let out = x.i("is_from_me") == Some(1);
        let service = x.s("service");
        let app = if service.eq_ignore_ascii_case("iMessage") {
            "iMessage"
        } else {
            "SMS"
        };
        if text.is_empty() && x.i("cache_has_attachments") != Some(1) {
            continue;
        }
        let body = if text.is_empty() {
            "[attachment]".to_string()
        } else {
            text
        };
        let mut it = ctx
            .row_item(
                db,
                &r,
                ItemKind::Message,
                app,
                format!("{app} {} {who}", if out { "to" } else { "from" }),
            )
            .body(body)
            .at(cocoa(x.f("date")))
            .field("number", who)
            .field("chat", chat)
            .field("direction", direction(out))
            .field(
                "read",
                cocoa(x.f("date_read"))
                    .map(|d| d.to_rfc3339())
                    .unwrap_or_default(),
            );
        if recently_deleted.contains(&id) && it.state == ItemState::Live {
            it.state = ItemState::Deleted;
            it = it.field("status", "in Recently Deleted");
        }
        items.push(it);
    }
    emit_all(ctx, items);
}

fn ios_calls(ctx: &mut Ctx, db: &Db) {
    let Some(t) = db.table("ZCALLRECORD") else {
        return;
    };
    let mut items = vec![];
    for r in db.rows("ZCALLRECORD") {
        let x = R { t, r: &r };
        let addr = x.s("ZADDRESS");
        let name = x.s("ZNAME");
        let provider = x.s("ZSERVICE_PROVIDER").to_lowercase();
        let ty = x.i("ZCALLTYPE").unwrap_or(1);
        let app = if provider.contains("whatsapp") {
            "WhatsApp"
        } else if provider.contains("facetime") || ty == 8 || ty == 16 {
            "FaceTime"
        } else {
            "Calls"
        };
        let dir = if x.i("ZORIGINATED") == Some(1) {
            "Outgoing"
        } else if x.i("ZANSWERED") == Some(1) {
            "Incoming"
        } else {
            "Missed"
        };
        let who = [name.clone(), addr.clone()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".into());
        let it = ctx
            .row_item(
                db,
                &r,
                ItemKind::Call,
                app,
                format!(
                    "{dir} {} · {who}",
                    if ty == 8 { "video call" } else { "call" }
                ),
            )
            .at(cocoa(x.f("ZDATE")))
            .field("number", addr)
            .field("name", name)
            .field(
                "duration",
                x.f("ZDURATION")
                    .map(|d| duration(d.round() as i64))
                    .unwrap_or_default(),
            )
            .field("service", x.s("ZSERVICE_PROVIDER"));
        items.push(it);
    }
    emit_all(ctx, items);
}

fn ios_contacts(ctx: &mut Ctx, db: &Db) {
    let Some(pt) = db.table("ABPerson") else {
        return;
    };
    let mut vals: HashMap<i64, (Vec<String>, Vec<String>)> = HashMap::new();
    if let Some(mt) = db.table("ABMultiValue") {
        for r in db.rows("ABMultiValue") {
            let x = R { t: mt, r: &r };
            let (Some(rec), v) = (x.i("record_id"), x.s("value")) else {
                continue;
            };
            if v.is_empty() {
                continue;
            }
            let e = vals.entry(rec).or_default();
            match x.i("property") {
                Some(3) => e.0.push(v),
                Some(4) => e.1.push(v),
                _ => {}
            }
        }
    }
    let mut items = vec![];
    for r in db.rows("ABPerson") {
        let x = R { t: pt, r: &r };
        let id = x.id().unwrap_or(-1);
        let name = format!("{} {}", x.s("First"), x.s("Last"))
            .trim()
            .to_string();
        let name = if name.is_empty() {
            x.s("Organization")
        } else {
            name
        };
        let (phones, emails) = vals.get(&id).cloned().unwrap_or_default();
        let title = if !name.is_empty() {
            name
        } else if let Some(p) = phones.first() {
            p.clone()
        } else {
            continue;
        };
        items.push(
            ctx.row_item(db, &r, ItemKind::Contact, "Contacts", title)
                .body(phones.join(", "))
                .field("phone", phones.join(", "))
                .field("email", emails.join(", "))
                .field("organization", x.s("Organization")),
        );
    }
    emit_all(ctx, items);
}

// ------------------------------------------------------------------ WhatsApp

fn wa_type(t: i64) -> &'static str {
    match t {
        1 => "[Photo]",
        2 => "[Voice message]",
        3 => "[Video]",
        4 => "[Contact]",
        5 => "[Location]",
        9 => "[Document]",
        13 => "[GIF]",
        15 => "[Deleted for everyone]",
        16 => "[Live location]",
        20 => "[Sticker]",
        _ => "",
    }
}

fn wa_number(jid: &str) -> String {
    jid.split('@').next().unwrap_or("").to_string()
}

fn whatsapp_android(ctx: &mut Ctx, db: &Db) {
    // Contact names from wa.db next to msgstore.db.
    let mut names: HashMap<String, String> = HashMap::new();
    if let Some(dir) = db.path.parent() {
        if let Ok(wa) = trace_sqlite::Database::open(&dir.join("wa.db")) {
            if let Some(t) = wa.table("wa_contacts") {
                for r in wa.live_rows("wa_contacts") {
                    let x = R { t, r: &r };
                    let n = [x.s("display_name"), x.s("wa_name")]
                        .into_iter()
                        .find(|s| !s.is_empty())
                        .unwrap_or_default();
                    if !n.is_empty() {
                        names.insert(x.s("jid"), n);
                    }
                }
            }
        }
    }
    let pretty = |jid: &str, names: &HashMap<String, String>| -> String {
        names.get(jid).cloned().unwrap_or_else(|| {
            let n = wa_number(jid);
            if jid.ends_with("@g.us") {
                "group".into()
            } else if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() {
                format!("+{n}")
            } else {
                n
            }
        })
    };
    let mut items = vec![];
    if let (Some(mt), true) = (db.table("message"), db.has("chat")) {
        // Current schema (2021+).
        let mut jids: HashMap<i64, String> = HashMap::new();
        if let Some(jt) = db.table("jid") {
            for r in db.rows("jid") {
                let x = R { t: jt, r: &r };
                if let Some(id) = x.id() {
                    jids.entry(id).or_insert(x.s("raw_string"));
                }
            }
        }
        let mut chats: HashMap<i64, String> = HashMap::new();
        let ct = db.table("chat").unwrap();
        for r in db.rows("chat") {
            let x = R { t: ct, r: &r };
            let Some(id) = x.id() else { continue };
            let jid = x
                .i("jid_row_id")
                .and_then(|j| jids.get(&j).cloned())
                .unwrap_or_default();
            let subject = x.s("subject");
            chats.entry(id).or_insert(if subject.is_empty() {
                pretty(&jid, &names)
            } else {
                subject
            });
        }
        let mut locs: HashMap<i64, (f64, f64, String)> = HashMap::new();
        if let Some(lt) = db.table("message_location") {
            for r in db.rows("message_location") {
                let x = R { t: lt, r: &r };
                if let (Some(m), Some(la), Some(lo)) =
                    (x.i("message_row_id"), x.f("latitude"), x.f("longitude"))
                {
                    let place = [x.s("place_name"), x.s("place_address")]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ");
                    locs.entry(m).or_insert((la, lo, place));
                }
            }
        }
        let mut captions: HashMap<i64, (String, String)> = HashMap::new();
        if let Some(mm) = db.table("message_media") {
            for r in db.rows("message_media") {
                let x = R { t: mm, r: &r };
                if let Some(m) = x.i("message_row_id") {
                    captions
                        .entry(m)
                        .or_insert((x.s("media_caption"), x.s("file_path")));
                }
            }
        }
        for r in db.rows("message") {
            let x = R { t: mt, r: &r };
            let id = x.id().unwrap_or(-1);
            let chat = x
                .i("chat_row_id")
                .and_then(|c| chats.get(&c).cloned())
                .unwrap_or_else(|| "unknown chat".into());
            let out = x.i("from_me") == Some(1);
            let ty = x.i("message_type").unwrap_or(0);
            if ty == 7 {
                continue; // system message
            }
            let (cap, file) = captions.get(&id).cloned().unwrap_or_default();
            let text = x.s("text_data");
            let body = match (text.is_empty(), cap.is_empty()) {
                (false, _) => text,
                (true, false) => format!("{} {cap}", wa_type(ty)).trim().to_string(),
                _ => wa_type(ty).to_string(),
            };
            if body.is_empty() {
                continue;
            }
            let sender = x
                .i("sender_jid_row_id")
                .and_then(|j| jids.get(&j))
                .map(|j| pretty(j, &names))
                .unwrap_or_default();
            let ts = unix_ms(x.i("timestamp"));
            let it = ctx
                .row_item(
                    db,
                    &r,
                    ItemKind::Message,
                    "WhatsApp",
                    format!("WhatsApp {} {chat}", if out { "to" } else { "from" }),
                )
                .body(body)
                .at(ts)
                .field("chat", chat.clone())
                .field("sender", if out { String::new() } else { sender })
                .field("direction", direction(out))
                .field("media", file);
            items.push(it);
            if let Some((la, lo, place)) = locs.get(&id) {
                items.push(
                    ctx.row_item(
                        db,
                        &r,
                        ItemKind::Location,
                        "WhatsApp",
                        format!(
                            "Shared location · {}",
                            if place.is_empty() {
                                chat.clone()
                            } else {
                                place.clone()
                            }
                        ),
                    )
                    .at(ts)
                    .field("latitude", la.to_string())
                    .field("longitude", lo.to_string())
                    .field("place", place.clone())
                    .field("chat", chat.clone()),
                );
            }
        }
        if let Some(ct) = db.table("call_log") {
            for r in db.rows("call_log") {
                let x = R { t: ct, r: &r };
                let who = x
                    .i("jid_row_id")
                    .and_then(|j| jids.get(&j))
                    .map(|j| pretty(j, &names))
                    .unwrap_or_else(|| "unknown".into());
                let out = x.i("from_me") == Some(1);
                let video = x.i("video_call") == Some(1);
                let dur = x.i("duration").unwrap_or(0);
                let dir = if out {
                    "Outgoing"
                } else if dur > 0 {
                    "Incoming"
                } else {
                    "Missed"
                };
                items.push(
                    ctx.row_item(
                        db,
                        &r,
                        ItemKind::Call,
                        "WhatsApp",
                        format!(
                            "{dir} WhatsApp {} · {who}",
                            if video { "video call" } else { "call" }
                        ),
                    )
                    .at(unix_ms(x.i("timestamp")))
                    .field("duration", duration(dur))
                    .field("contact", who),
                );
            }
        }
    } else if let Some(mt) = db.table("messages") {
        // Legacy schema.
        for r in db.rows("messages") {
            let x = R { t: mt, r: &r };
            let jid = x.s("key_remote_jid");
            if jid.is_empty() || jid == "-1" || jid.starts_with("status@") {
                continue;
            }
            let chat = pretty(&jid, &names);
            let out = x.i("key_from_me") == Some(1);
            let ty = x.i("media_wa_type").unwrap_or(0);
            let text = x.s("data");
            let cap = x.s("media_caption");
            let body = if !text.is_empty() {
                text
            } else {
                format!("{} {cap}", wa_type(ty)).trim().to_string()
            };
            if body.is_empty() {
                continue;
            }
            let ts = unix_ms(x.i("timestamp"));
            items.push(
                ctx.row_item(
                    db,
                    &r,
                    ItemKind::Message,
                    "WhatsApp",
                    format!("WhatsApp {} {chat}", if out { "to" } else { "from" }),
                )
                .body(body)
                .at(ts)
                .field("chat", chat.clone())
                .field("direction", direction(out)),
            );
            if let (Some(la), Some(lo)) = (x.f("latitude"), x.f("longitude")) {
                if la != 0.0 || lo != 0.0 {
                    items.push(
                        ctx.row_item(
                            db,
                            &r,
                            ItemKind::Location,
                            "WhatsApp",
                            format!("Shared location · {chat}"),
                        )
                        .at(ts)
                        .field("latitude", la.to_string())
                        .field("longitude", lo.to_string())
                        .field("chat", chat),
                    );
                }
            }
        }
    }
    emit_all(ctx, items);
}

fn whatsapp_ios(ctx: &mut Ctx, db: &Db) {
    let Some(mt) = db.table("ZWAMESSAGE") else {
        return;
    };
    let mut sessions: HashMap<i64, String> = HashMap::new();
    if let Some(st) = db.table("ZWACHATSESSION") {
        for r in db.rows("ZWACHATSESSION") {
            let x = R { t: st, r: &r };
            if let Some(id) = x.id() {
                let n = [x.s("ZPARTNERNAME"), wa_number(&x.s("ZCONTACTJID"))]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or_default();
                sessions.entry(id).or_insert(n);
            }
        }
    }
    let mut media: HashMap<i64, (Option<f64>, Option<f64>, String, String)> = HashMap::new();
    if let Some(it) = db.table("ZWAMEDIAITEM") {
        for r in db.rows("ZWAMEDIAITEM") {
            let x = R { t: it, r: &r };
            if let Some(id) = x.id() {
                media.entry(id).or_insert((
                    x.f("ZLATITUDE"),
                    x.f("ZLONGITUDE"),
                    x.s("ZTITLE"),
                    x.s("ZMEDIALOCALPATH"),
                ));
            }
        }
    }
    let mut items = vec![];
    for r in db.rows("ZWAMESSAGE") {
        let x = R { t: mt, r: &r };
        let chat = x
            .i("ZCHATSESSION")
            .and_then(|c| sessions.get(&c).cloned())
            .unwrap_or_else(|| "unknown chat".into());
        let out = x.i("ZISFROMME") == Some(1);
        let ty = x.i("ZMESSAGETYPE").unwrap_or(0);
        let m = x.i("ZMEDIAITEM").and_then(|i| media.get(&i).cloned());
        let ios_type = match ty {
            1 => "[Photo]",
            2 => "[Video]",
            3 => "[Voice message]",
            4 => "[Contact]",
            5 => "[Location]",
            8 => "[Document]",
            15 => "[Sticker]",
            _ => "",
        };
        let text = x.s("ZTEXT");
        let body = if !text.is_empty() {
            text
        } else {
            format!(
                "{ios_type} {}",
                m.as_ref().map(|m| m.2.clone()).unwrap_or_default()
            )
            .trim()
            .to_string()
        };
        if body.is_empty() {
            continue;
        }
        let ts = cocoa(x.f("ZMESSAGEDATE"));
        items.push(
            ctx.row_item(
                db,
                &r,
                ItemKind::Message,
                "WhatsApp",
                format!("WhatsApp {} {chat}", if out { "to" } else { "from" }),
            )
            .body(body)
            .at(ts)
            .field("chat", chat.clone())
            .field("sender", if out { String::new() } else { x.s("ZPUSHNAME") })
            .field("direction", direction(out))
            .field("media", m.as_ref().map(|m| m.3.clone()).unwrap_or_default()),
        );
        if let Some((Some(la), Some(lo), place, _)) = m {
            if ty == 5 && (la != 0.0 || lo != 0.0) {
                items.push(
                    ctx.row_item(
                        db,
                        &r,
                        ItemKind::Location,
                        "WhatsApp",
                        format!(
                            "Shared location · {}",
                            if place.is_empty() {
                                chat.clone()
                            } else {
                                place.clone()
                            }
                        ),
                    )
                    .at(ts)
                    .field("latitude", la.to_string())
                    .field("longitude", lo.to_string())
                    .field("place", place)
                    .field("chat", chat),
                );
            }
        }
    }
    emit_all(ctx, items);
}

// ------------------------------------------------------------------ browsers

fn chrome(ctx: &mut Ctx, db: &Db) {
    let Some(ut) = db.table("urls") else { return };
    let mut urls: HashMap<i64, (String, String)> = HashMap::new();
    let mut items = vec![];
    for r in db.rows("urls") {
        let x = R { t: ut, r: &r };
        let Some(id) = x.id() else { continue };
        urls.entry(id).or_insert((x.s("url"), x.s("title")));
        if !r.is_live() {
            let (u, t) = (x.s("url"), x.s("title"));
            items.push(
                ctx.row_item(
                    db,
                    &r,
                    ItemKind::WebVisit,
                    "Chrome",
                    if t.is_empty() { u.clone() } else { t },
                )
                .body(u.clone())
                .at(x
                    .i("last_visit_time")
                    .and_then(trace_core::time::from_webkit))
                .field("url", u)
                .field("visits", x.s("visit_count")),
            );
        }
    }
    let vt = db.table("visits").unwrap();
    for r in db.rows("visits") {
        let x = R { t: vt, r: &r };
        let (u, t) = x
            .i("url")
            .and_then(|i| urls.get(&i).cloned())
            .unwrap_or_default();
        if u.is_empty() {
            continue;
        }
        items.push(
            ctx.row_item(
                db,
                &r,
                ItemKind::WebVisit,
                "Chrome",
                if t.is_empty() { u.clone() } else { t },
            )
            .body(u.clone())
            .at(x.i("visit_time").and_then(trace_core::time::from_webkit))
            .field("url", u),
        );
    }
    emit_all(ctx, items);
}

fn safari(ctx: &mut Ctx, db: &Db) {
    let Some(it) = db.table("history_items") else {
        return;
    };
    let mut urls: HashMap<i64, String> = HashMap::new();
    let mut items = vec![];
    for r in db.rows("history_items") {
        let x = R { t: it, r: &r };
        let Some(id) = x.id() else { continue };
        urls.entry(id).or_insert(x.s("url"));
        if !r.is_live() {
            let u = x.s("url");
            items.push(
                ctx.row_item(db, &r, ItemKind::WebVisit, "Safari", u.clone())
                    .body(u.clone())
                    .field("url", u)
                    .field("visits", x.s("visit_count")),
            );
        }
    }
    let vt = db.table("history_visits").unwrap();
    for r in db.rows("history_visits") {
        let x = R { t: vt, r: &r };
        let u = x
            .i("history_item")
            .and_then(|i| urls.get(&i).cloned())
            .unwrap_or_default();
        let title = x.s("title");
        if u.is_empty() && title.is_empty() {
            continue;
        }
        items.push(
            ctx.row_item(
                db,
                &r,
                ItemKind::WebVisit,
                "Safari",
                if title.is_empty() { u.clone() } else { title },
            )
            .body(u.clone())
            .at(cocoa(x.f("visit_time")))
            .field("url", u),
        );
    }
    emit_all(ctx, items);
}

// ------------------------------------------------------------------ iPhone Photos and Notes

fn ios_photos(ctx: &mut Ctx, db: &Db) {
    let tname = if db.has("ZASSET") {
        "ZASSET"
    } else if db.has("ZGENERICASSET") {
        "ZGENERICASSET"
    } else {
        return;
    };
    let t = db.table(tname).unwrap();
    let mut items = vec![];
    for r in db.rows(tname) {
        let x = R { t, r: &r };
        let name = x.s("ZFILENAME");
        if name.is_empty() {
            continue;
        }
        let ts = cocoa(x.f("ZDATECREATED"));
        let trashed = x.i("ZTRASHEDSTATE") == Some(1);
        let mut it = ctx
            .row_item(db, &r, ItemKind::File, "Photos", name.clone())
            .body(x.s("ZDIRECTORY"))
            .at(ts)
            .field("folder", x.s("ZDIRECTORY"))
            .field(
                "size",
                format!("{}x{}", x.s("ZWIDTH"), x.s("ZHEIGHT"))
                    .trim_matches('x')
                    .to_string(),
            );
        if trashed {
            if it.state == ItemState::Live {
                it.state = ItemState::Deleted;
            }
            it = it.field(
                "status",
                format!(
                    "in Recently Deleted since {}",
                    cocoa(x.f("ZTRASHEDDATE"))
                        .map(|d| d.format("%d %b %Y").to_string())
                        .unwrap_or_default()
                ),
            );
        }
        let state = it.state;
        items.push(it);
        if let (Some(la), Some(lo)) = (x.f("ZLATITUDE"), x.f("ZLONGITUDE")) {
            if la.abs() <= 90.0
                && lo.abs() <= 180.0
                && la != -180.0
                && lo != -180.0
                && (la != 0.0 || lo != 0.0)
            {
                let mut l = ctx
                    .row_item(
                        db,
                        &r,
                        ItemKind::Location,
                        "Photos",
                        format!("Photo taken · {name}"),
                    )
                    .at(ts)
                    .field("latitude", la.to_string())
                    .field("longitude", lo.to_string())
                    .field("file", name);
                l.state = state;
                items.push(l);
            }
        }
    }
    emit_all(ctx, items);
}

fn ios_notes(ctx: &mut Ctx, db: &Db) {
    let Some(t) = db.table("ZICCLOUDSYNCINGOBJECT") else {
        return;
    };
    let mut items = vec![];
    for r in db.rows("ZICCLOUDSYNCINGOBJECT") {
        let x = R { t, r: &r };
        let title = [x.s("ZTITLE1"), x.s("ZTITLE")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        if title.is_empty() || x.v("ZNOTEDATA").is_none() && x.s("ZSNIPPET").is_empty() {
            continue;
        }
        let created = ["ZCREATIONDATE3", "ZCREATIONDATE1", "ZCREATIONDATE"]
            .iter()
            .find_map(|c| cocoa(x.f(c)));
        let modified = ["ZMODIFICATIONDATE1", "ZMODIFICATIONDATE"]
            .iter()
            .find_map(|c| cocoa(x.f(c)));
        let mut it = ctx
            .row_item(db, &r, ItemKind::Note, "Notes", title)
            .body(x.s("ZSNIPPET"))
            .at(modified.or(created))
            .field(
                "created",
                created.map(|d| d.to_rfc3339()).unwrap_or_default(),
            );
        if x.i("ZMARKEDFORDELETION") == Some(1) && it.state == ItemState::Live {
            it.state = ItemState::Deleted;
            it = it.field("status", "marked for deletion");
        }
        items.push(it);
    }
    emit_all(ctx, items);
}

#[cfg(test)]
mod tests {
    #[test]
    fn typedstream_text() {
        let mut b = b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84\x12NSAttributedString\x00\x84\x84\x08NSObject\x00\x85\x92\x84\x84\x84\x08NSString\x01\x94\x84\x01+".to_vec();
        b.push(5);
        b.extend_from_slice(b"hello\x86\x84");
        assert_eq!(super::attributed_text(&b).as_deref(), Some("hello"));
    }
}
