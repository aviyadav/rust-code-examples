//! Minimal UTC time helpers. The service only needs hour buckets, RFC 3339
//! output and the current nanosecond clock, so a date library would be dead
//! weight in a binary that must start fast.

use std::time::{SystemTime, UNIX_EPOCH};

/// Current wall clock as unix nanoseconds.
pub fn now_nanos() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i64,
        Err(_) => 0,
    }
}

/// Convert days since the unix epoch into a civil (year, month, day) triple.
/// This is Howard Hinnant's `civil_from_days` algorithm.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Split unix nanos into (days, seconds of day, sub-second nanos).
fn split(ts_nanos: i64) -> (i64, u32, u32) {
    let secs = ts_nanos.div_euclid(1_000_000_000);
    let nanos = ts_nanos.rem_euclid(1_000_000_000) as u32;
    (
        secs.div_euclid(86_400),
        secs.rem_euclid(86_400) as u32,
        nanos,
    )
}

/// Partition key for the block store: `YYYY-MM-DDTHH` in UTC. Colons are
/// omitted so the name is valid on every platform.
pub fn hour_bucket(ts_nanos: i64) -> String {
    let (days, sod, _) = split(ts_nanos);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}T{:02}", y, m, d, sod / 3600)
}

/// RFC 3339 timestamp with millisecond precision, used by the query API.
pub fn rfc3339(ts_nanos: i64) -> String {
    let (days, sod, nanos) = split(ts_nanos);
    let (y, m, d) = civil_from_days(days);
    let (h, mi, s) = (sod / 3600, (sod % 3600) / 60, sod % 60);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        y,
        m,
        d,
        h,
        mi,
        s,
        nanos / 1_000_000
    )
}

/// Parse a duration such as `250ms`, `15s`, `2m`, `1h`. Bare numbers are
/// treated as seconds.
pub fn parse_duration(s: &str) -> Result<std::time::Duration, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty duration".into());
    }
    let (num, unit) = match s.find(|c: char| c.is_ascii_alphabetic()) {
        Some(i) => s.split_at(i),
        None => (s, "s"),
    };
    let value: f64 = num
        .parse()
        .map_err(|_| format!("invalid duration {s:?}: bad number"))?;
    if !value.is_finite() || value < 0.0 {
        return Err(format!("invalid duration {s:?}: must be finite and >= 0"));
    }
    let nanos = match unit {
        "ns" => value,
        "us" | "µs" => value * 1e3,
        "ms" => value * 1e6,
        "s" => value * 1e9,
        "m" => value * 60e9,
        "h" => value * 3600e9,
        other => return Err(format!("invalid duration unit {other:?}")),
    };
    Ok(std::time::Duration::from_nanos(nanos as u64))
}

/// Inverse of [`civil_from_days`]: days since the unix epoch for a civil date.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 }; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// Parse `YYYY-MM-DDTHH:MM:SS[.fffffffff]Z` into unix nanoseconds. A space
/// instead of `T` is accepted, and the trailing `Z` is optional so timestamps
/// copied from logs work as expected. Offsets other than UTC are rejected
/// rather than silently misread.
pub fn parse_rfc3339(s: &str) -> Result<i64, String> {
    let bytes = s.as_bytes();
    if bytes.len() < 19 {
        return Err(format!("invalid timestamp {s:?}"));
    }
    let num = |from: usize, to: usize| -> Result<i64, String> {
        s.get(from..to)
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or_else(|| format!("invalid timestamp {s:?}"))
    };
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b' ' && bytes[10] != b'T' {
        return Err(format!("invalid timestamp {s:?}"));
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return Err(format!("invalid timestamp {s:?}"));
    }
    if !(0..=23).contains(&h) || !(0..=59).contains(&mi) || !(0..=60).contains(&sec) {
        return Err(format!("invalid timestamp {s:?}"));
    }
    let mut nanos = 0i64;
    let mut rest = &s[19..];
    if let Some(stripped) = rest.strip_prefix('.') {
        let digits = stripped.chars().take_while(|c| c.is_ascii_digit()).count();
        let frac = &stripped[..digits];
        if !frac.is_empty() {
            let mut value: i64 = frac
                .parse()
                .map_err(|_| format!("invalid timestamp {s:?}"))?;
            for _ in digits..9 {
                value *= 10;
            }
            nanos = value;
        }
        rest = &stripped[digits..];
    }
    match rest {
        "" | "Z" | "z" => {}
        other => return Err(format!("unsupported timezone {other:?} in {s:?}")),
    }
    let days = days_from_civil(y, mo as u32, d as u32);
    Ok(days * 86_400_000_000_000
        + h * 3_600_000_000_000
        + mi * 60_000_000_000
        + sec * 1_000_000_000
        + nanos)
}

/// Accept either unix nanoseconds or an RFC 3339 timestamp.
pub fn parse_time(s: &str) -> Result<i64, String> {
    let s = s.trim();
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        if let Ok(v) = s.parse::<i64>() {
            return Ok(v);
        }
    }
    parse_rfc3339(s)
}

/// Human-friendly byte count for logs and CLI output.
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_1970() {
        assert_eq!(hour_bucket(0), "1970-01-01T00");
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn known_timestamp() {
        // 2026-12-07T03:00:00Z
        let ts = 1_796_612_400_000_000_000;
        assert_eq!(hour_bucket(ts), "2026-12-07T03");
        assert_eq!(rfc3339(ts), "2026-12-07T03:00:00.000Z");
    }

    #[test]
    fn leap_day() {
        // 2024-02-29T12:00:00Z
        let ts = 1_709_208_000_000_000_000;
        assert_eq!(hour_bucket(ts), "2024-02-29T12");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("250ms").unwrap().as_millis(), 250);
        assert_eq!(parse_duration("2m").unwrap().as_secs(), 120);
        assert_eq!(parse_duration("7").unwrap().as_secs(), 7);
        assert!(parse_duration("abc").is_err());
    }
}
