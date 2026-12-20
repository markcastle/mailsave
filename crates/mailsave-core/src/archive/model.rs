//! The plain data an archive stores and returns.
//!
//! These are the nouns of the archive: folders, message occurrences, backup
//! runs. They carry no behaviour beyond validating themselves and converting
//! to and from their text forms. The same types are used by the repository
//! traits, by the SQLite index and by the journal, so a value means the same
//! thing at every layer.
//!
//! # Three identities, kept apart (specification 9.2)
//!
//! - [`SourceOccurrence`] is where a message sat on the source server:
//!   epoch (UIDVALIDITY) and UID, within a folder.
//! - [`crate::ids::ObjectHash`] is what the message is: the hash of its bytes.
//! - [`crate::ids::LocalUid`] is where the occurrence sits in the archive.
//!
//! Two occurrences with the same bytes are two [`MessageRecord`]s that share
//! one object. Nothing here merges them (AF-5).
//!
//! # Limits
//!
//! Everything read from a server or an archive is untrusted, so every text
//! and byte field has a maximum size, listed as constants below. A value over
//! its limit is rejected with an error, never shortened (SE-6).

use std::collections::BTreeSet;
use std::fmt;

use super::error::{ArchiveError, invalid};
use crate::accounts::Account;
use crate::clock::Timestamp;
use crate::ids::{
    AccountId, FolderId, LocalUid, LocalUidValidity, MessageId, ObjectHash, RunId, SourceEpoch, SourceUid,
};
use crate::security::SecurityProfileKind;

/// Longest folder wire name and folder display name, in bytes.
pub const MAX_FOLDER_NAME_BYTES: usize = 4096;
/// Longest single flag, keyword or folder attribute, in bytes.
pub const MAX_FLAG_BYTES: usize = 255;
/// Most flags and keywords on one message, or attributes on one folder.
pub const MAX_FLAGS: usize = 256;
/// Longest Message-ID hint, in bytes.
pub const MAX_MESSAGE_ID_HINT_BYTES: usize = 1024;
/// Longest account label, host or user name stored in an archive, in bytes.
pub const MAX_ACCOUNT_FIELD_BYTES: usize = 1024;
/// Longest single warning or error text stored with a run, in bytes.
pub const MAX_NOTE_BYTES: usize = 2000;
/// Most warnings stored with one run. A run with more should summarise them.
pub const MAX_WARNINGS: usize = 1000;

/// Checks a text field: not over `max` bytes, and optionally not empty.
fn bounded(field: &'static str, value: &str, max: usize, allow_empty: bool) -> Result<(), ArchiveError> {
    if value.len() > max {
        Err(invalid(
            field,
            format!("it is {} bytes long and the limit is {max}", value.len()),
        ))
    } else if value.is_empty() && !allow_empty {
        Err(invalid(field, "it is empty"))
    } else {
        Ok(())
    }
}

/// A folder's name exactly as the server sent it, as bytes.
///
/// Old servers send names that are neither valid modified UTF-7 nor UTF-8
/// (LG-6). The archive therefore identifies a folder by these bytes and keeps
/// a separate, possibly lossy, display name for people.
///
/// Invariant: not empty, at most [`MAX_FOLDER_NAME_BYTES`] long.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FolderWireName(Vec<u8>);

