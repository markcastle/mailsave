//! Matching: which messages already at the destination might be the one
//! about to be restored.
//!
//! This is the cheap half of specification 9.3. From the metadata of the
//! destination folder (size, internal date, flags) it picks the messages
//! worth fetching and puts them in a stable order (MT-1, MT-2). The
//! expensive half, fetching a candidate and comparing its content, is the
//! engine's; only that comparison ever decides a match (ID-1). Nothing
//! here looks at a Message-ID: a header is a hint, and this code has
//! better ones.
//!
//! A destination message is a candidate when
//!
//! - its size is the archived message's size (a server that keeps bytes
//!   keeps the size), or
//! - its internal date is the archived message's date (a server that
//!   rewrites messages, as Exchange Online does, changes the size but
//!   keeps the date it was given), or
//! - the server gave neither size nor date for it, so there is no hint to
//!   go by and it has to be compared (the exhaustive fallback of MT-1).
//!
//! Multiplicity (MT-3) follows from the caller taking a matched message
//! out of the pool: three archived copies and two at the destination end
//! with two matches and one message added.

use crate::archive::Flags;
use crate::clock::Timestamp;

/// A destination message nobody has claimed, by its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Its UID.
    pub uid: u32,
    /// The size the server announced, if any.
    pub size: Option<u64>,
    /// Its internal date, if the server gave a usable one.
    pub date: Option<Timestamp>,
    /// Its flags.
    pub flags: Flags,
}

/// The archived message a match is wanted for.
#[derive(Debug, Clone, Copy)]
pub struct Wanted<'a> {
    /// Its exact size.
    pub size: u64,
    /// Its internal date.
    pub date: Timestamp,
    /// Its flags.
    pub flags: &'a Flags,
}

/// True if two flag sets are the same, ignoring `\Recent` (which belongs
/// to a session), the order, and letter case (servers treat flag names
/// without regard to case and some respell them).
#[must_use]
pub fn same_flags(a: &Flags, b: &Flags) -> bool {
    let normal = |flags: &Flags| -> Vec<String> {
        let mut all: Vec<String> = flags
            .iter()
            .filter(|flag| !flag.eq_ignore_ascii_case("\\Recent"))
            .map(str::to_ascii_lowercase)
            .collect();
        all.sort();
        all.dedup();
        all
    };
    normal(a) == normal(b)
}

/// The UIDs from `pool` worth comparing with `wanted`, best first: more
/// matching hints before fewer (size, then date, then flags), then the
/// lower UID. The order depends only on the inputs, so a rerun assigns
/// the same way.
#[must_use]
pub fn candidates_for(wanted: &Wanted<'_>, pool: &[Candidate]) -> Vec<u32> {
    let mut ranked: Vec<(u8, u32)> = pool
        .iter()
        .filter_map(|candidate| {
            let same_size = candidate.size == Some(wanted.size);
            let same_date = candidate.date == Some(wanted.date);
            let no_hints = candidate.size.is_none() && candidate.date.is_none();
            if !(same_size || same_date || no_hints) {
                return None;
            }
            let score = u8::from(same_size) * 4
                + u8::from(same_date) * 2
                + u8::from(same_flags(&candidate.flags, wanted.flags));
            Some((score, candidate.uid))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, uid)| uid).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_unix_seconds(seconds).unwrap()
    }

    fn candidate(uid: u32, size: Option<u64>, date: Option<i64>, flags: &[&str]) -> Candidate {
        Candidate {
            uid,
            size,
            date: date.map(at),
            flags: Flags::new(flags.iter().copied()).unwrap(),
        }
    }

    #[test]
    fn candidates_share_a_hint_and_the_best_come_first() {
        let seen = Flags::new(["\\Seen"]).unwrap();
        let wanted = Wanted {
            size: 100,
            date: at(1000),
            flags: &seen,
        };
        let pool = [
            candidate(1, Some(999), Some(5), &[]),            // nothing in common
            candidate(2, Some(100), Some(5), &[]),            // size
            candidate(3, Some(250), Some(1000), &[]),         // date (a rewriting server)
            candidate(4, Some(100), Some(1000), &[]),         // size and date
            candidate(5, Some(100), Some(1000), &["\\seen"]), // size, date and flags
            candidate(6, None, None, &[]),                    // no hints: must be compared
            candidate(7, Some(100), Some(1000), &["\\Seen", "\\Recent"]),
        ];
        assert_eq!(candidates_for(&wanted, &pool), [5, 7, 4, 2, 3, 6]);
        assert!(candidates_for(&wanted, &pool[..1]).is_empty());
    }

    #[test]
    fn flags_compare_as_sets_without_recent() {
        let flags = |all: &[&str]| Flags::new(all.iter().copied()).unwrap();
        assert!(same_flags(
            &flags(&["\\Seen", "work"]),
            &flags(&["work", "\\SEEN", "\\Recent"])
        ));
        assert!(same_flags(&flags(&["Work"]), &flags(&["work"])));
        assert!(!same_flags(&flags(&["Work"]), &flags(&["play"])));
        assert!(!same_flags(&flags(&["\\Seen"]), &flags(&[])));
    }
}
