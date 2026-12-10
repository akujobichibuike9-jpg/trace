//! Builds a fake phone extraction with real app databases, deletes some
//! rows, and checks the parsers report live and deleted items correctly.

use rusqlite::{params, Connection};
use std::path::Path;
use trace_core::{EvidenceItem, ItemKind, ItemState, NoProgress};
use trace_mobile::{analyze_tree, AnalyzeOptions};

fn db(p: &Path, sql: &str) -> Connection {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let c = Connection::open(p).unwrap();
    c.execute_batch("PRAGMA journal_mode=DELETE;").unwrap();
    c.execute_batch(sql).unwrap();
    c
}

fn run(root: &Path) -> Vec<EvidenceItem> {
    let opts = AnalyzeOptions {
        source: "Test phone".into(),
        case_dir: root.to_path_buf(),
        out_dir: root.join("out"),
        exif: true,
    };
    let mut items = vec![];
    let stats = analyze_tree(root, &opts, &NoProgress, &mut |i| items.push(i)).unwrap();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    items
}

fn has(items: &[EvidenceItem], kind: ItemKind, state: ItemState, app: &str, text: &str) -> bool {
    items.iter().any(|i| {
        i.kind == kind
            && i.state == state
            && i.app == app
            && (i.body.contains(text) || i.title.contains(text))
    })
}

#[test]
fn android_apps() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let wa = root.join("fs/data/data/com.whatsapp/databases");
    let c = db(
        &wa.join("msgstore.db"),
        "CREATE TABLE jid(_id INTEGER PRIMARY KEY AUTOINCREMENT, user TEXT, server TEXT, raw_string TEXT);
         CREATE TABLE chat(_id INTEGER PRIMARY KEY AUTOINCREMENT, jid_row_id INTEGER UNIQUE, subject TEXT);
         CREATE TABLE message(_id INTEGER PRIMARY KEY AUTOINCREMENT, chat_row_id INTEGER NOT NULL, from_me INTEGER NOT NULL, key_id TEXT NOT NULL, sender_jid_row_id INTEGER, timestamp INTEGER, message_type INTEGER, text_data TEXT);
         CREATE TABLE message_location(message_row_id INTEGER PRIMARY KEY, chat_row_id INTEGER, latitude REAL, longitude REAL, place_name TEXT, place_address TEXT);
         CREATE TABLE call_log(_id INTEGER PRIMARY KEY AUTOINCREMENT, jid_row_id INTEGER, from_me INTEGER, call_id TEXT, timestamp INTEGER, video_call INTEGER, duration INTEGER, call_result INTEGER);
         INSERT INTO jid(user, server, raw_string) VALUES ('447700900123', 's.whatsapp.net', '447700900123@s.whatsapp.net');
         INSERT INTO chat(jid_row_id) VALUES (1);",
    );
    for i in 1..=60i64 {
        c.execute(
            "INSERT INTO message(chat_row_id, from_me, key_id, timestamp, message_type, text_data) VALUES (1, ?1, ?2, ?3, 0, ?4)",
            params![i % 2, format!("K{i}"), 1_765_000_000_000i64 + i * 60_000, format!("whatsapp text {i} about the meeting")],
        )
        .unwrap();
    }
    c.execute("INSERT INTO message(chat_row_id, from_me, key_id, timestamp, message_type) VALUES (1, 0, 'LOC', 1765100000000, 5)", []).unwrap();
    c.execute("INSERT INTO message_location VALUES (61, 1, 51.5072, -0.1276, 'Trafalgar Square', 'London')", []).unwrap();
    c.execute("INSERT INTO call_log(jid_row_id, from_me, call_id, timestamp, video_call, duration, call_result) VALUES (1, 1, 'c1', 1765000000000, 1, 125, 5)", []).unwrap();
    c.execute("DELETE FROM message WHERE _id IN (10, 20, 30)", [])
        .unwrap();
    drop(c);

    let c = db(
        &root.join("fs/data/user_de/0/com.android.providers.telephony/databases/mmssms.db"),
        "CREATE TABLE sms (_id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id INTEGER, address TEXT, person INTEGER, date INTEGER, date_sent INTEGER DEFAULT 0, protocol INTEGER, read INTEGER DEFAULT 0, status INTEGER DEFAULT -1, type INTEGER, body TEXT, service_center TEXT, seen INTEGER DEFAULT 0);",
    );
    for i in 1..=30i64 {
        c.execute("INSERT INTO sms(thread_id, address, date, type, body) VALUES (1, '+447700900456', ?1, ?2, ?3)", params![1_765_000_000_000i64 + i * 1000, 1 + i % 2, format!("text message {i}: running late")]).unwrap();
    }
    c.execute("DELETE FROM sms WHERE _id = 7", []).unwrap();
    drop(c);

    let c = db(
        &root.join("fs/data/data/com.android.providers.contacts/databases/calllog.db"),
        "CREATE TABLE calls (_id INTEGER PRIMARY KEY AUTOINCREMENT, number TEXT, date INTEGER, duration INTEGER, type INTEGER, name TEXT, geocoded_location TEXT);",
    );
    for i in 1..=10i64 {
        c.execute(
            "INSERT INTO calls(number, date, duration, type, name) VALUES (?1, ?2, ?3, ?4, 'Alex')",
            params![
                format!("+4477009007{i:02}"),
                1_765_000_000_000i64 + i * 9_000,
                i * 30,
                1 + i % 3
            ],
        )
        .unwrap();
    }
    c.execute("DELETE FROM calls WHERE _id = 4", []).unwrap();
    drop(c);

    // A photo in the MediaStore trash, with GPS.
    let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/files/IMG_0001.jpg");
    let have_photo = photo.exists();
    if have_photo {
        let t = root.join("sdcard/DCIM/Camera");
        std::fs::create_dir_all(&t).unwrap();
        std::fs::copy(&photo, t.join(".trashed-1767225600-IMG_0001.jpg")).unwrap();
    }

    let items = run(root);
    for i in &items {
        if i.is_deleted() {
            println!(
                "{:?} {:?} {} | {} | {}",
                i.kind, i.state, i.app, i.title, i.provenance.detail
            );
        }
    }
    assert!(has(
        &items,
        ItemKind::Message,
        ItemState::Live,
        "WhatsApp",
        "whatsapp text 11 "
    ));
    for n in [10, 20, 30] {
        assert!(
            has(
                &items,
                ItemKind::Message,
                ItemState::Deleted,
                "WhatsApp",
                &format!("whatsapp text {n} ")
            ),
            "deleted WhatsApp {n}"
        );
    }
    assert!(items.iter().any(|i| i.kind == ItemKind::Location
        && i.app == "WhatsApp"
        && i.fields
            .get("place")
            .is_some_and(|p| p.contains("Trafalgar"))));
    assert!(has(
        &items,
        ItemKind::Call,
        ItemState::Live,
        "WhatsApp",
        "+447700900123"
    ));
    assert!(has(
        &items,
        ItemKind::Message,
        ItemState::Deleted,
        "SMS",
        "text message 7:"
    ));
    assert!(has(
        &items,
        ItemKind::Message,
        ItemState::Live,
        "SMS",
        "text message 8:"
    ));
    assert!(items.iter().any(|i| i.kind == ItemKind::Call
        && i.state == ItemState::Deleted
        && i.fields.get("number").is_some_and(|n| n.ends_with("04"))));
    if have_photo {
        assert!(has(
            &items,
            ItemKind::File,
            ItemState::Deleted,
            "Trash",
            "IMG_0001.jpg"
        ));
        let gps = items
            .iter()
            .find(|i| i.app == "Photo GPS")
            .expect("photo GPS");
        let (la, lo) = gps.coordinates().unwrap();
        assert!(
            (la - 51.5072).abs() < 0.001 && (lo + 0.1276).abs() < 0.001,
            "{la} {lo}"
        );
        assert_eq!(gps.state, ItemState::Deleted);
    }
}

