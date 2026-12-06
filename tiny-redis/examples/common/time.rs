//! UTC timestamp helpers for the examples.
//!
//! The crate has no date dependency (and the examples don't add one), so this is the
//! standard days-to-calendar-date algorithm (Howard Hinnant's `civil_from_days`).

use std::time::{SystemTime, UNIX_EPOCH};

/// Unix milliseconds right now.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `2026-12-07T03:14:15.123Z` for unix milliseconds.
pub fn iso8601_utc(unix_ms: u64) -> String {
    let millis = unix_ms % 1000;
    let secs = (unix_ms / 1000) as i64;
    let (date, time_of_day) = civil(secs);
    format!(
        "{date}T{:02}:{:02}:{:02}.{millis:03}Z",
        time_of_day / 3600,
        (time_of_day % 3600) / 60,
        time_of_day % 60
    )
}

/// `2026-12-07` for unix milliseconds – used for per-day log file names.
pub fn ymd_utc(unix_ms: u64) -> String {
    civil((unix_ms / 1000) as i64).0
}

/// Returns (`YYYY-MM-DD`, seconds since midnight) for a unix timestamp.
fn civil(unix_secs: i64) -> (String, i64) {
    let days = unix_secs.div_euclid(86_400);
    let time_of_day = unix_secs.rem_euclid(86_400);

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64; // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365; // [0, 399]
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100); // [0, 365]
    let mp = (5 * day_of_year + 2) / 153; // [0, 11]
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as i64; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as i64; // [1, 12]
    let year = if month <= 2 { year + 1 } else { year };

    (format!("{year:04}-{month:02}-{day:02}"), time_of_day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_timestamps() {
        assert_eq!(ymd_utc(0), "1970-01-01");
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00.000Z");
        // 2000-02-29 (leap day) 12:34:56.789
        assert_eq!(iso8601_utc(951_827_696_789), "2000-02-29T12:34:56.789Z");
        // 2026-12-07 00:00:00 UTC = 20794 days after the epoch
        assert_eq!(ymd_utc(20794 * 86_400_000), "2026-12-07");
        assert_eq!(
            iso8601_utc(20794 * 86_400_000 + 3_661_007),
            "2026-12-07T01:01:01.007Z"
        );
    }
}