impl FolderWireName {
    /// Validates and wraps the bytes.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::InvalidValue`] if empty or too long.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, ArchiveError> {
        let bytes = bytes.into();
        if bytes.is_empty() {
            return Err(invalid("folder name", "it is empty"));
        }
        if bytes.len() > MAX_FOLDER_NAME_BYTES {
            let len = bytes.len();
            return Err(invalid(
                "folder name",
                format!("it is {len} bytes long and the limit is {MAX_FOLDER_NAME_BYTES}"),
            ));
        }
        Ok(Self(bytes))
    }

    /// The bytes as the server sent them.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Lowercase hex of the bytes: the form used in the journal.
    #[must_use]
    pub fn to_hex(&self) -> String {
        crate::hex::encode(&self.0)
    }

    /// Parses the form produced by [`FolderWireName::to_hex`].
    ///
    /// # Errors
    ///
    /// [`ArchiveError::InvalidValue`] if the text is not lowercase hex or the
    /// decoded name is empty or too long.
    pub fn from_hex(text: &str) -> Result<Self, ArchiveError> {
        if text.len() > MAX_FOLDER_NAME_BYTES * 2 {
            return Err(invalid("folder name", "it is too long"));
        }
        let bytes = crate::hex::decode(text).ok_or_else(|| invalid("folder name", "it is not lowercase hex"))?;
        Self::new(bytes)
    }
}

impl fmt::Debug for FolderWireName {
    /// Shows the name with non-printable bytes escaped, for logs and tests.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FolderWireName(\"{}\")", self.0.escape_ascii())
    }
}

/// A set of IMAP flags and keywords such as `\Seen` or `$Forwarded`. The same
/// shape is used for folder attributes such as `\Noselect`.
///
/// Each entry is kept exactly as the server spelled it. The set is ordered
/// and has no duplicates, so two equal sets always have the same text form.
///
/// Invariant: at most [`MAX_FLAGS`] entries; each is 1 to [`MAX_FLAG_BYTES`]
/// bytes with no whitespace or control characters. That last rule is what
/// makes the space-separated text form unambiguous.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flags(BTreeSet<String>);

impl Flags {
    /// The empty set.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds a set from individual flags. Duplicates collapse.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::InvalidValue`] if a flag is empty, too long, or
    /// contains whitespace or a control character, or there are too many.
    pub fn new<I, S>(flags: I) -> Result<Self, ArchiveError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut set = BTreeSet::new();
        for flag in flags {
            let flag = flag.into();
            bounded("flag", &flag, MAX_FLAG_BYTES, false)?;
            if flag.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(invalid("flag", "it contains a space or control character"));
            }
            set.insert(flag);
            if set.len() > MAX_FLAGS {
                return Err(invalid("flag list", format!("it has more than {MAX_FLAGS} entries")));
            }
        }
        Ok(Self(set))
    }

    /// The flags in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// True if the exact flag is in the set.
    #[must_use]
    pub fn contains(&self, flag: &str) -> bool {
        self.0.contains(flag)
    }

    /// True if there are no flags.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The flags separated by single spaces: the form stored in the index.
    #[must_use]
    pub fn to_text(&self) -> String {
        self.iter().collect::<Vec<_>>().join(" ")
    }

    /// Parses the form produced by [`Flags::to_text`].
    ///
    /// # Errors
    ///
    /// As [`Flags::new`].
    pub fn parse_text(text: &str) -> Result<Self, ArchiveError> {
        Self::new(text.split(' ').filter(|flag| !flag.is_empty()))
    }

    /// The flags as owned strings in sorted order: the form used in the journal.
    #[must_use]
    pub fn to_vec(&self) -> Vec<String> {
        self.0.iter().cloned().collect()
    }
}

/// Declares an enum whose variants each have one stable text identifier, with
/// `as_str` and `parse`. The identifiers are part of the archive format.
macro_rules! text_enum {
    ($(#[$doc:meta])* $name:ident, $field:literal, { $($(#[$vdoc:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vdoc])* $variant),+
        }

        impl $name {
            /// The identifier stored in the index and the journal.
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            /// Parses the identifier produced by `as_str`.
            ///
            /// # Errors
            ///
            /// [`ArchiveError::InvalidValue`] for any other text.
            pub fn parse(text: &str) -> Result<Self, ArchiveError> {
                match text {
                    $($text => Ok(Self::$variant),)+
                    other => {
                        let shown: String = other.chars().take(40).collect();
                        Err(invalid($field, format!("\"{shown}\" is not a known value")))
                    }
                }
            }
        }
    };
}

