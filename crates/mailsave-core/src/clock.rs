//! UTC timestamps and a clock that tests can control.
//!
//! Everything the archive records about time is a [`Timestamp`]: a whole
//! number of seconds since the Unix epoch, always UTC. On disk it is written
//! as RFC 3339 text such as `2026-12-18T16:01:02Z`, which sorts correctly as a
//! string and can be read by a person in `sqlite3` or a text editor.
//!
//! Seconds are enough: IMAP internal dates have one-second resolution, and a
//! fixed-width text form keeps the on-disk format simple. The conversion
//! between seconds and calendar fields is about thirty lines of well-known
//! integer arithmetic, so it lives here rather than in a date library.
//!
//! Code that needs "now" takes a [`Clock`], never the system time directly.
//! That is what lets tests produce byte-for-byte predictable archives.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds at `0001-01-01T00:00:00Z`, the earliest supported instant.
const MIN_SECONDS: i64 = -62_135_596_800;
/// Seconds at `9999-12-31T23:59:59Z`, the latest supported instant.
const MAX_SECONDS: i64 = 253_402_300_799;
const SECONDS_PER_DAY: i64 = 86_400;

/// Why a timestamp could not be built or parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TimeError {
    /// The instant is outside years 0001 to 9999, which the text form cannot hold.
    #[error("the time {0} seconds from 1970 is outside the supported range (years 0001 to 9999)")]
    OutOfRange(i64),
    /// The text is not of the exact form `YYYY-MM-DDTHH:MM:SSZ`.
    #[error("\"{0}\" is not a UTC time of the form 2026-12-18T16:01:02Z")]
    Malformed(String),
}

/// An instant in UTC with one-second resolution.
///
/// Invariant: always within years 0001 to 9999, so it can always be written
/// as 20 characters of RFC 3339 text and parsed back to the same value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    /// The Unix epoch, `1970-01-01T00:00:00Z`.
    pub const UNIX_EPOCH: Timestamp = Timestamp(0);

    /// Builds a timestamp from seconds since the Unix epoch.
    ///
    /// # Errors
    ///
    /// [`TimeError::OutOfRange`] if the instant is before year 0001 or after year 9999.
    pub fn from_unix_seconds(seconds: i64) -> Result<Self, TimeError> {
        if (MIN_SECONDS..=MAX_SECONDS).contains(&seconds) {
            Ok(Self(seconds))
        } else {
            Err(TimeError::OutOfRange(seconds))
        }
    }

    /// Seconds since the Unix epoch. Negative before 1970.
    #[must_use]
    pub fn unix_seconds(self) -> i64 {
        self.0
    }

    /// Formats as `YYYY-MM-DDTHH:MM:SSZ`, always exactly 20 characters.
    #[must_use]
    pub fn to_rfc3339(self) -> String {
        let days = self.0.div_euclid(SECONDS_PER_DAY);
        let second_of_day = self.0.rem_euclid(SECONDS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            second_of_day / 3600,
            second_of_day % 3600 / 60,
            second_of_day % 60
        )
    }

    /// Parses the exact form produced by [`Timestamp::to_rfc3339`].
    ///
    /// Only that one spelling is accepted (upper-case `T` and `Z`, no
    /// fractions, no offsets), so a stored timestamp has a single
    /// representation and string comparison agrees with time order.
    ///
    /// # Errors
    ///
    /// [`TimeError::Malformed`] for any other shape or an impossible date such
    /// as 30 February.
    pub fn parse_rfc3339(text: &str) -> Result<Self, TimeError> {
        parse(text).ok_or_else(|| TimeError::Malformed(text.chars().take(40).collect()))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_rfc3339())
    }
}

