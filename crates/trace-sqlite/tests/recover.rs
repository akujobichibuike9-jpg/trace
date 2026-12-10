//! Builds real databases with SQLite, deletes and edits rows, and checks
//! the forensic reader gets them back.

use rusqlite::Connection;
use std::collections::HashSet;
use trace_sqlite::{Database, Origin, Value};

const SCHEMA: &str = "CREATE TABLE message(_id INTEGER PRIMARY KEY AUTOINCREMENT, chat TEXT NOT NULL, body TEXT, ts INTEGER, from_me INTEGER DEFAULT 0);
                      CREATE INDEX message_ts ON message(ts);
                      CREATE TABLE contact(_id INTEGER PRIMARY KEY, name TEXT, number TEXT);";

fn body(i: i64) -> String {
    format!("message number {i}: see you at {} o'clock", i % 12 + 1)
}

fn fill(c: &Connection, n: i64) {
    c.execute_batch(SCHEMA).unwrap();
    let tx = c.unchecked_transaction().unwrap();
    for i in 1..=n {
        tx.execute(
            "INSERT INTO message(chat, body, ts, from_me) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                format!("chat-{}", i % 5),
                body(i),
                1_700_000_000_000i64 + i * 61_000,
                i % 2
            ],
        )
        .unwrap();
    }
    for i in 1..=40 {
        tx.execute(
            "INSERT INTO contact(name, number) VALUES (?1, ?2)",
            rusqlite::params![format!("Person {i}"), format!("+44 7700 900{i:03}")],
        )
        .unwrap();
    }
    tx.commit().unwrap();
}

fn bodies(rows: &[trace_sqlite::Row], db: &Database) -> HashSet<String> {
    let t = db.table("message").unwrap();
    rows.iter()
        .filter(|r| r.table.as_deref() == Some("message"))
        .filter_map(|r| r.get(t, "body").and_then(Value::as_str).map(str::to_string))
        .collect()
}

#[test]
fn deleted_rows_from_freeblocks() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("msg.db");
    let c = Connection::open(&p).unwrap();
    c.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA secure_delete=OFF;")
        .unwrap();
    fill(&c, 400);
    c.execute("DELETE FROM message WHERE _id % 7 = 3", [])
        .unwrap();
    drop(c);

    let db = Database::open(&p).unwrap();
    let live = db.live_rows("message");
    assert_eq!(live.len(), 400 - 57);
    let t = db.table("message").unwrap();
    assert_eq!(live[0].get(t, "_id"), Some(&Value::Integer(1)));
    let rec = db.recovered_rows();
    let got = bodies(&rec, &db);
    let want: Vec<String> = (1..=400).filter(|i| i % 7 == 3).map(body).collect();
    let hit = want.iter().filter(|b| got.contains(*b)).count();
    println!("recovered {hit}/{} deleted messages", want.len());
    // Rows on pages SQLite rebalanced after the delete are genuinely gone.
    assert!(
        hit * 4 >= want.len() * 3,
        "only {hit} of {} deleted rows recovered",
        want.len()
    );
    // Nothing live may be reported as recovered.
    for b in (1..=400).filter(|i| i % 7 != 3).map(body) {
        assert!(!got.contains(&b), "live row reported as deleted: {b}");
    }
    // No junk: every recovered message is one that was really deleted.
    for r in rec.iter().filter(|r| r.table.as_deref() == Some("message")) {
        let b = r.get(t, "body").and_then(Value::as_str).unwrap_or("");
        assert!(
            want.iter().any(|w| w == b),
            "unexpected recovered row {:?}",
            r.values
        );
    }
    // Recovered rows keep their other columns.
    let r = rec
        .iter()
        .find(|r| r.get(t, "body").and_then(Value::as_str) == Some(&body(10)))
        .unwrap();
    assert_eq!(r.get(t, "chat"), Some(&Value::Text("chat-0".into())));
    assert_eq!(
        r.get(t, "ts"),
        Some(&Value::Integer(1_700_000_000_000 + 10 * 61_000))
    );
}

#[test]
fn deleted_pages_on_the_freelist() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("f.db");
    let c = Connection::open(&p).unwrap();
    c.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA auto_vacuum=NONE;")
        .unwrap();
    fill(&c, 2000);
    c.execute("DELETE FROM message WHERE _id > 200", [])
        .unwrap();
    drop(c);
    let db = Database::open(&p).unwrap();
    let rec = db.recovered_rows();
    let got = bodies(&rec, &db);
    let hit = (201..=2000).filter(|&i| got.contains(&body(i))).count();
    println!("freelist: recovered {hit}/1800");
    assert!(hit >= 1700, "only {hit}");
    assert!(rec.iter().any(|r| r.origin == Origin::FreelistPage));
}

#[test]
fn wal_versions_and_deletions() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("w.db");
    let c = Connection::open(&p).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    fill(&c, 300);
    c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    c.execute("DELETE FROM message WHERE _id BETWEEN 50 AND 59", [])
        .unwrap();
    c.execute("UPDATE message SET body = 'edited' WHERE _id = 100", [])
        .unwrap();
    // Copy while the connection is open: closing would checkpoint the WAL.
    let snap = d.path().join("snap");
    std::fs::create_dir(&snap).unwrap();
    std::fs::copy(&p, snap.join("w.db")).unwrap();
    std::fs::copy(d.path().join("w.db-wal"), snap.join("w.db-wal")).unwrap();
    drop(c);

    let db = Database::open(&snap.join("w.db")).unwrap();
    let t = db.table("message").unwrap();
    let live = db.live_rows("message");
    assert_eq!(
        live.len(),
        290,
        "WAL commits must be applied to the live view"
    );
    assert!(live
        .iter()
        .any(|r| r.get(t, "body") == Some(&Value::Text("edited".into()))));
    let rec = db.recovered_rows();
    let got = bodies(&rec, &db);
    for i in 50..=59 {
        assert!(got.contains(&body(i)), "deleted row {i} not recovered");
    }
    let old = rec
        .iter()
        .find(|r| r.get(t, "body").and_then(Value::as_str) == Some(&body(100)))
        .expect("earlier version of row 100");
    assert!(old.earlier_version);
}

#[test]
fn not_sqlite() {
    assert!(Database::from_bytes(b"hello".to_vec(), vec![], vec![]).is_err());
}
