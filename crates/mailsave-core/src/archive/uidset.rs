//! A compact text form for a set of UIDs: `3,7:9,15`.
//!
//! The journal's `scan_end` line lists the local UIDs that a completed scan
//! found to be absent from the source. A long-lived mailbox can have many of
//! those, so they are written the way IMAP itself writes UID sets: ascending,
//! comma-separated, with `a:b` for a run of consecutive numbers.
//!
//! Parsing returns ranges and never expands them, so a hostile line such as
//! `1:4294967295` costs sixteen bytes of memory, not sixteen gigabytes.

/// Formats UIDs as a set. The input may be in any order and contain
/// duplicates. An empty input gives an empty string.
pub(crate) fn format(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end.wrapping_add(1) && end != u32::MAX {
            i += 1;
            end = sorted[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&start.to_string());
        if end != start {
            out.push(':');
            out.push_str(&end.to_string());
        }
        i += 1;
    }
    out
}

/// Parses a set into inclusive ranges, in the order written.
///
/// Returns `None` for anything that [`format()`] would not produce in shape:
/// empty items, zero, non-digits, or a range whose end is below its start.
pub(crate) fn parse(text: &str) -> Option<Vec<(u32, u32)>> {
    if text.is_empty() {
        return Some(Vec::new());
    }
    text.split(',')
        .map(|item| {
            let (start, end) = match item.split_once(':') {
                Some((a, b)) => (number(a)?, number(b)?),
                None => {
                    let n = number(item)?;
                    (n, n)
                }
            };
            (start <= end).then_some((start, end))
        })
        .collect()
}

fn number(text: &str) -> Option<u32> {
    // `u32::from_str` accepts a leading plus sign; UIDs are digits only.
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| *n != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_runs_and_singles() {
        assert_eq!(format(&[]), "");
        assert_eq!(format(&[5]), "5");
        assert_eq!(format(&[9, 3, 8, 7, 15, 3]), "3,7:9,15");
        assert_eq!(format(&[1, 2]), "1:2");
        assert_eq!(format(&[u32::MAX - 1, u32::MAX]), "4294967294:4294967295");
    }

    #[test]
    fn parses_what_it_formats() {
        assert_eq!(parse(""), Some(vec![]));
        assert_eq!(parse("3,7:9,15"), Some(vec![(3, 3), (7, 9), (15, 15)]));
        assert_eq!(parse("1:4294967295"), Some(vec![(1, u32::MAX)]));
        let uids = [4, 5, 6, 10, 12, 13];
        assert_eq!(parse(&format(&uids)), Some(vec![(4, 6), (10, 10), (12, 13)]));
    }

    #[test]
    fn rejects_malformed_sets() {
        for bad in [
            "0",
            "1,",
            ",1",
            "1::2",
            "9:3",
            "a",
            "1:b",
            "+1",
            "4294967296",
            "1,,2",
            " 1",
            "1:2:3",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
