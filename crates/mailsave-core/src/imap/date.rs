//! Dates: the server's `INTERNALDATE` and the fallbacks for when it is bad.
//!
//! Every message on an IMAP server has an internal date, the moment the
//! server received it. Old servers sometimes send `NIL`, nothing, or text
//! that is not a date. The specification (LG-5) then falls back to the
//! message's own `Date` header and, failing that, to the time of the fetch,
//! and requires the substitution to be recorded. [`ServerDate`] keeps what
//! the server said and [`resolve_internal_date`] applies the rule, returning
//! an [`InternalDate`] whose [`DateOrigin`] says where the value came from.
//!
//! Reading the `Date` header is the only place MailSave looks inside a
//! message. It reads; the message bytes are never changed (IM-9).

use crate::archive::{DateOrigin, InternalDate};
use crate::clock::Timestamp;

/// How far into a message the `Date` header is looked for. Headers are
/// small; this only stops a hostile message from being scanned in full.
const MAX_HEADER_SCAN_BYTES: usize = 256 * 1024;

/// What the server reported as a message's internal date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerDate {
    /// A usable date, as a UTC instant. The server's zone offset is applied
    /// and not kept (LG-5).
    Valid(Timestamp),
    /// The response had no `INTERNALDATE` item at all.
    Missing,
    /// The server sent `INTERNALDATE NIL`.
    Nil,
    /// The server sent something that is not a date.
    Invalid,
}

/// Chooses a message's internal date and records where it came from (LG-5).
///
/// The order is: the server's date if it is usable, else the first `Date`
/// header of `message` if one is given and parses, else `fetch_time`.
#[must_use]
pub fn resolve_internal_date(server: ServerDate, message: Option<&[u8]>, fetch_time: Timestamp) -> InternalDate {
    if let ServerDate::Valid(at) = server {
        return InternalDate {
            at,
            origin: DateOrigin::Server,
        };
    }
    match message.and_then(date_header) {
        Some(at) => InternalDate {
            at,
            origin: DateOrigin::DateHeader,
        },
        None => InternalDate {
            at: fetch_time,
            origin: DateOrigin::FetchTime,
        },
    }
}

/// Parses an IMAP `date-time` such as `01-Feb-2020 12:34:56 +0100`
/// (RFC 3501 section 9, without the surrounding quotes).
///
/// Tolerates a space-padded or single-digit day and any letter case in the
/// month. Returns `None` for anything else, including a missing zone: a
/// time without a zone is not an instant.
pub(crate) fn parse_imap_date_time(text: &[u8]) -> Option<Timestamp> {
    let text = std::str::from_utf8(text).ok()?.trim();
    let mut parts = text.split(' ').filter(|part| !part.is_empty());
    let (date, time, zone) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let mut date_parts = date.split('-');
    let day = number(date_parts.next()?, 1, 2)?;
    let month = month_number(date_parts.next()?)?;
    let year = number(date_parts.next()?, 4, 4)?;
    if date_parts.next().is_some() {
        return None;
    }
    let (hour, minute, second) = clock_time(time, true)?;
    instant(year, month, day, hour, minute, second, numeric_zone(zone)?)
}

/// Finds the first `Date` header in a message and parses it (RFC 5322
/// section 3.3, including the obsolete forms of section 4.3).
///
/// Returns `None` if there is no such header in the first
/// 256 KiB, or it does not parse.
pub(crate) fn date_header(message: &[u8]) -> Option<Timestamp> {
    let scan = &message[..message.len().min(MAX_HEADER_SCAN_BYTES)];
    let mut value: Option<Vec<u8>> = None;
    for line in scan.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(found) = value.as_mut() {
            // A line that starts with white space continues the header.
            if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
                found.extend_from_slice(line);
                continue;
            }
            break;
        }
        if line.is_empty() {
            // The blank line that ends the headers.
            return None;
        }
        if line.len() >= 5 && line[..5].eq_ignore_ascii_case(b"date:") {
            value = Some(line[5..].to_vec());
        }
    }
    parse_rfc5322_date(&value?)
}

/// Parses the value of a `Date` header.
fn parse_rfc5322_date(value: &[u8]) -> Option<Timestamp> {
    let text = strip_comments(std::str::from_utf8(value).ok()?);
    // The day of the week, when present, carries no information.
    let text = text.rsplit_once(',').map_or(text.as_str(), |(_, rest)| rest);
    let mut parts = text.split_ascii_whitespace();
    let day = number(parts.next()?, 1, 2)?;
    let month = month_number(parts.next()?)?;
    let year_text = parts.next()?;
    let year = match year_text.len() {
        // RFC 5322 section 4.3: two digits below 50 mean 20xx, otherwise
        // 19xx; three digits are years since 1900.
        2 => {
            let short = number(year_text, 2, 2)?;
            if short < 50 { 2000 + short } else { 1900 + short }
        }
        3 => 1900 + number(year_text, 3, 3)?,
        _ => number(year_text, 4, 4)?,
    };
    let (hour, minute, second) = clock_time(parts.next()?, false)?;
    let zone = parts.next().map_or(Some(0), named_or_numeric_zone)?;
    instant(year, month, day, hour, minute, second, zone)
}