fn parse(text: &str) -> Option<Timestamp> {
    let b = text.as_bytes();
    let punctuation = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':'), (19, b'Z')];
    if b.len() != 20 || punctuation.iter().any(|&(at, c)| b[at] != c) {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<i64> {
        b[from..to].iter().try_fold(0i64, |acc, c| {
            c.is_ascii_digit().then(|| acc * 10 + i64::from(c - b'0'))
        })
    };
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if year < 1 || !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let seconds = days_from_civil(year, month, day) * SECONDS_PER_DAY + hour * 3600 + minute * 60 + second;
    Timestamp::from_unix_seconds(seconds).ok()
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 31,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
///
/// This and [`civil_from_days`] are Howard Hinnant's public-domain
/// `days_from_civil` algorithms. They shift the year to start in March so the
/// leap day falls at the end, which removes every special case.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The inverse of [`days_from_civil`]: `(year, month, day)` for a day count.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A source of the current time.
///
/// This is one of the few traits in the crate (specification AR-3). It exists
/// so that tests can fix or step time; production code uses [`SystemClock`].
pub trait Clock: Send {
    /// The current instant in UTC.
    fn now(&self) -> Timestamp;
}

/// The real clock of the machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    /// Reads the system time. A system clock set outside years 0001 to 9999
    /// is clamped into that range rather than treated as an error, because a
    /// wrong clock must not stop a backup.
    fn now(&self) -> Timestamp {
        let seconds = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()).unwrap_or(MAX_SECONDS),
            Err(before) => i64::try_from(before.duration().as_secs()).map_or(MIN_SECONDS, |s| -s),
        };
        Timestamp(seconds.clamp(MIN_SECONDS, MAX_SECONDS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_instants() {
        let cases = [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_797_609_662, "2026-12-18T16:01:02Z"),
            (-1, "1969-12-31T23:59:59Z"),
            (MIN_SECONDS, "0001-01-01T00:00:00Z"),
            (MAX_SECONDS, "9999-12-31T23:59:59Z"),
        ];
        for (seconds, text) in cases {
            let t = Timestamp::from_unix_seconds(seconds).unwrap();
            assert_eq!(t.to_rfc3339(), text);
            assert_eq!(t.to_string(), text);
            assert_eq!(Timestamp::parse_rfc3339(text).unwrap(), t);
            assert_eq!(t.unix_seconds(), seconds);
        }
    }

    #[test]
    fn round_trips_across_the_whole_range() {
        // A prime step visits every month, leap years and both signs.
        let mut seconds = MIN_SECONDS;
        while seconds <= MAX_SECONDS {
            let t = Timestamp::from_unix_seconds(seconds).unwrap();
            assert_eq!(Timestamp::parse_rfc3339(&t.to_rfc3339()).unwrap(), t);
            seconds += 86_400 * 97 + 12_347;
        }
    }

    #[test]
    fn rejects_out_of_range_seconds() {
        assert_eq!(
            Timestamp::from_unix_seconds(MIN_SECONDS - 1),
            Err(TimeError::OutOfRange(MIN_SECONDS - 1))
        );
        assert!(Timestamp::from_unix_seconds(MAX_SECONDS + 1).is_err());
    }

    #[test]
    fn rejects_every_other_spelling() {
        for bad in [
            "",
            "2026-12-18",
            "2026-12-18t16:01:02Z",
            "2026-12-18T16:01:02z",
            "2026-12-18T16:01:02+00:00",
            "2026-12-18 16:01:02Z",
            "2026-13-01T00:00:00Z",
            "2026-00-10T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2026-01-00T00:00:00Z",
            "2026-01-01T24:00:00Z",
            "2026-01-01T00:60:00Z",
            "2026-01-01T00:00:60Z",
            "0000-01-01T00:00:00Z",
            "20x6-01-01T00:00:00Z",
            "2026-01-01T00:00:00.5Z",
        ] {
            assert!(
                matches!(Timestamp::parse_rfc3339(bad), Err(TimeError::Malformed(_))),
                "{bad}"
            );
        }
        assert!(Timestamp::parse_rfc3339("2024-02-29T00:00:00Z").is_ok());
        assert!(Timestamp::parse_rfc3339("1900-02-28T00:00:00Z").is_ok());
        assert!(Timestamp::parse_rfc3339("1900-02-29T00:00:00Z").is_err());
    }

    #[test]
    fn text_order_matches_time_order() {
        let earlier = Timestamp::from_unix_seconds(-5_000_000_000).unwrap();
        let later = Timestamp::from_unix_seconds(5_000_000_000).unwrap();
        assert!(earlier < later);
        assert!(earlier.to_rfc3339() < later.to_rfc3339());
    }

    #[test]
    fn system_clock_is_recent_and_in_range() {
        let now = SystemClock.now();
        // After 2024-01-01 and well before the end of the range.
        assert!(now.unix_seconds() > 1_704_067_200);
        assert!(now.unix_seconds() < MAX_SECONDS);
    }
}