text_enum!(
    /// A folder's special-use role (RFC 6154), when the server declared one.
    SpecialUse, "special-use role", {
        /// All messages (Gmail's "All Mail").
        All => "all",
        /// The archive folder.
        Archive => "archive",
        /// Drafts.
        Drafts => "drafts",
        /// Flagged or starred messages.
        Flagged => "flagged",
        /// Junk or spam.
        Junk => "junk",
        /// Sent mail.
        Sent => "sent",
        /// Deleted items.
        Trash => "trash",
    }
);

text_enum!(
    /// Where a message's internal date came from (LG-5).
    DateOrigin, "internal date origin", {
        /// The server's `INTERNALDATE`.
        Server => "server",
        /// The message's `Date` header, because the server gave no usable date.
        DateHeader => "date_header",
        /// The time of the fetch, because nothing better existed.
        FetchTime => "fetch_time",
    }
);

text_enum!(
    /// Whether an occurrence was on the source at the last completed scan.
    SourcePresence, "source presence", {
        /// Seen at the last completed scan of its folder, or stored since.
        Present => "present",
        /// A completed scan did not find it. Its bytes are kept (RR-3).
        Absent => "absent",
    }
);

text_enum!(
    /// What a backup run set out to cover.
    BackupScope, "backup scope", {
        /// Every selectable folder of the account.
        AllSelectableFolders => "all_selectable",
        /// Only the folders the user picked.
        SelectedFolders => "selected_folders",
    }
);

text_enum!(
    /// The state of a backup run as recorded in the archive.
    RunStatus, "run status", {
        /// Open. Also what a run looks like if the process died during it,
        /// until the archive is next opened for writing.
        Running => "running",
        /// Finished with nothing to report.
        Completed => "completed",
        /// Finished, with warnings, failed messages or failed folders.
        CompletedWithWarnings => "completed_with_warnings",
        /// Stopped by an error.
        Failed => "failed",
        /// Stopped by the user.
        Cancelled => "cancelled",
        /// Never finished: the process ended or the archive was closed first.
        Interrupted => "interrupted",
    }
);

text_enum!(
    /// The state of one folder's scan within a run.
    ScanStatus, "scan status", {
        /// In progress.
        Scanning => "scanning",
        /// The folder's inventory was read in full.
        Completed => "completed",
        /// The scan stopped with an error. Nothing was marked absent.
        Failed => "failed",
        /// The run ended before the scan did. Nothing was marked absent.
        Interrupted => "interrupted",
    }
);

/// A message's internal date and how it was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InternalDate {
    /// The instant, in UTC. The original time zone offset is not kept.
    pub at: Timestamp,
    /// Where the value came from.
    pub origin: DateOrigin,
}

/// Where a message sat on the source server, within one folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceOccurrence {
    /// The folder's UIDVALIDITY when the message was seen.
    pub epoch: SourceEpoch,
    /// The message's UID under that epoch.
    pub uid: SourceUid,
}

/// The account a set of archived folders came from. No secrets (AF-1).
///
/// Invariant: label, host and user name are non-empty, bounded and free of
/// control characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedAccount {
    id: AccountId,
    label: String,
    host: String,
    port: u16,
    username: String,
}

impl ArchivedAccount {
    /// Validates and builds the record.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::InvalidValue`] if a text field is empty, over
    /// [`MAX_ACCOUNT_FIELD_BYTES`] or contains a control character.
    pub fn new(id: AccountId, label: &str, host: &str, port: u16, username: &str) -> Result<Self, ArchiveError> {
        for (field, value) in [
            ("account label", label),
            ("account host", host),
            ("account user name", username),
        ] {
            bounded(field, value, MAX_ACCOUNT_FIELD_BYTES, false)?;
            if value.chars().any(char::is_control) {
                return Err(invalid(field, "it contains a control character"));
            }
        }
        Ok(Self {
            id,
            label: label.to_owned(),
            host: host.to_owned(),
            port,
            username: username.to_owned(),
        })
    }

