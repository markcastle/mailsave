//! Release version numbers: `major.minor.patch`, nothing else.
//!
//! MailSave's tags are `v0.3.0` and its updaters only ever move to a higher
//! number, so a version is three whole numbers compared as numbers (0.10.0
//! comes after 0.9.0). Pre-release suffixes such as `-beta.1` are refused on
//! purpose: the updaters would not know how to order them, and a release is
//! either out or it is not.

use std::fmt;
use std::str::FromStr;

/// A release number such as `0.3.0`.
///
/// Ordering is numeric, field by field, which is exactly the order the
/// updaters use to decide whether something is newer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version {
    /// Changes only by choice (leaving 0.x is a judgement no rule can make).
    pub major: u64,
    /// Goes up when the changelog lists something Added or Removed.
    pub minor: u64,
    /// Goes up when the changelog lists only changes and fixes.
    pub patch: u64,
}

/// Text that is not a `major.minor.patch` version.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("\"{0}\" is not a version. Use major.minor.patch, such as 0.9.0.")]
pub struct NotAVersion(pub String);

impl Version {
    /// The version with no releases before it: `0.0.0`.
    pub const ZERO: Version = Version {
        major: 0,
        minor: 0,
        patch: 0,
    };

    /// The next minor release: `0.2.7` becomes `0.3.0`.
    #[must_use]
    pub fn next_minor(self) -> Version {
        Version {
            major: self.major,
            minor: self.minor + 1,
            patch: 0,
        }
    }

    /// The next patch release: `0.2.7` becomes `0.2.8`.
    #[must_use]
    pub fn next_patch(self) -> Version {
        Version {
            patch: self.patch + 1,
            ..self
        }
    }

    /// The highest version among lines of git tags such as `v0.9.0`.
    /// Lines that are not version tags (`nightly`, `v1.0`) are ignored.
    /// [`Version::ZERO`] when there are none, so the first release counts
    /// up from nothing.
    pub fn highest_tag(tags: &str) -> Version {
        tags.lines()
            .filter_map(|tag| tag.trim().strip_prefix('v')?.parse().ok())
            .max()
            .unwrap_or(Version::ZERO)
    }
}

impl FromStr for Version {
    type Err = NotAVersion;

    /// Reads `1.2.3`. Leading `v`, signs, spaces, missing or extra parts
    /// and suffixes are all refused, so a typo never becomes a release.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        };
        let parts: Vec<&str> = text.split('.').collect();
        match parts.as_slice() {
            [a, b, c] => match (number(a), number(b), number(c)) {
                (Some(major), Some(minor), Some(patch)) => Ok(Version { major, minor, patch }),
                _ => Err(NotAVersion(text.to_string())),
            },
            _ => Err(NotAVersion(text.to_string())),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn versions_read_and_print_the_same() {
        assert_eq!(
            v("0.12.3"),
            Version {
                major: 0,
                minor: 12,
                patch: 3
            }
        );
        assert_eq!(v("10.0.1").to_string(), "10.0.1");
        assert_eq!(Version::default(), Version::ZERO);
    }

    #[test]
    fn anything_but_three_numbers_is_refused() {
        for bad in [
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "1.2.x",
            "1..3",
            "+1.2.3",
            "",
            " 1.2.3",
            "1.2.3-beta",
            "99999999999999999999.0.0",
        ] {
            let err = bad.parse::<Version>().unwrap_err();
            assert_eq!(err, NotAVersion(bad.to_string()));
        }
        assert_eq!(
            "two".parse::<Version>().unwrap_err().to_string(),
            "\"two\" is not a version. Use major.minor.patch, such as 0.9.0."
        );
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert!(v("0.2.1") > v("0.2.0"));
    }

    #[test]
    fn the_next_numbers_follow_the_rule() {
        assert_eq!(v("0.2.7").next_minor(), v("0.3.0"));
        assert_eq!(v("0.2.7").next_patch(), v("0.2.8"));
        assert_eq!(v("1.9.0").next_minor(), v("1.10.0"));
    }

    #[test]
    fn the_highest_tag_is_found_among_odd_ones() {
        assert_eq!(Version::highest_tag("v0.9.0\nv0.10.0\nv0.2.1\n"), v("0.10.0"));
        assert_eq!(
            Version::highest_tag("v1.0.0\nnightly\nv1.0\n0.99.99\nv0.99.99"),
            v("1.0.0")
        );
        assert_eq!(Version::highest_tag(""), Version::ZERO);
    }
}
