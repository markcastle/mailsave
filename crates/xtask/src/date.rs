//! Dates for the changelog and the updater feed, in UTC.
//!
//! The changelog wants `2026-12-18` and the desktop updater's `latest.json`
//! wants `2026-12-18T16:05:09Z`. Both come from a count of seconds since
//! 1970, so the conversion is a small pure function here instead of a date
//! library for two lines of output.

/// Year, month and day for a count of days since 1970-01-01.
///
/// Howard Hinnant's `civil_from_days`, exact for the proleptic Gregorian
/// calendar across the whole range a release date could need.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    // Both are in range by construction: day 1..=31, month 1..=12.
    (year, u32::try_from(month).unwrap_or(1), u32::try_from(day).unwrap_or(1))
}

/// `2026-12-18` for a moment given as seconds since 1970 in UTC.
pub fn date(unix_seconds: i64) -> String {
    let (y, m, d) = civil_from_days(unix_seconds.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// `2026-12-18T16:05:09Z` for a moment given as seconds since 1970 in UTC.
pub fn timestamp(unix_seconds: i64) -> String {
    let secs = unix_seconds.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        date(unix_seconds),
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Seconds since 1970 now, by the computer's clock. A clock set before
/// 1970 reads as 1970 rather than failing a release over it.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_moments_are_written_correctly() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        // 2026-12-18 16:05:09 UTC.
        assert_eq!(timestamp(1_797_609_909), "2026-12-18T16:05:09Z");
        // A leap day, and the day after.
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(951_868_800), "2000-03-01");
        // The last second of a year.
        assert_eq!(timestamp(1_798_761_599), "2026-12-31T23:59:59Z");
        // Before 1970 still counts correctly.
        assert_eq!(timestamp(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn now_is_after_this_code_was_written() {
        assert!(now() > 1_797_000_000);
    }
}