    /// Describes a saved account for storage in an archive.
    ///
    /// # Errors
    ///
    /// Never for a valid [`Account`], whose own limits are tighter; the
    /// `Result` is kept so the two constructors have one shape.
    pub fn from_account(account: &Account) -> Result<Self, ArchiveError> {
        Self::new(
            account.id(),
            account.display_name(),
            account.host().as_str(),
            account.port(),
            account.username(),
        )
    }

    /// The account's ID.
    #[must_use]
    pub fn id(&self) -> AccountId {
        self.id
    }

    /// The label shown for the account.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The server host the mail came from.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The server port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The login name used.
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }
}

/// A folder as observed on the source, ready to be stored or updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFolder {
    /// The exact wire name. This is the folder's identity within its account.
    pub wire_name: FolderWireName,
    /// A name for people. May be a lossy decode of the wire name.
    pub display_name: String,
    /// The hierarchy delimiter, or `None` if the server reported none.
    pub delimiter: Option<char>,
    /// The folder's attributes, such as `\Noselect` or `\HasChildren`.
    pub attributes: Flags,
    /// The special-use role, if the server declared one.
    pub special_use: Option<SpecialUse>,
}

impl NewFolder {
    /// Checks the fields that have no validating type of their own.
    pub(crate) fn validate(&self) -> Result<(), ArchiveError> {
        bounded("folder display name", &self.display_name, MAX_FOLDER_NAME_BYTES, false)
    }
}

/// A folder as stored in an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRecord {
    /// The folder's row in this archive.
    pub id: FolderId,
    /// The archived account it belongs to.
    pub account_id: AccountId,
    /// The exact wire name.
    pub wire_name: FolderWireName,
    /// The name for people.
    pub display_name: String,
    /// The hierarchy delimiter.
    pub delimiter: Option<char>,
    /// The folder's attributes as last observed.
    pub attributes: Flags,
    /// The special-use role as last observed.
    pub special_use: Option<SpecialUse>,
    /// The archive's own UIDVALIDITY for this folder. Never changes.
    pub local_uidvalidity: LocalUidValidity,
    /// The UID the next new occurrence will get, or `None` when the folder's
    /// UID space is used up.
    pub next_local_uid: Option<LocalUid>,
    /// When the folder was first stored.
    pub created_at: Timestamp,
}

/// A message occurrence observed on the source, ready to be recorded. The
/// bytes themselves are stored separately and referred to by hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOccurrence {
    /// Where it sat on the source.
    pub source: SourceOccurrence,
    /// Its internal date.
    pub internal_date: InternalDate,
    /// Its flags and keywords, exactly as observed (IM-10).
    pub flags: Flags,
    /// Its Message-ID header, if any. A search hint only, never a key (ID-1).
    pub message_id_hint: Option<String>,
}

impl NewOccurrence {
    /// Checks the fields that have no validating type of their own.
    pub(crate) fn validate(&self) -> Result<(), ArchiveError> {
        match &self.message_id_hint {
            Some(hint) => bounded("Message-ID hint", hint, MAX_MESSAGE_ID_HINT_BYTES, true),
            None => Ok(()),
        }
    }
}

/// One stored occurrence of a message in an archived folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRecord {
    /// The occurrence's row in this archive.
    pub id: MessageId,
    /// The folder it is in.
    pub folder_id: FolderId,
    /// The hash of its bytes, which names its `.eml` file.
    pub object_hash: ObjectHash,
    /// The size of its bytes.
    pub byte_length: u64,
    /// Its stable UID within the archived folder.
    pub local_uid: LocalUid,
    /// Where it was last seen on the source.
    pub source: SourceOccurrence,
    /// Its internal date.
    pub internal_date: InternalDate,
    /// Its flags as last observed.
    pub flags: Flags,
    /// Its Message-ID header, if recorded.
    pub message_id_hint: Option<String>,
    /// When it was first stored.
    pub first_seen_at: Timestamp,
    /// When it was last stored, re-bound or confirmed by a completed scan.
    pub last_seen_at: Timestamp,
    /// Whether the last completed scan of its folder found it.
    pub source_presence: SourcePresence,
    /// The backup run that first stored this occurrence.
    pub stored_by_run: RunId,
}