#[test]
fn iphone_messages_and_generic() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let c = db(
        &root.join("HomeDomain/Library/SMS/sms.db"),
        "CREATE TABLE handle (ROWID INTEGER PRIMARY KEY AUTOINCREMENT UNIQUE, id TEXT NOT NULL, country TEXT, service TEXT NOT NULL);
         CREATE TABLE message (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, guid TEXT UNIQUE NOT NULL, text TEXT, handle_id INTEGER DEFAULT 0, service TEXT, date INTEGER, date_read INTEGER, is_from_me INTEGER DEFAULT 0, cache_has_attachments INTEGER DEFAULT 0, attributedBody BLOB);
         INSERT INTO handle(id, service) VALUES ('+447700900789', 'iMessage');",
    );
    for i in 1..=25i64 {
        c.execute(
            "INSERT INTO message(guid, text, handle_id, service, date, is_from_me) VALUES (?1, ?2, 1, 'iMessage', ?3, ?4)",
            params![format!("G{i}"), format!("imessage number {i} see you soon"), 786_000_000_000_000_000i64 + i * 1_000_000_000, i % 2],
        )
        .unwrap();
    }
    c.execute("DELETE FROM message WHERE ROWID = 5", [])
        .unwrap();
    drop(c);
    let c = db(
        &root.join("AppDomain-com.example.app/Library/notes.sqlite"),
        "CREATE TABLE note(id INTEGER PRIMARY KEY, title TEXT, created INTEGER);",
    );
    for i in 1..=20i64 {
        c.execute(
            "INSERT INTO note(title, created) VALUES (?1, ?2)",
            params![format!("shopping list number {i}"), 1_765_000_000 + i],
        )
        .unwrap();
    }
    c.execute("DELETE FROM note WHERE id = 3", []).unwrap();
    drop(c);

    let items = run(root);
    assert!(has(
        &items,
        ItemKind::Message,
        ItemState::Deleted,
        "iMessage",
        "imessage number 5 "
    ));
    let live = items
        .iter()
        .find(|i| i.body.starts_with("imessage number 6 "))
        .unwrap();
    assert_eq!(live.timestamp.unwrap().format("%Y").to_string(), "2025");
    assert!(has(
        &items,
        ItemKind::Record,
        ItemState::Deleted,
        "com.example.app",
        "shopping list number 3"
    ));
    assert!(!items
        .iter()
        .any(|i| i.kind == ItemKind::Record && i.body.contains("shopping list number 4")));
}
