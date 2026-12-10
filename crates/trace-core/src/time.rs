//! Conversions from the timestamp formats found on disks and phones.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};

/// Seconds between 1970-01-01 and 2001-01-01 (Apple / Cocoa epoch).
pub const COCOA_OFFSET: i64 = 978_307_200;
/// 100 ns intervals between 1601-01-01 and 1970-01-01 (Windows FILETIME).
pub const FILETIME_OFFSET: i64 = 116_444_736_000_000_000;

/// Plausible evidence times: 1990..2100. Anything else is junk.
pub fn plausible(t: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let y = chrono::Datelike::year(&t);
    (1990..2100).contains(&y).then_some(t)
}

pub fn from_unix(secs: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(secs, 0).single().and_then(plausible)
}

pub fn from_unix_ms(ms: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms).single().and_then(plausible)
}

/// Unix time in seconds, milliseconds, microseconds or nanoseconds,
/// guessed from magnitude (apps are inconsistent).
pub fn from_unix_auto(v: i64) -> Option<DateTime<Utc>> {
    let a = v.unsigned_abs();
    if a > 10_000_000_000_000_000 {
        from_unix_ms(v / 1_000_000)
    } else if a > 10_000_000_000_000 {
        from_unix_ms(v / 1000)
    } else if a > 10_000_000_000 {
        from_unix_ms(v)
    } else {
        from_unix(v)
    }
}

/// Apple Cocoa time: seconds (float) since 2001; newer iOS databases store
/// nanoseconds since 2001 in the same columns.
pub fn from_cocoa(v: f64) -> Option<DateTime<Utc>> {
    let secs = if v.abs() > 1e11 { v / 1e9 } else { v };
    let ms = ((secs + COCOA_OFFSET as f64) * 1000.0).round() as i64;
    from_unix_ms(ms)
}

/// Windows FILETIME (100 ns since 1601).
pub fn from_filetime(v: u64) -> Option<DateTime<Utc>> {
    if v == 0 {
        return None;
    }
    let ns100 = v as i64 - FILETIME_OFFSET;
    let secs = ns100.div_euclid(10_000_000);
    let nanos = (ns100.rem_euclid(10_000_000) * 100) as u32;
    Utc.timestamp_opt(secs, nanos).single().and_then(plausible)
}

/// Chrome / WebKit time: microseconds since 1601.
pub fn from_webkit(us: i64) -> Option<DateTime<Utc>> {
    if us <= 0 {
        return None;
    }
    from_unix_ms(us / 1000 - 11_644_473_600_000)
}

/// MS-DOS date and time (FAT). Stored as local time; Trace records it as-is.
pub fn from_dos(date: u16, time: u16, tenths: u8) -> Option<DateTime<Utc>> {
    if date == 0 {
        return None;
    }
    let y = 1980 + (date >> 9) as i32;
    let m = ((date >> 5) & 0xF) as u32;
    let d = (date & 0x1F) as u32;
    let hh = (time >> 11) as u32;
    let mm = ((time >> 5) & 0x3F) as u32;
    let ss = ((time & 0x1F) * 2) as u32 + (tenths / 100) as u32;
    let ms = (tenths % 100) as u32 * 10;
    let nd = NaiveDate::from_ymd_opt(y, m, d)?.and_hms_milli_opt(hh, mm, ss.min(59), ms)?;
    plausible(Utc.from_utc_datetime(&nd))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn epochs() {
        assert_eq!(
            from_cocoa(0.0).unwrap().to_rfc3339(),
            "2001-01-01T00:00:00+00:00"
        );
        assert_eq!(from_cocoa(7.0e17).unwrap(), from_cocoa(7.0e8).unwrap());
        assert_eq!(
            from_filetime(FILETIME_OFFSET as u64 + 10_000_000 * 86400 * 365 * 30)
                .unwrap()
                .format("%Y")
                .to_string(),
            "1999"
        );
        assert_eq!(
            from_webkit(13_000_000_000_000_000)
                .unwrap()
                .format("%Y")
                .to_string(),
            "2012"
        );
        assert_eq!(
            from_unix_auto(1_700_000_000_000).unwrap(),
            from_unix_auto(1_700_000_000).unwrap()
        );
        assert_eq!(
            from_dos((46 << 9) | (12 << 5) | 10, (14 << 11) | (30 << 5) | 5, 0)
                .unwrap()
                .to_rfc3339(),
            "2026-12-10T14:30:10+00:00"
        );
    }
}