/// The size of one archived folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FolderTotals {
    /// Occurrences stored in the folder.
    pub messages: u64,
    /// Of those, how many the source still had at the folder's last
    /// completed scan.
    pub present: u64,
    /// Of those, how many a completed scan no longer found on the source.
    /// Their bytes are kept (RR-3).
    pub absent: u64,
    /// The bytes of all of them, counting a message once per occurrence.
    pub bytes: u64,
}

/// What a caller supplies to open a backup run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRun {
    /// The account being backed up. Stored or updated in the archive.
    pub account: ArchivedAccount,
    /// What the run sets out to cover.
    pub scope: BackupScope,
    /// The security profile of the connection, for the record (SEC-5).
    pub security_profile: SecurityProfileKind,
}

/// How a caller may end a run. `Running` and `Interrupted` are not choices:
/// the archive assigns those itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalRunStatus {
    /// Everything in scope was handled.
    Completed,
    /// Stopped by an error.
    Failed,
    /// Stopped by the user.
    Cancelled,
}

/// What a caller reports when ending a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    /// How the run ended.
    pub status: FinalRunStatus,
    /// Whether the caller listed and scanned every folder in scope. The
    /// archive lowers this to `false` if any scan of the run did not complete.
    pub inventory_complete: bool,
    /// Anything the user should be told. Each at most [`MAX_NOTE_BYTES`].
    pub warnings: Vec<String>,
}

impl RunOutcome {
    pub(crate) fn validate(&self) -> Result<(), ArchiveError> {
        if self.warnings.len() > MAX_WARNINGS {
            return Err(invalid(
                "warning list",
                format!("it has more than {MAX_WARNINGS} entries; summarise them"),
            ));
        }
        self.warnings
            .iter()
            .try_for_each(|warning| bounded("warning", warning, MAX_NOTE_BYTES, false))
    }
}

/// Message counts for a folder scan or a whole run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunCounts {
    /// New occurrences stored.
    pub messages_stored: u64,
    /// Bytes of those new occurrences.
    pub bytes_stored: u64,
    /// Occurrences confirmed present by completed scans.
    pub messages_present: u64,
    /// Occurrences that completed scans found absent from the source.
    pub messages_absent: u64,
    /// Messages the source listed that could not be fetched or stored.
    pub messages_failed: u64,
}

/// A backup run as recorded in an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRunRecord {
    /// The run's ID, also its journal's file name.
    pub id: RunId,
    /// The run's position in the archive's history, starting at 1.
    pub sequence: u64,
    /// The account that was backed up.
    pub account_id: AccountId,
    /// When the run was opened.
    pub started_at: Timestamp,
    /// When it was ended, or `None` if it never was.
    pub finished_at: Option<Timestamp>,
    /// What it set out to cover.
    pub scope: BackupScope,
    /// How it ended.
    pub status: RunStatus,
    /// True only if every folder in scope was scanned to completion.
    pub inventory_complete: bool,
    /// Totals over the run's folder scans.
    pub counts: RunCounts,
    /// What the user should be told.
    pub warnings: Vec<String>,
    /// The security profile the connection used.
    pub security_profile: SecurityProfileKind,
}

