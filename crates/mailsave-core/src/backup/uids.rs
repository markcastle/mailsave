//! A set of source UIDs, kept as ranges.
//!
//! A plan captures the UIDs of every folder (RR-1). A mailbox that was
//! never tidied has them in long unbroken runs, so the set is held, and
//! written into the plan, as the ranges IMAP itself uses: `1:5000,5002`.
//! Membership is a binary search over the ranges.

use crate::archive::uidset;
use crate::ids::SourceUid;

/// An immutable set of UIDs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UidSet {
    /// Inclusive ranges, ascending, not touching or overlapping.
    ranges: Vec<(u32, u32)>,
    len: u64,
}

impl UidSet {
    /// Builds a set from UIDs in any order; duplicates collapse.
    #[must_use]
    pub fn from_uids(uids: &[SourceUid]) -> Self {
        let mut sorted: Vec<u32> = uids.iter().map(|uid| uid.get()).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for uid in &sorted {
            match ranges.last_mut() {
                Some((_, end)) if *end != u32::MAX && *end + 1 == *uid => *end = *uid,
                _ => ranges.push((*uid, *uid)),
            }
        }
        Self {
            ranges,
            len: sorted.len() as u64,
        }
    }

    /// Parses the text form written by [`UidSet::to_text`]. Returns `None`
    /// for anything else: text that is not a UID set, or ranges that are
    /// out of order or overlap.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let ranges = uidset::parse(text)?;
        let mut len = 0u64;
        let mut previous_end: Option<u32> = None;
        for (start, end) in &ranges {
            if previous_end.is_some_and(|previous| *start <= previous) {
                return None;
            }
            previous_end = Some(*end);
            len += u64::from(end - start) + 1;
        }
        Some(Self { ranges, len })
    }

    /// The set as text: ascending, `a:b` for runs, comma-separated.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (start, end) in &self.ranges {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(&start.to_string());
            if end != start {
                out.push(':');
                out.push_str(&end.to_string());
            }
        }
        out
    }

    /// True if `uid` is in the set.
    #[must_use]
    pub fn contains(&self, uid: SourceUid) -> bool {
        let uid = uid.get();
        let index = self.ranges.partition_point(|(_, end)| *end < uid);
        self.ranges.get(index).is_some_and(|(start, _)| *start <= uid)
    }

    /// The UIDs in ascending order.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.ranges.iter().flat_map(|(start, end)| *start..=*end)
    }

    /// How many UIDs are in the set.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// True for the empty set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// True if `uid` is in `sorted`, which must be ascending.
#[must_use]
pub(crate) fn contains_sorted(sorted: &[SourceUid], uid: SourceUid) -> bool {
    sorted.binary_search(&uid).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uids(list: &[u32]) -> Vec<SourceUid> {
        list.iter().map(|n| SourceUid::new(*n).unwrap()).collect()
    }

    fn uid(n: u32) -> SourceUid {
        SourceUid::new(n).unwrap()
    }

    #[test]
    fn a_set_round_trips_through_its_text_and_answers_membership() {
        let set = UidSet::from_uids(&uids(&[9, 1, 2, 3, 7, 7, 15, 8]));
        assert_eq!(set.to_text(), "1:3,7:9,15");
        assert_eq!(set.len(), 7);
        assert!(!set.is_empty());
        for present in [1, 2, 3, 7, 8, 9, 15] {
            assert!(set.contains(uid(present)), "{present}");
        }
        for absent in [4, 6, 10, 14, 16, u32::MAX] {
            assert!(!set.contains(uid(absent)), "{absent}");
        }
        assert_eq!(UidSet::parse(&set.to_text()).unwrap(), set);
        assert_eq!(set.iter().collect::<Vec<u32>>(), [1, 2, 3, 7, 8, 9, 15]);
    }

    #[test]
    fn the_empty_set_and_the_edges_of_the_range() {
        let empty = UidSet::from_uids(&[]);
        assert!(empty.is_empty());
        assert_eq!(empty.to_text(), "");
        assert_eq!(UidSet::parse("").unwrap(), empty);
        assert!(!empty.contains(uid(1)));
        let top = UidSet::from_uids(&uids(&[u32::MAX - 1, u32::MAX]));
        assert_eq!(top.to_text(), format!("{}:{}", u32::MAX - 1, u32::MAX));
        assert!(top.contains(uid(u32::MAX)));
        assert_eq!(UidSet::parse("1:4294967295").unwrap().len(), u64::from(u32::MAX));
    }

    #[test]
    fn text_that_is_not_an_ordered_set_is_refused() {
        for bad in ["x", "0", "3:1", "1,,2", "5,3", "1:5,5:9", "1:5,2"] {
            assert!(UidSet::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn sorted_lists_are_searched() {
        let list = uids(&[2, 4, 8]);
        assert!(contains_sorted(&list, uid(4)));
        assert!(!contains_sorted(&list, uid(5)));
    }
}