/// Removes RFC 5322 comments, the parenthesised notes such as `(CET)`.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0u32;
    for character in text.chars() {
        match character {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(character),
            _ => {}
        }
    }
    out
}

/// Parses `digits` as a number if its length is within bounds.
fn number(digits: &str, min_len: usize, max_len: usize) -> Option<i64> {
    if digits.len() < min_len || digits.len() > max_len || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn month_number(name: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let position = MONTHS.iter().position(|month| month.eq_ignore_ascii_case(name))?;
    i64::try_from(position + 1).ok()
}

/// Parses `HH:MM:SS`, or `HH:MM` when seconds are optional.
fn clock_time(text: &str, seconds_required: bool) -> Option<(i64, i64, i64)> {
    let mut parts = text.split(':');
    let hour = number(parts.next()?, 1, 2)?;
    let minute = number(parts.next()?, 2, 2)?;
    let second = match parts.next() {
        Some(second) => number(second, 2, 2)?,
        None if seconds_required => return None,
        None => 0,
    };
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // A leap second has no place in Unix time; it becomes the second before.
    Some((hour, minute, second.min(59)))
}

/// Parses `+HHMM` or `-HHMM` to seconds east of UTC.
fn numeric_zone(text: &str) -> Option<i64> {
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = &text[1..];
    let hours = number(digits.get(..2)?, 2, 2)?;
    let minutes = number(digits.get(2..)?, 2, 2)?;
    (minutes <= 59).then_some(sign * (hours * 3600 + minutes * 60))
}

/// Parses a numeric zone or one of RFC 5322's obsolete zone names.
fn named_or_numeric_zone(text: &str) -> Option<i64> {
    if let Some(seconds) = numeric_zone(text) {
        return Some(seconds);
    }
    let hours = match text.to_ascii_uppercase().as_str() {
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        // "UT", "GMT", "Z", and per RFC 5322 section 4.3 every other
        // alphabetic zone: treated as UTC.
        other if !other.is_empty() && other.bytes().all(|b| b.is_ascii_alphabetic()) => 0,
        _ => return None,
    };
    Some(hours * 3600)
}

/// Builds the UTC instant for a local date and time and its zone offset.
fn instant(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64, zone: i64) -> Option<Timestamp> {
    // `Timestamp::parse_rfc3339` validates the calendar date (including
    // leap years) and does the day arithmetic, so it is reused here rather
    // than repeated.
    let local = Timestamp::parse_rfc3339(&format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
    .ok()?;
    Timestamp::from_unix_seconds(local.unix_seconds() - zone).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> Timestamp {
        Timestamp::parse_rfc3339(text).unwrap()
    }

    #[test]
    fn imap_date_time_is_converted_to_utc() {
        let cases = [
            ("01-Feb-2020 12:34:56 +0100", "2020-02-01T11:34:56Z"),
            (" 1-Feb-2020 12:34:56 +0100", "2020-02-01T11:34:56Z"),
            ("1-feb-2020 12:34:56 +0000", "2020-02-01T12:34:56Z"),
            ("31-DEC-1999 23:59:59 -0500", "2000-01-01T04:59:59Z"),
            ("29-Feb-2024 00:00:00 +0530", "2024-02-28T18:30:00Z"),
            ("30-Jun-2015 23:59:60 +0000", "2015-06-30T23:59:59Z"),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_imap_date_time(text.as_bytes()), Some(utc(expected)), "{text}");
        }
    }

    #[test]
    fn invalid_imap_date_times_are_refused() {
        for text in [
            "31-Foo-2020 99:00:00 +0000",
            "31-Feb-2020 10:00:00 +0000",
            "29-Feb-2023 10:00:00 +0000",
            "01-Feb-2020 12:34:56",
            "01-Feb-2020 12:34 +0000",
            "01-Feb-2020 24:00:00 +0000",
            "01-Feb-2020 12:60:00 +0000",
            "01-Feb-2020 12:00:61 +0000",
            "01-Feb-2020 12:00:00:00 +0000",
            "01-Feb-20 12:00:00 +0000",
            "01-Feb-2020-1 12:00:00 +0000",
            "001-Feb-2020 12:00:00 +0000",
            "01-Feb-2020 12:00:00 0000",
            "01-Feb-2020 12:00:00 +00",
            "01-Feb-2020 12:00:00 +0060",
            "01-Feb-2020 12:00:00 +0000 extra",
            "01-Feb-0000 12:00:00 +0000",
            "01-Jan-0001 00:00:00 +0100",
            "NIL",
            "",
        ] {
            assert_eq!(parse_imap_date_time(text.as_bytes()), None, "{text}");
        }
        assert_eq!(parse_imap_date_time(b"\xff\xfe"), None);
    }

    #[test]
    fn date_headers_in_current_and_obsolete_forms_are_parsed() {
        let cases = [
            ("Date: Sat, 01 Feb 2020 12:34:56 +0100\r\n", "2020-02-01T11:34:56Z"),
            ("date: 1 Feb 2020 12:34:56 +0100\r\n", "2020-02-01T11:34:56Z"),
            ("DATE:Sat, 1 Feb 2020 12:34 GMT\n", "2020-02-01T12:34:00Z"),
            ("Date: Sat, 1 Feb 2020 12:34:56 +0100 (CET)\r\n", "2020-02-01T11:34:56Z"),
            (
                "Date: Sat, 1 Feb 2020\r\n 12:34:56\r\n\t+0100\r\n",
                "2020-02-01T11:34:56Z",
            ),
            ("Date: 1 Feb 99 12:00:00 EST\r\n", "1999-02-01T17:00:00Z"),
            ("Date: 1 Feb 20 12:00:00 PDT\r\n", "2020-02-01T19:00:00Z"),
            ("Date: 1 Feb 120 12:00:00 UT\r\n", "2020-02-01T12:00:00Z"),
            ("Date: 1 Feb 2020 12:00:00 XYZ\r\n", "2020-02-01T12:00:00Z"),
            ("Date: 1 Feb 2020 12:00:00\r\n", "2020-02-01T12:00:00Z"),
            ("Date: 1 Feb 2020 12:00:00 MDT\r\n", "2020-02-01T18:00:00Z"),
            ("Date: 1 Feb 2020 12:00:00 edt\r\n", "2020-02-01T16:00:00Z"),
            ("Date: 1 Feb 2020 12:00:00 PST\r\n", "2020-02-01T20:00:00Z"),
        ];
        for (header, expected) in cases {
            let message = format!("From: a@example.test\r\n{header}Subject: x\r\n\r\nbody\r\n");
            assert_eq!(date_header(message.as_bytes()), Some(utc(expected)), "{header}");
        }
    }

    #[test]
    fn the_date_header_is_only_looked_for_in_the_headers() {
        // No Date header before the blank line: the one in the body does not count.
        assert_eq!(
            date_header(b"From: a@example.test\r\n\r\nDate: Sat, 01 Feb 2020 12:34:56 +0100\r\n"),
            None
        );
        assert_eq!(date_header(b""), None);
        assert_eq!(date_header(b"Subject: only\r\n"), None);
        // Unparsable values.
        for header in [
            "Date: yesterday",
            "Date: 1 Feb 2020 25:00:00 +0000",
            "Date: 1 Feb 2020 12:00:00 +1",
        ] {
            assert_eq!(date_header(format!("{header}\r\n\r\n").as_bytes()), None, "{header}");
        }
        assert_eq!(date_header(b"Date: \xff\xfe\r\n\r\n"), None);
        // A header that starts after the scan limit is not found.
        let mut far = vec![b'x'; MAX_HEADER_SCAN_BYTES];
        far.extend_from_slice(b"\r\nDate: 1 Feb 2020 12:00:00 +0000\r\n\r\n");
        assert_eq!(date_header(&far), None);
    }

    #[test]
    fn the_first_date_header_wins() {
        let message = b"Date: 1 Feb 2020 12:00:00 +0000\r\nDate: 2 Feb 2021 12:00:00 +0000\r\n\r\n";
        assert_eq!(date_header(message), Some(utc("2020-02-01T12:00:00Z")));
    }

    #[test]
    fn resolution_prefers_server_then_header_then_fetch_time_and_records_the_origin() {
        let now = utc("2026-12-19T10:00:00Z");
        let message: &[u8] = b"Date: 1 Feb 2020 12:00:00 +0000\r\n\r\nbody";
        let server = utc("2019-01-01T00:00:00Z");

        let from_server = resolve_internal_date(ServerDate::Valid(server), Some(message), now);
        assert_eq!(
            from_server,
            InternalDate {
                at: server,
                origin: DateOrigin::Server
            }
        );

        for bad in [ServerDate::Missing, ServerDate::Nil, ServerDate::Invalid] {
            let from_header = resolve_internal_date(bad, Some(message), now);
            assert_eq!(
                from_header,
                InternalDate {
                    at: utc("2020-02-01T12:00:00Z"),
                    origin: DateOrigin::DateHeader
                }
            );
            let no_header = resolve_internal_date(bad, Some(b"Subject: x\r\n\r\n"), now);
            assert_eq!(
                no_header,
                InternalDate {
                    at: now,
                    origin: DateOrigin::FetchTime
                }
            );
            let no_message = resolve_internal_date(bad, None, now);
            assert_eq!(
                no_message,
                InternalDate {
                    at: now,
                    origin: DateOrigin::FetchTime
                }
            );
        }
    }
}