/// One folder's scan within a run: the per-run coverage record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFolderRecord {
    /// The run.
    pub run_id: RunId,
    /// The folder.
    pub folder_id: FolderId,
    /// The source's UIDVALIDITY when the scan began.
    pub captured_epoch: SourceEpoch,
    /// How many UIDs the source listed. Zero until the scan completes.
    pub uid_count: u64,
    /// The lowest UID the source listed, if any.
    pub lowest_uid: Option<SourceUid>,
    /// The highest UID the source listed, if any.
    pub highest_uid: Option<SourceUid>,
    /// How the scan ended.
    pub status: ScanStatus,
    /// The scan's counts.
    pub counts: RunCounts,
    /// The error text, for a failed scan.
    pub error: Option<String>,
}

/// How a folder scan ended.
///
/// Only [`FolderScanOutcome::Completed`] carries the list of UIDs the source
/// reported, and only that list can cause occurrences to be marked absent. A
/// failed scan has no list to give, so it cannot mark anything (AF-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderScanOutcome {
    /// The folder's inventory was read in full.
    Completed {
        /// Every UID the source listed for the captured epoch, in any order.
        present: Vec<SourceUid>,
        /// How many of those could not be fetched or stored.
        messages_failed: u64,
    },
    /// The scan stopped early.
    Failed {
        /// Why, in words for the report. At most [`MAX_NOTE_BYTES`].
        error: String,
    },
}

/// Where the bytes of a [`StoredObject`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectOrigin {
    /// Written by this call.
    Written,
    /// Already stored and indexed. The existing file was checked and reused.
    AlreadyStored,
    /// Already on disk but unknown to the index: left by an earlier write
    /// that stopped before its index commit. Checked and adopted.
    AdoptedOrphan,
}

/// Proof that an object is durably in the archive's object store.
///
/// Only [`super::ArchiveWriter::put_object`] creates one, after the file has
/// been synced and published. Recording an occurrence requires one, which is
/// how "never index a message before its bytes are durable" is enforced by
/// the type system (specification, Durable writes, step 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredObject {
    pub(crate) hash: ObjectHash,
    pub(crate) byte_length: u64,
    pub(crate) origin: ObjectOrigin,
}

impl StoredObject {
    /// The hash of the stored bytes.
    #[must_use]
    pub fn hash(&self) -> ObjectHash {
        self.hash
    }

    /// The number of stored bytes.
    #[must_use]
    pub fn byte_length(&self) -> u64 {
        self.byte_length
    }

    /// Whether the bytes were written now or found already present.
    #[must_use]
    pub fn origin(&self) -> ObjectOrigin {
        self.origin
    }
}

/// What recording an occurrence did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// A new occurrence was stored under a new local UID.
    Stored {
        /// The UID it was given.
        local_uid: LocalUid,
    },
    /// The source's epoch changed and this message was matched by content to
    /// an occurrence stored under an earlier epoch. That occurrence keeps its
    /// local UID and now points at the new source identity (AF-11).
    Rebound {
        /// The UID of the existing occurrence.
        local_uid: LocalUid,
    },
    /// This exact source occurrence was already recorded with the same bytes.
    /// Its flags were refreshed if they had changed.
    AlreadyPresent {
        /// The UID of the existing occurrence.
        local_uid: LocalUid,
    },
}

