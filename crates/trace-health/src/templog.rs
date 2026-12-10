//! Temperature history: one JSON line per reading, kept between runs.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reading {
    pub time: DateTime<Utc>,
    pub serial: String,
    pub celsius: i64,
}

/// Appends a reading (at most one per drive every 5 minutes is kept).
pub fn append(log: &Path, serial: &str, celsius: i64) -> io::Result<()> {
    let recent = series(log, serial, 1);
    if recent
        .last()
        .is_some_and(|r| Utc::now() - r.time < Duration::minutes(5))
    {
        return Ok(());
    }
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let line = serde_json::to_string(&Reading {
        time: Utc::now(),
        serial: serial.to_string(),
        celsius,
    })
    .unwrap();
    writeln!(f, "{line}")?;
    trim(log)
}

/// Readings for one drive over the last `hours`.
pub fn series(log: &Path, serial: &str, hours: i64) -> Vec<Reading> {
    let Ok(f) = std::fs::File::open(log) else {
        return vec![];
    };
    let since = Utc::now() - Duration::hours(hours);
    io::BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<Reading>(&l).ok())
        .filter(|r| r.serial == serial && r.time >= since)
        .collect()
}

/// Keeps the file to about 30 days of readings.
fn trim(log: &Path) -> io::Result<()> {
    let meta = std::fs::metadata(log)?;
    if meta.len() < 2 << 20 {
        return Ok(());
    }
    let since = Utc::now() - Duration::days(30);
    let text = std::fs::read_to_string(log)?;
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| serde_json::from_str::<Reading>(l).is_ok_and(|r| r.time >= since))
        .collect();
    std::fs::write(log, kept.join("\n") + "\n")
}
