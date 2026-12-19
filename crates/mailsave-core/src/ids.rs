//! Typed identifiers.
//!
//! Every kind of thing has its own ID type, so the compiler stops an account
//! ID being used as an archive ID, or a server's UID as a local one. Each type
//! validates its value once, in its constructor, and code that receives one
//! can rely on the invariant from then on.
//!
//! Three families live here:
//!
//! - **UUIDs** ([`AccountId`], [`ArchiveId`], [`RunId`]) for things the app
//!   creates and that must be unique across machines.
//! - **Row IDs** ([`FolderId`], [`MessageId`]) for rows of an archive's index.
//!   They are meaningful only inside that one archive.
//! - **Mail identities**: [`ObjectHash`] (the content identity: SHA-256 of the
//!   exact message bytes), [`LocalUid`] and [`LocalUidValidity`] (the stable
//!   identity an archive gives each stored occurrence), [`SourceUid`] and
//!   [`SourceEpoch`] (what the source server called it). The specification
//!   (section 9.2) forbids mixing these up, so they are separate types.

use std::fmt;
use std::num::NonZeroU32;

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Why an identifier was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    /// Text that should be a UUID is not one.
    #[error("\"{value}\" is not a valid {kind} (expected a UUID such as 123e4567-e89b-42d3-a456-426614174000)")]
    InvalidUuid {
        /// Which kind of ID was being parsed, for the message.
        kind: &'static str,
        /// The start of the rejected text.
        value: String,
    },
    /// Text that should be an object hash is not 64 lowercase hex digits.
    #[error("\"{0}\" is not a valid object hash (expected 64 lowercase hexadecimal digits)")]
    InvalidObjectHash(String),
    /// A UID or UIDVALIDITY of zero. IMAP reserves zero; valid values start at 1.
    #[error("{kind} must be between 1 and 4294967295, but 0 was given")]
    Zero {
        /// Which kind of number was being built, for the message.
        kind: &'static str,
    },
    /// An index row ID that is zero or negative.
    #[error("{kind} must be a positive row number, but {value} was given")]
    NotPositive {
        /// Which kind of ID was being built, for the message.
        kind: &'static str,
        /// The rejected value.
        value: i64,
    },
}

/// Keeps error messages short when the rejected input is huge or hostile.
fn excerpt(text: &str) -> String {
    text.chars().take(80).collect()
}

macro_rules! uuid_id {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Uuid);

        impl $name {
            /// Creates a new random (version 4) identifier.
            #[must_use]
            pub fn new_random() -> Self {
                Self(Uuid::new_v4())
            }

            /// Wraps an existing UUID.
            #[must_use]
            pub fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// Parses the canonical hyphenated form.
            ///
            /// # Errors
            ///
            /// [`IdError::InvalidUuid`] if the text is not a UUID.
            pub fn parse(text: &str) -> Result<Self, IdError> {
                // `Uuid::parse_str` also accepts braces, URNs and the form
                // without hyphens. Requiring the 36 character form means an
                // ID has one spelling on disk.
                match Uuid::parse_str(text) {
                    Ok(uuid) if text.len() == 36 => Ok(Self(uuid)),
                    _ => Err(IdError::InvalidUuid { kind: $kind, value: excerpt(text) }),
                }
            }

            /// The underlying UUID.
            #[must_use]
            pub fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            /// Lowercase hyphenated form, the same text [`Self::parse`] accepts.
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.as_hyphenated())
            }
        }
    };
}

uuid_id!(
    /// Identifies a saved mail account. Also used inside an archive to say
    /// which account a folder was backed up from.
    AccountId,
    "account ID"
);
uuid_id!(
    /// Identifies one archive directory. Written in its `manifest.json` and
    /// repeated in its index so a mismatched pair is detected.
    ArchiveId,
    "archive ID"
);
uuid_id!(
    /// Identifies one backup run. It is also the file name of that run's
    /// journal, which is safe because a UUID contains only hex digits and hyphens.
    RunId,
    "run ID"
);