impl Recorded {
    /// The local UID of the occurrence, whichever way it was recorded.
    #[must_use]
    pub fn local_uid(&self) -> LocalUid {
        match self {
            Self::Stored { local_uid } | Self::Rebound { local_uid } | Self::AlreadyPresent { local_uid } => *local_uid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_are_bytes_with_a_hex_form() {
        let name = FolderWireName::new(b"Caf\xe9/\x00x".to_vec()).unwrap();
        assert_eq!(name.as_bytes(), b"Caf\xe9/\x00x");
        assert_eq!(name.to_hex(), "436166e92f0078");
        assert_eq!(FolderWireName::from_hex(&name.to_hex()).unwrap(), name);
        assert_eq!(format!("{name:?}"), r#"FolderWireName("Caf\xe9/\x00x")"#);
        assert!(FolderWireName::new(Vec::new()).is_err());
        assert!(FolderWireName::new(vec![b'a'; MAX_FOLDER_NAME_BYTES]).is_ok());
        assert!(FolderWireName::new(vec![b'a'; MAX_FOLDER_NAME_BYTES + 1]).is_err());
        assert!(FolderWireName::from_hex("").is_err());
        assert!(FolderWireName::from_hex("4G").is_err());
        assert!(FolderWireName::from_hex(&"61".repeat(MAX_FOLDER_NAME_BYTES + 1)).is_err());
    }

    #[test]
    fn flags_are_a_sorted_set_with_a_text_form() {
        let flags = Flags::new(["\\Seen", "$Forwarded", "\\Seen", "\\Flagged"]).unwrap();
        assert_eq!(flags.to_text(), "$Forwarded \\Flagged \\Seen");
        assert_eq!(flags.to_vec(), ["$Forwarded", "\\Flagged", "\\Seen"]);
        assert!(flags.contains("\\Seen"));
        assert!(!flags.contains("\\seen"));
        assert!(!flags.is_empty());
        assert_eq!(Flags::parse_text(&flags.to_text()).unwrap(), flags);
        assert_eq!(Flags::parse_text("").unwrap(), Flags::empty());
        assert!(Flags::empty().is_empty());
        assert_eq!(Flags::empty().to_text(), "");
    }

    #[test]
    fn flags_reject_what_would_break_the_text_form() {
        assert!(Flags::new([""]).is_err());
        assert!(Flags::new(["two words"]).is_err());
        assert!(Flags::new(["tab\there"]).is_err());
        assert!(Flags::new(["nul\0"]).is_err());
        assert!(Flags::new(["x".repeat(MAX_FLAG_BYTES + 1)]).is_err());
        assert!(Flags::new(["x".repeat(MAX_FLAG_BYTES)]).is_ok());
        assert!(Flags::new((0..=MAX_FLAGS).map(|i| format!("k{i}"))).is_err());
        assert!(Flags::new((0..MAX_FLAGS).map(|i| format!("k{i}"))).is_ok());
    }

    #[test]
    fn text_enums_round_trip_and_reject_unknown_text() {
        for role in [
            SpecialUse::All,
            SpecialUse::Archive,
            SpecialUse::Drafts,
            SpecialUse::Flagged,
            SpecialUse::Junk,
            SpecialUse::Sent,
            SpecialUse::Trash,
        ] {
            assert_eq!(SpecialUse::parse(role.as_str()).unwrap(), role);
        }
        for origin in [DateOrigin::Server, DateOrigin::DateHeader, DateOrigin::FetchTime] {
            assert_eq!(DateOrigin::parse(origin.as_str()).unwrap(), origin);
        }
        for status in [
            RunStatus::Running,
            RunStatus::Completed,
            RunStatus::CompletedWithWarnings,
            RunStatus::Failed,
            RunStatus::Cancelled,
            RunStatus::Interrupted,
        ] {
            assert_eq!(RunStatus::parse(status.as_str()).unwrap(), status);
        }
        for status in [
            ScanStatus::Scanning,
            ScanStatus::Completed,
            ScanStatus::Failed,
            ScanStatus::Interrupted,
        ] {
            assert_eq!(ScanStatus::parse(status.as_str()).unwrap(), status);
        }
        assert_eq!(SourcePresence::parse("absent").unwrap(), SourcePresence::Absent);
        assert_eq!(SourcePresence::parse("present").unwrap(), SourcePresence::Present);
        assert_eq!(
            BackupScope::parse("all_selectable").unwrap(),
            BackupScope::AllSelectableFolders
        );
        assert_eq!(
            BackupScope::parse("selected_folders").unwrap(),
            BackupScope::SelectedFolders
        );
        let error = RunStatus::parse(&"x".repeat(500)).unwrap_err();
        assert!(error.to_string().len() < 200);
        assert!(SpecialUse::parse("Sent").is_err());
    }

    #[test]
    fn archived_account_is_validated_and_has_no_secret_field() {
        let id = AccountId::new_random();
        let account = ArchivedAccount::new(id, "Anna", "mail.example.com", 993, "anna").unwrap();
        assert_eq!(
            (
                account.id(),
                account.label(),
                account.host(),
                account.port(),
                account.username()
            ),
            (id, "Anna", "mail.example.com", 993, "anna")
        );
        assert!(ArchivedAccount::new(id, "", "h", 1, "u").is_err());
        assert!(ArchivedAccount::new(id, "l", "h\n", 1, "u").is_err());
        assert!(ArchivedAccount::new(id, "l", "h", 1, &"u".repeat(MAX_ACCOUNT_FIELD_BYTES + 1)).is_err());
    }

    #[test]
    fn archived_account_from_a_saved_account() {
        let saved = Account::new(crate::accounts::NewAccount {
            id: AccountId::new_random(),
            display_name: "Anna".to_owned(),
            email_label: None,
            host: "Mail.Example.com".to_owned(),
            port: None,
            security: crate::security::SecurityProfile::default(),
            username: "anna".to_owned(),
            auth: crate::accounts::AuthMode::Password,
            secret: crate::accounts::SecretStorage::SessionOnly,
        })
        .unwrap();
        let archived = ArchivedAccount::from_account(&saved).unwrap();
        assert_eq!(archived.id(), saved.id());
        assert_eq!(archived.host(), "mail.example.com");
        assert_eq!(archived.port(), 993);
    }

    #[test]
    fn carriers_validate_their_free_text() {
        let folder = |display_name: &str| NewFolder {
            wire_name: FolderWireName::new(b"INBOX".to_vec()).unwrap(),
            display_name: display_name.to_owned(),
            delimiter: Some('/'),
            attributes: Flags::empty(),
            special_use: None,
        };
        assert!(folder("INBOX").validate().is_ok());
        assert!(folder("").validate().is_err());
        assert!(folder(&"x".repeat(MAX_FOLDER_NAME_BYTES + 1)).validate().is_err());

        let occurrence = |hint: Option<String>| NewOccurrence {
            source: SourceOccurrence {
                epoch: SourceEpoch::new(1),
                uid: SourceUid::new(1).unwrap(),
            },
            internal_date: InternalDate {
                at: Timestamp::UNIX_EPOCH,
                origin: DateOrigin::Server,
            },
            flags: Flags::empty(),
            message_id_hint: hint,
        };
        assert!(occurrence(None).validate().is_ok());
        assert!(occurrence(Some(String::new())).validate().is_ok());
        assert!(
            occurrence(Some("x".repeat(MAX_MESSAGE_ID_HINT_BYTES + 1)))
                .validate()
                .is_err()
        );

        let outcome = |warnings: Vec<String>| RunOutcome {
            status: FinalRunStatus::Completed,
            inventory_complete: true,
            warnings,
        };
        assert!(outcome(vec!["one".to_owned()]).validate().is_ok());
        assert!(outcome(vec![String::new()]).validate().is_err());
        assert!(outcome(vec!["x".repeat(MAX_NOTE_BYTES + 1)]).validate().is_err());
        assert!(outcome(vec!["w".to_owned(); MAX_WARNINGS + 1]).validate().is_err());
    }

    #[test]
    fn recorded_exposes_the_local_uid_for_every_outcome() {
        let uid = LocalUid::new(7).unwrap();
        for recorded in [
            Recorded::Stored { local_uid: uid },
            Recorded::Rebound { local_uid: uid },
            Recorded::AlreadyPresent { local_uid: uid },
        ] {
            assert_eq!(recorded.local_uid(), uid);
        }
        let object = StoredObject {
            hash: ObjectHash::of(b"x"),
            byte_length: 1,
            origin: ObjectOrigin::Written,
        };
        assert_eq!(
            (object.hash(), object.byte_length(), object.origin()),
            (ObjectHash::of(b"x"), 1, ObjectOrigin::Written)
        );
    }
}