uuid_id!(
    /// Identifies one job (a backup today; restores and migrations later)
    /// in the application database.
    JobId,
    "job ID"
);

macro_rules! row_id {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(i64);

        impl $name {
            /// Wraps a row number read from an index.
            ///
            /// # Errors
            ///
            /// [`IdError::NotPositive`] for zero or a negative number. SQLite
            /// assigns row IDs from 1 upward, so anything else is a damaged or
            /// hostile index.
            pub fn new(value: i64) -> Result<Self, IdError> {
                if value > 0 { Ok(Self(value)) } else { Err(IdError::NotPositive { kind: $kind, value }) }
            }

            /// The row number.
            #[must_use]
            pub fn get(self) -> i64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

row_id!(
    /// A row of the `folders` table of one archive's index.
    FolderId,
    "folder ID"
);
row_id!(
    /// A row of the `messages` table of one archive's index: one stored occurrence.
    MessageId,
    "message ID"
);

macro_rules! nonzero_u32 {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(NonZeroU32);

        impl $name {
            /// Validates and wraps a value.
            ///
            /// # Errors
            ///
            /// [`IdError::Zero`] if the value is 0.
            pub fn new(value: u32) -> Result<Self, IdError> {
                NonZeroU32::new(value).map(Self).ok_or(IdError::Zero { kind: $kind })
            }

            /// The value, always at least 1.
            #[must_use]
            pub fn get(self) -> u32 {
                self.0.get()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

nonzero_u32!(
    /// The UID an archive assigns to a stored occurrence within one folder.
    ///
    /// Local UIDs start at 1, only ever increase within a folder, and are
    /// never reused (specification AF-6). They are independent of the UIDs
    /// the source server used.
    LocalUid,
    "a local UID"
);
nonzero_u32!(
    /// The UIDVALIDITY an archive assigns to one of its folders. It is chosen
    /// when the folder is first stored and never changes.
    LocalUidValidity,
    "a local UIDVALIDITY"
);
nonzero_u32!(
    /// The UID a source server gave a message within one folder and epoch.
    SourceUid,
    "a source UID"
);

impl LocalUid {
    /// The first UID of every folder.
    pub const FIRST: LocalUid = LocalUid(NonZeroU32::MIN);

    /// The largest UID a folder can ever hold.
    pub const MAX: LocalUid = LocalUid(NonZeroU32::MAX);

    /// The UID after this one, or `None` when the folder's UID space is used
    /// up. Callers must treat `None` as an error: UIDs never wrap.
    #[must_use]
    pub fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

/// The UIDVALIDITY a source server reported for a folder ("epoch").
///
/// A source occurrence is only meaningful together with its epoch: when the
/// server changes this number, all earlier UIDs are void. The value is kept
/// exactly as the server sent it, including 0, which the IMAP standard forbids
/// but old servers have been seen to send. Reading tolerantly matters more
/// here than rejecting a mailbox someone needs to rescue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceEpoch(u32);

impl SourceEpoch {
    /// Wraps the UIDVALIDITY value a server reported.
    #[must_use]
    pub fn new(value: u32) -> Self {
        Self(value)
    }

    /// The value as the server sent it.
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for SourceEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The content identity of a message: the SHA-256 of its exact bytes.
///
/// Its text form is exactly 64 lowercase hexadecimal digits. That is the only
/// spelling accepted, because the text is used to build file names and a
/// second spelling of the same hash would be a second path to the same object.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectHash([u8; 32]);

impl ObjectHash {
    /// Wraps a raw SHA-256 digest.
    #[must_use]
    pub fn from_bytes(digest: [u8; 32]) -> Self {
        Self(digest)
    }

    /// Hashes a complete message held in memory.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    /// Parses 64 lowercase hex digits.
    ///
    /// # Errors
    ///
    /// [`IdError::InvalidObjectHash`] for any other length, uppercase digits
    /// or other characters.
    pub fn parse(text: &str) -> Result<Self, IdError> {
        crate::hex::decode(text)
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map(Self)
            .ok_or_else(|| IdError::InvalidObjectHash(excerpt(text)))
    }

    /// The raw digest.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The 64 character lowercase hex form.
    #[must_use]
    pub fn to_hex(&self) -> String {
        crate::hex::encode(&self.0)
    }
}

impl fmt::Display for ObjectHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for ObjectHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ObjectHash({})", self.to_hex())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_ids_round_trip_and_reject_other_spellings() {
        let id = AccountId::new_random();
        assert_eq!(AccountId::parse(&id.to_string()).unwrap(), id);
        assert_eq!(AccountId::from_uuid(id.as_uuid()), id);
        assert_ne!(ArchiveId::new_random(), ArchiveId::new_random());

        let text = "123e4567-e89b-42d3-a456-426614174000";
        assert_eq!(RunId::parse(text).unwrap().to_string(), text);
        for bad in [
            "",
            "not-a-uuid",
            "123e4567e89b42d3a456426614174000",
            "{123e4567-e89b-42d3-a456-426614174000}",
            "../../etc/passwd",
        ] {
            let error = RunId::parse(bad).unwrap_err();
            assert!(matches!(error, IdError::InvalidUuid { kind: "run ID", .. }), "{bad}");
        }
    }

    #[test]
    fn error_messages_do_not_echo_huge_input() {
        let huge = "x".repeat(10_000);
        assert!(ArchiveId::parse(&huge).unwrap_err().to_string().len() < 300);
        assert!(ObjectHash::parse(&huge).unwrap_err().to_string().len() < 300);
    }

    #[test]
    fn row_ids_must_be_positive() {
        assert_eq!(FolderId::new(7).unwrap().get(), 7);
        assert_eq!(MessageId::new(1).unwrap().to_string(), "1");
        assert!(matches!(FolderId::new(0), Err(IdError::NotPositive { value: 0, .. })));
        assert!(MessageId::new(-3).is_err());
    }

    #[test]
    fn uids_reject_zero_and_never_wrap() {
        assert!(matches!(LocalUid::new(0), Err(IdError::Zero { .. })));
        assert!(SourceUid::new(0).is_err());
        assert!(LocalUidValidity::new(0).is_err());
        assert_eq!(LocalUid::FIRST.get(), 1);
        assert_eq!(LocalUid::new(41).unwrap().checked_next().unwrap().get(), 42);
        assert_eq!(LocalUid::MAX.get(), u32::MAX);
        assert_eq!(LocalUid::MAX.checked_next(), None);
        assert_eq!(SourceUid::new(9).unwrap().to_string(), "9");
        assert_eq!(LocalUidValidity::new(5).unwrap().get(), 5);
    }

    #[test]
    fn source_epoch_keeps_whatever_the_server_sent() {
        assert_eq!(SourceEpoch::new(0).get(), 0);
        assert_eq!(SourceEpoch::new(u32::MAX).to_string(), "4294967295");
    }

    #[test]
    fn object_hash_matches_a_known_sha256() {
        // The well-known digest of the empty input.
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let hash = ObjectHash::of(b"");
        assert_eq!(hash.to_hex(), empty);
        assert_eq!(hash.to_string(), empty);
        assert_eq!(ObjectHash::parse(empty).unwrap(), hash);
        assert_eq!(ObjectHash::from_bytes(*hash.as_bytes()), hash);
        assert_eq!(format!("{hash:?}"), format!("ObjectHash({empty})"));
        assert_ne!(ObjectHash::of(b"a\r\n"), ObjectHash::of(b"a\n"));
    }

    #[test]
    fn object_hash_has_exactly_one_spelling() {
        let upper = "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855";
        for bad in [
            upper,
            "",
            "abc",
            &"0".repeat(63),
            &"0".repeat(65),
            &"g".repeat(64),
            "../../../x",
        ] {
            assert!(
                matches!(ObjectHash::parse(bad), Err(IdError::InvalidObjectHash(_))),
                "{bad}"
            );
        }
    }
}
