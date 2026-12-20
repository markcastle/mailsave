//! The per-run journal: an append-only, plain-text record of everything a
//! backup run changed (specification AF-12).
//!
//! Each run writes `journal/<run-id>.jsonl`, one JSON object per line. The
//! journal is never read in normal operation. It exists so that an archive
//! stays interpretable if `index.sqlite` is lost or damaged: replaying the
//! journals in run order, together with the object files, rebuilds the index
//! (see [`super::rebuild`]).
//!
//! # One write model
//!
//! An [`Entry`] is also the only way the index is ever changed. A write
//! first decides what should happen and expresses it as an entry; the entry
//! is applied to the index ([`super::apply`]) and appended here; then the
//! index transaction commits. Rebuilding applies the same entries with the
//! same code. "The rebuilt index equals the original" is therefore a
//! property of the design, not something two code paths must agree on.
//!
//! # Ordering against the index commit
//!
//! The line is written and synced before the index transaction commits. A
//! crash between the two leaves a line for a change the index never made (a
//! "void" line). That direction is chosen on purpose: the alternative loses a
//! line for a change the index did make, and a rebuild would then silently
//! drop a stored message. A void line always describes a real message whose
//! bytes are safely in the object store, and replay has rules that make a
//! retried write supersede it (see [`super::apply`]).
//!
//! If the commit fails with an ordinary error, the line is removed again by
//! truncating the file to its previous length.
//!
//! # Line types
//!
//! `run_begin`, `folder`, `scan_begin`, `message`, `flags`, `scan_end`,
//! `run_end`. `docs/ARCHIVE_FORMAT.md` documents every field with examples.
//! Fields hold plain JSON strings and numbers in exactly the spelling the
//! index uses, so a line can be compared with a row by eye.
//!
//! # Reading is defensive
//!
//! A journal read back is untrusted. Lines are length-limited, parsed
//! strictly and validated with the same constructors as live data
//! ([`Entry::validate`]). A line that fails is skipped and reported, never
//! fatal: a recovery tool should recover what it can.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::error::{ArchiveError, io_error};
use super::model::{
    ArchivedAccount, BackupScope, DateOrigin, Flags, FolderWireName, MAX_FOLDER_NAME_BYTES, MAX_MESSAGE_ID_HINT_BYTES,
    MAX_NOTE_BYTES, MAX_WARNINGS, RunStatus, ScanStatus, SpecialUse,
};
use super::uidset;
use crate::clock::Timestamp;
use crate::ids::{AccountId, ArchiveId, LocalUid, LocalUidValidity, ObjectHash, RunId, SourceUid};
use crate::security::SecurityProfileKind;

/// The version of the journal line format, written in every `run_begin`.
pub const JOURNAL_VERSION: u32 = 1;

/// The longest journal line that will be read, in bytes. The only line that
/// can grow large is a `scan_end` with a long absent list.
pub const MAX_JOURNAL_LINE_BYTES: u64 = 16 * 1024 * 1024;

/// The `outcome` of a `message` line for a newly stored occurrence.
pub(crate) const OUTCOME_STORED: &str = "stored";
/// The `outcome` of a `message` line that re-binds an existing occurrence.
pub(crate) const OUTCOME_REBOUND: &str = "rebound";

/// One journal line. The `type` field selects the variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Entry {
    /// First line of every journal: which run, which account.
    RunBegin(RunBegin),
    /// A folder was first stored, or its observed metadata changed.
    Folder(FolderEntry),
    /// A folder scan started.
    ScanBegin(ScanBegin),
    /// An occurrence was stored, or re-bound to a new source identity.
    Message(MessageEntry),
    /// The flags of a known occurrence changed.
    Flags(FlagsEntry),
    /// A folder scan ended.
    ScanEnd(ScanEnd),
    /// The run ended.
    RunEnd(RunEnd),
}

/// The account a run backed up. No secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AccountEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
}

/// See [`Entry::RunBegin`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RunBegin {
    pub(crate) journal_version: u32,
    pub(crate) run_id: String,
    /// Position of the run in the archive's history. Journals are replayed
    /// in this order, which does not depend on anyone's clock.
    pub(crate) sequence: u64,
    pub(crate) archive_id: String,
    pub(crate) started_at: String,
    pub(crate) account: AccountEntry,
    pub(crate) scope: String,
    pub(crate) security_profile: String,
}

/// See [`Entry::Folder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FolderEntry {
    pub(crate) wire_name_hex: String,
    pub(crate) display_name: String,
    pub(crate) delimiter: Option<String>,
    pub(crate) attributes: Vec<String>,
    pub(crate) special_use: Option<String>,
    pub(crate) local_uidvalidity: u32,
    pub(crate) observed_at: String,
}

/// See [`Entry::ScanBegin`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScanBegin {
    pub(crate) wire_name_hex: String,
    pub(crate) source_epoch: u32,
    pub(crate) started_at: String,
}

/// See [`Entry::Message`]. The line is the complete row for the occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MessageEntry {
    pub(crate) wire_name_hex: String,
    pub(crate) local_uid: u32,
    pub(crate) object_hash: String,
    pub(crate) byte_length: u64,
    pub(crate) internal_date: String,
    pub(crate) internal_date_origin: String,
    pub(crate) flags: Vec<String>,
    pub(crate) message_id_hint: Option<String>,
    pub(crate) source_epoch: u32,
    pub(crate) source_uid: u32,
    pub(crate) first_seen_at: String,
    pub(crate) observed_at: String,
    /// [`OUTCOME_STORED`] or [`OUTCOME_REBOUND`].
    pub(crate) outcome: String,
}

/// See [`Entry::Flags`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FlagsEntry {
    pub(crate) wire_name_hex: String,
    pub(crate) local_uid: u32,
    pub(crate) flags: Vec<String>,
    pub(crate) observed_at: String,
}

/// See [`Entry::ScanEnd`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScanEnd {
    pub(crate) wire_name_hex: String,
    /// `completed` or `failed`.
    pub(crate) status: String,
    pub(crate) uid_count: u64,
    pub(crate) lowest_uid: Option<u32>,
    pub(crate) highest_uid: Option<u32>,
    /// For a completed scan: every local UID of the folder that is now
    /// absent from the source, as a UID set such as `3,7:9`. Every other
    /// occurrence of the folder is present. Empty for a failed scan.
    pub(crate) absent_local_uids: String,
    pub(crate) messages_failed: u64,
    pub(crate) error: Option<String>,
    pub(crate) finished_at: String,
}

/// See [`Entry::RunEnd`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RunEnd {
    pub(crate) status: String,
    pub(crate) inventory_complete: bool,
    pub(crate) warnings: Vec<String>,
    pub(crate) finished_at: String,
}

type Check = Result<(), String>;

fn check<T, E: ToString>(result: Result<T, E>) -> Check {
    result.map(|_| ()).map_err(|error| error.to_string())
}

fn check_len(what: &str, value: &str, max: usize) -> Check {
    if value.len() <= max {
        Ok(())
    } else {
        Err(format!("{what} is longer than {max} bytes"))
    }
}

fn check_time(text: &str) -> Check {
    check(Timestamp::parse_rfc3339(text))
}

impl RunBegin {
    /// Validates a header read from a file. See [`Entry::validate`].
    pub(crate) fn validate(&self) -> Check {
        if self.journal_version != JOURNAL_VERSION {
            return Err(format!("journal version {} is not supported", self.journal_version));
        }
        if self.sequence == 0 || i64::try_from(self.sequence).is_err() {
            return Err("the run sequence is out of range".to_owned());
        }
        check(RunId::parse(&self.run_id))?;
        check(ArchiveId::parse(&self.archive_id))?;
        check_time(&self.started_at)?;
        let id = AccountId::parse(&self.account.id).map_err(|e| e.to_string())?;
        let account = &self.account;
        check(ArchivedAccount::new(
            id,
            &account.label,
            &account.host,
            account.port,
            &account.username,
        ))?;
        check(BackupScope::parse(&self.scope))?;
        check(SecurityProfileKind::parse(&self.security_profile))
    }
}

impl Entry {
    /// Checks every field of an entry read from a journal file against the
    /// same rules live data must meet, so that nothing malformed or oversized
    /// reaches the index through a rebuild.
    ///
    /// # Errors
    ///
    /// A description of the first field that is wrong.
    pub(crate) fn validate(&self) -> Check {
        match self {
            Self::RunBegin(e) => e.validate(),
            Self::Folder(e) => {
                check(FolderWireName::from_hex(&e.wire_name_hex))?;
                if e.display_name.is_empty() {
                    return Err("the display name is empty".to_owned());
                }
                check_len("the display name", &e.display_name, MAX_FOLDER_NAME_BYTES)?;
                if e.delimiter.as_ref().is_some_and(|d| d.chars().count() != 1) {
                    return Err("the delimiter is not a single character".to_owned());
                }
                check(Flags::new(e.attributes.iter().cloned()))?;
                e.special_use
                    .as_deref()
                    .map_or(Ok(()), |role| check(SpecialUse::parse(role)))?;
                check(LocalUidValidity::new(e.local_uidvalidity))?;
                check_time(&e.observed_at)
            }
            Self::ScanBegin(e) => {
                check(FolderWireName::from_hex(&e.wire_name_hex))?;
                check_time(&e.started_at)
            }
            Self::Message(e) => {
                check(FolderWireName::from_hex(&e.wire_name_hex))?;
                check(LocalUid::new(e.local_uid))?;
                check(ObjectHash::parse(&e.object_hash))?;
                if i64::try_from(e.byte_length).is_err() {
                    return Err("the byte length is out of range".to_owned());
                }
                check_time(&e.internal_date)?;
                check(DateOrigin::parse(&e.internal_date_origin))?;
                check(Flags::new(e.flags.iter().cloned()))?;
                e.message_id_hint.as_deref().map_or(Ok(()), |hint| {
                    check_len("the Message-ID hint", hint, MAX_MESSAGE_ID_HINT_BYTES)
                })?;
                check(SourceUid::new(e.source_uid))?;
                check_time(&e.first_seen_at)?;
                check_time(&e.observed_at)?;
                if e.outcome == OUTCOME_STORED || e.outcome == OUTCOME_REBOUND {
                    Ok(())
                } else {
                    Err("the outcome is not \"stored\" or \"rebound\"".to_owned())
                }
            }
            Self::Flags(e) => {
                check(FolderWireName::from_hex(&e.wire_name_hex))?;
                check(LocalUid::new(e.local_uid))?;
                check(Flags::new(e.flags.iter().cloned()))?;
                check_time(&e.observed_at)
            }
            Self::ScanEnd(e) => {
                check(FolderWireName::from_hex(&e.wire_name_hex))?;
                match ScanStatus::parse(&e.status) {
                    Ok(ScanStatus::Completed | ScanStatus::Failed) => {}
                    _ => return Err("the scan status is not \"completed\" or \"failed\"".to_owned()),
                }
                if i64::try_from(e.uid_count).is_err() || i64::try_from(e.messages_failed).is_err() {
                    return Err("a count is out of range".to_owned());
                }
                for uid in [e.lowest_uid, e.highest_uid].into_iter().flatten() {
                    check(SourceUid::new(uid))?;
                }
                let ranges = uidset::parse(&e.absent_local_uids).ok_or("the absent UID set is malformed")?;
                // Ascending and non-overlapping, as `uidset::format` writes
                // them. Applying the set relies on this.
                if ranges.windows(2).any(|pair| pair[1].0 <= pair[0].1) {
                    return Err("the absent UID set is not in ascending order".to_owned());
                }
                e.error
                    .as_deref()
                    .map_or(Ok(()), |error| check_len("the error text", error, MAX_NOTE_BYTES))?;
                check_time(&e.finished_at)
            }
            Self::RunEnd(e) => {
                match RunStatus::parse(&e.status) {
                    Ok(RunStatus::Running | RunStatus::Interrupted) | Err(_) => {
                        return Err("the run status is not a final status".to_owned());
                    }
                    Ok(_) => {}
                }
                if e.warnings.len() > MAX_WARNINGS {
                    return Err("there are too many warnings".to_owned());
                }
                e.warnings
                    .iter()
                    .try_for_each(|warning| check_len("a warning", warning, MAX_NOTE_BYTES))?;
                check_time(&e.finished_at)
            }
        }
    }
}

/// Appends entries to one run's journal file.
#[derive(Debug)]
pub(crate) struct JournalWriter {
    file: File,
    path: PathBuf,
    /// Length of the file after the last complete line.
    length: u64,
}

impl JournalWriter {
    /// Creates the journal file for a new run. Fails if it exists: a journal
    /// is never reopened or replaced.
    pub(crate) fn create(path: &Path) -> Result<Self, ArchiveError> {
        // Opened for writing, not in append mode: on Windows an append-only
        // handle may not shorten the file, and `truncate_to` has to. The file
        // is new and this writer is its only one, so writes still land at
        // the end; `truncate_to` moves the position back with the length.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(io_error("create the journal", path))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            length: 0,
        })
    }

    /// Appends one line and syncs it to disk.
    ///
    /// Returns the file length before the line, which
    /// [`JournalWriter::truncate_to`] accepts to take the line back.
    ///
    /// The sync on every line is deliberate. It costs one extra `fsync` per
    /// stored message, and buys the invariant that every change the index
    /// has committed is also in the journal, even after a power cut.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Io`] if the write or sync fails. The file is cut back
    /// to its previous length so that a partial line is not left in the
    /// middle of the journal.
    pub(crate) fn append(&mut self, entry: &Entry) -> Result<u64, ArchiveError> {
        let before = self.length;
        let mut line = serde_json::to_vec(entry).map_err(|error| ArchiveError::Journal {
            path: self.path.clone(),
            reason: format!("an entry could not be encoded: {error}"),
        })?;
        line.push(b'\n');
        let written = self.file.write_all(&line).and_then(|()| self.file.sync_data());
        if let Err(error) = written {
            let _ = self.file.set_len(before);
            let _ = self.file.seek(SeekFrom::Start(before));
            return Err(io_error("write the journal", &self.path)(error));
        }
        self.length = before + line.len() as u64;
        Ok(before)
    }

    /// Cuts the file back to `length`, removing the lines after it. Used when
    /// the index transaction that a line belongs to did not commit.
    pub(crate) fn truncate_to(&mut self, length: u64) -> Result<(), ArchiveError> {
        self.file
            .set_len(length)
            .and_then(|()| self.file.seek(SeekFrom::Start(length)).map(|_| ()))
            .and_then(|()| self.file.sync_data())
            .map_err(io_error("correct the journal", &self.path))?;
        self.length = length;
        Ok(())
    }

    /// Syncs the file. Called when a run ends and when the archive closes.
    pub(crate) fn sync(&self) -> Result<(), ArchiveError> {
        self.file.sync_all().map_err(io_error("save the journal", &self.path))
    }
}

/// A journal line that could not be used, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLine {
    /// The journal file's name.
    pub file: String,
    /// The line number, starting at 1.
    pub line: u64,
    /// What was wrong with it.
    pub reason: String,
}

/// Reads one line of at most [`MAX_JOURNAL_LINE_BYTES`] into `buffer`.
///
/// Returns `Ok(None)` at end of file, and `Ok(Some(false))` for a line that
/// was too long (its remainder has been consumed and `buffer` is not usable).
fn read_line(reader: &mut BufReader<File>, buffer: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    buffer.clear();
    let read = reader
        .by_ref()
        .take(MAX_JOURNAL_LINE_BYTES + 1)
        .read_until(b'\n', buffer)?;
    if read == 0 {
        return Ok(None);
    }
    if buffer.last() == Some(&b'\n') {
        buffer.pop();
        return Ok(Some(true));
    }
    if buffer.len() as u64 <= MAX_JOURNAL_LINE_BYTES {
        // The last line of the file, without a newline: a torn write. It may
        // still be a complete JSON object, so let the parser decide.
        return Ok(Some(true));
    }
    // Too long. Skip the rest of it without keeping it in memory.
    loop {
        buffer.clear();
        let more = reader.by_ref().take(MAX_JOURNAL_LINE_BYTES).read_until(b'\n', buffer)?;
        if more == 0 || buffer.last() == Some(&b'\n') {
            return Ok(Some(false));
        }
    }
}

/// Reads and validates the first line of a journal, which must be its
/// `run_begin` header.
///
/// # Errors
///
/// [`ArchiveError::Journal`] if the file is empty or the first line is not a
/// valid header, and [`ArchiveError::Io`] if the file cannot be read.
pub(crate) fn read_header(path: &Path) -> Result<RunBegin, ArchiveError> {
    let unusable = |reason: String| ArchiveError::Journal {
        path: path.to_path_buf(),
        reason,
    };
    let mut reader = BufReader::new(File::open(path).map_err(io_error("open", path))?);
    let mut buffer = Vec::new();
    match read_line(&mut reader, &mut buffer).map_err(io_error("read", path))? {
        Some(true) => {}
        Some(false) => return Err(unusable("its first line is too long".to_owned())),
        None => return Err(unusable("it is empty".to_owned())),
    }
    match serde_json::from_slice::<Entry>(&buffer) {
        Ok(Entry::RunBegin(header)) => header.validate().map(|()| header).map_err(unusable),
        Ok(_) => Err(unusable("its first line is not a run_begin line".to_owned())),
        Err(error) => Err(unusable(format!("its first line is not valid: {error}"))),
    }
}

/// Calls `apply` for every valid entry after the header, in file order.
///
/// Lines that are too long, are not valid JSON, fail [`Entry::validate`] or
/// are rejected by `apply` are collected and returned; they do not stop the
/// replay.
///
/// # Errors
///
/// [`ArchiveError::Io`] if the file cannot be read.
pub(crate) fn replay(
    path: &Path,
    apply: &mut dyn FnMut(&Entry) -> Result<(), String>,
) -> Result<Vec<SkippedLine>, ArchiveError> {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut reader = BufReader::new(File::open(path).map_err(io_error("open", path))?);
    let mut buffer = Vec::new();
    let mut skipped = Vec::new();
    let mut line = 0u64;
    while let Some(usable) = read_line(&mut reader, &mut buffer).map_err(io_error("read", path))? {
        line += 1;
        if line == 1 {
            // The header, which the caller has already read and validated.
            continue;
        }
        let result = if usable {
            serde_json::from_slice::<Entry>(&buffer)
                .map_err(|error| error.to_string())
                .and_then(|entry| {
                    if matches!(entry, Entry::RunBegin(_)) {
                        return Err("a second run_begin line".to_owned());
                    }
                    entry.validate()?;
                    apply(&entry)
                })
        } else {
            Err(format!("the line is longer than {MAX_JOURNAL_LINE_BYTES} bytes"))
        };
        if let Err(reason) = result {
            skipped.push(SkippedLine {
                file: file_name.clone(),
                line,
                reason,
            });
        }
    }
    Ok(skipped)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn header() -> RunBegin {
        RunBegin {
            journal_version: JOURNAL_VERSION,
            run_id: "123e4567-e89b-42d3-a456-426614174000".to_owned(),
            sequence: 1,
            archive_id: "223e4567-e89b-42d3-a456-426614174000".to_owned(),
            started_at: "2026-12-18T16:01:02Z".to_owned(),
            account: AccountEntry {
                id: "323e4567-e89b-42d3-a456-426614174000".to_owned(),
                label: "Anna".to_owned(),
                host: "mail.example.com".to_owned(),
                port: 993,
                username: "anna".to_owned(),
            },
            scope: "all_selectable".to_owned(),
            security_profile: "strict".to_owned(),
        }
    }

    pub(crate) fn message() -> MessageEntry {
        MessageEntry {
            wire_name_hex: "494e424f58".to_owned(),
            local_uid: 1,
            object_hash: "ab".repeat(32),
            byte_length: 10,
            internal_date: "2020-01-02T03:04:05Z".to_owned(),
            internal_date_origin: "server".to_owned(),
            flags: vec!["\\Seen".to_owned()],
            message_id_hint: Some("<a@b>".to_owned()),
            source_epoch: 9,
            source_uid: 17,
            first_seen_at: "2026-12-18T16:01:03Z".to_owned(),
            observed_at: "2026-12-18T16:01:03Z".to_owned(),
            outcome: OUTCOME_STORED.to_owned(),
        }
    }

    fn folder() -> FolderEntry {
        FolderEntry {
            wire_name_hex: "494e424f58".to_owned(),
            display_name: "INBOX".to_owned(),
            delimiter: Some("/".to_owned()),
            attributes: vec!["\\HasNoChildren".to_owned()],
            special_use: None,
            local_uidvalidity: 1,
            observed_at: "2026-12-18T16:01:02Z".to_owned(),
        }
    }

    fn scan_end() -> ScanEnd {
        ScanEnd {
            wire_name_hex: "494e424f58".to_owned(),
            status: "completed".to_owned(),
            uid_count: 3,
            lowest_uid: Some(1),
            highest_uid: Some(17),
            absent_local_uids: "2,5:6".to_owned(),
            messages_failed: 0,
            error: None,
            finished_at: "2026-12-18T16:02:00Z".to_owned(),
        }
    }

    fn run_end() -> RunEnd {
        RunEnd {
            status: "completed".to_owned(),
            inventory_complete: true,
            warnings: vec![],
            finished_at: "2026-12-18T16:03:00Z".to_owned(),
        }
    }

    #[test]
    fn lines_have_the_documented_json_shape() {
        let line = serde_json::to_string(&Entry::Message(message())).unwrap();
        assert!(line.starts_with(r#"{"type":"message","wire_name_hex":"494e424f58","local_uid":1,"#));
        assert!(line.contains(r#""flags":["\\Seen"]"#));
        assert!(line.contains(r#""source_epoch":9,"source_uid":17"#));
        assert!(!line.contains('\n'));
        let header_line = serde_json::to_string(&Entry::RunBegin(header())).unwrap();
        assert!(header_line.starts_with(r#"{"type":"run_begin","journal_version":1,"#));
        assert!(!header_line.to_lowercase().contains("mailsave"));
        let back: Entry = serde_json::from_str(&line).unwrap();
        assert_eq!(back, Entry::Message(message()));
    }

    #[test]
    fn valid_entries_pass_validation() {
        let entries = [
            Entry::RunBegin(header()),
            Entry::Folder(folder()),
            Entry::ScanBegin(ScanBegin {
                wire_name_hex: "494e424f58".to_owned(),
                source_epoch: 0,
                started_at: "2026-12-18T16:01:02Z".to_owned(),
            }),
            Entry::Message(message()),
            Entry::Flags(FlagsEntry {
                wire_name_hex: "494e424f58".to_owned(),
                local_uid: 1,
                flags: vec![],
                observed_at: "2026-12-18T16:01:02Z".to_owned(),
            }),
            Entry::ScanEnd(scan_end()),
            Entry::RunEnd(run_end()),
        ];
        for entry in entries {
            assert_eq!(entry.validate(), Ok(()), "{entry:?}");
        }
    }

    /// One deliberate mistake to make in an otherwise valid entry.
    type Change<T> = Box<dyn Fn(&mut T)>;

    /// Applies one change to a valid value and expects validation to fail.
    fn rejects<T: Clone>(base: &T, wrap: fn(T) -> Entry, changes: Vec<Change<T>>) {
        for (i, change) in changes.iter().enumerate() {
            let mut value = base.clone();
            change(&mut value);
            assert!(wrap(value).validate().is_err(), "change {i} was accepted");
        }
    }

    #[test]
    fn malformed_headers_are_rejected() {
        rejects(
            &header(),
            Entry::RunBegin,
            vec![
                Box::new(|h| h.journal_version = 2),
                Box::new(|h| h.sequence = 0),
                Box::new(|h| h.sequence = u64::MAX),
                Box::new(|h| h.run_id = "../../x".to_owned()),
                Box::new(|h| h.archive_id = "x".to_owned()),
                Box::new(|h| h.started_at = "today".to_owned()),
                Box::new(|h| h.account.id = "x".to_owned()),
                Box::new(|h| h.account.label = String::new()),
                Box::new(|h| h.account.host = "h".repeat(5000)),
                Box::new(|h| h.scope = "everything".to_owned()),
                Box::new(|h| h.security_profile = "none".to_owned()),
            ],
        );
    }

    #[test]
    fn malformed_messages_and_flags_are_rejected() {
        rejects(
            &message(),
            Entry::Message,
            vec![
                Box::new(|m| m.wire_name_hex = "zz".to_owned()),
                Box::new(|m| m.local_uid = 0),
                Box::new(|m| m.object_hash = "../../../etc/passwd".to_owned()),
                Box::new(|m| m.byte_length = u64::MAX),
                Box::new(|m| m.internal_date = "x".to_owned()),
                Box::new(|m| m.internal_date_origin = "guess".to_owned()),
                Box::new(|m| m.flags = vec!["two words".to_owned()]),
                Box::new(|m| m.message_id_hint = Some("x".repeat(MAX_MESSAGE_ID_HINT_BYTES + 1))),
                Box::new(|m| m.source_uid = 0),
                Box::new(|m| m.first_seen_at = "x".to_owned()),
                Box::new(|m| m.observed_at = "x".to_owned()),
                Box::new(|m| m.outcome = "deleted".to_owned()),
            ],
        );
        let flags = FlagsEntry {
            wire_name_hex: "494e424f58".to_owned(),
            local_uid: 1,
            flags: vec![],
            observed_at: "2026-12-18T16:01:02Z".to_owned(),
        };
        rejects(
            &flags,
            Entry::Flags,
            vec![
                Box::new(|f| f.wire_name_hex = String::new()),
                Box::new(|f| f.local_uid = 0),
                Box::new(|f| f.flags = vec![String::new()]),
                Box::new(|f| f.observed_at = "x".to_owned()),
            ],
        );
    }

    #[test]
    fn malformed_folder_and_scan_lines_are_rejected() {
        rejects(
            &folder(),
            Entry::Folder,
            vec![
                Box::new(|f| f.wire_name_hex = "4".to_owned()),
                Box::new(|f| f.display_name = String::new()),
                Box::new(|f| f.display_name = "x".repeat(MAX_FOLDER_NAME_BYTES + 1)),
                Box::new(|f| f.delimiter = Some("//".to_owned())),
                Box::new(|f| f.delimiter = Some(String::new())),
                Box::new(|f| f.attributes = vec!["a b".to_owned()]),
                Box::new(|f| f.special_use = Some("inbox".to_owned())),
                Box::new(|f| f.local_uidvalidity = 0),
                Box::new(|f| f.observed_at = "x".to_owned()),
            ],
        );
        rejects(
            &scan_end(),
            Entry::ScanEnd,
            vec![
                Box::new(|s| s.wire_name_hex = "x".to_owned()),
                Box::new(|s| s.status = "scanning".to_owned()),
                Box::new(|s| s.status = "interrupted".to_owned()),
                Box::new(|s| s.uid_count = u64::MAX),
                Box::new(|s| s.lowest_uid = Some(0)),
                Box::new(|s| s.absent_local_uids = "5,2".to_owned()),
                Box::new(|s| s.absent_local_uids = "1:10,5".to_owned()),
                Box::new(|s| s.absent_local_uids = "x".to_owned()),
                Box::new(|s| s.error = Some("e".repeat(MAX_NOTE_BYTES + 1))),
                Box::new(|s| s.finished_at = "x".to_owned()),
            ],
        );
        let begin = ScanBegin {
            wire_name_hex: "494e424f58".to_owned(),
            source_epoch: 1,
            started_at: "2026-12-18T16:01:02Z".to_owned(),
        };
        rejects(
            &begin,
            Entry::ScanBegin,
            vec![
                Box::new(|s| s.wire_name_hex = "x".to_owned()),
                Box::new(|s| s.started_at = "x".to_owned()),
            ],
        );
        rejects(
            &run_end(),
            Entry::RunEnd,
            vec![
                Box::new(|r| r.status = "running".to_owned()),
                Box::new(|r| r.status = "interrupted".to_owned()),
                Box::new(|r| r.status = "fine".to_owned()),
                Box::new(|r| r.warnings = vec!["w".to_owned(); MAX_WARNINGS + 1]),
                Box::new(|r| r.warnings = vec!["w".repeat(MAX_NOTE_BYTES + 1)]),
                Box::new(|r| r.finished_at = "x".to_owned()),
            ],
        );
    }

    #[test]
    fn writer_appends_synced_lines_and_can_take_one_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.jsonl");
        let mut writer = JournalWriter::create(&path).unwrap();
        assert!(matches!(JournalWriter::create(&path), Err(ArchiveError::Io { .. })));

        assert_eq!(writer.append(&Entry::RunBegin(header())).unwrap(), 0);
        let after_header = std::fs::metadata(&path).unwrap().len();
        let before = writer.append(&Entry::Message(message())).unwrap();
        assert_eq!(before, after_header);
        writer.truncate_to(before).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), after_header);
        // Appending continues cleanly after a truncation.
        writer.append(&Entry::RunEnd(run_end())).unwrap();
        writer.sync().unwrap();

        assert_eq!(read_header(&path).unwrap(), header());
        let mut seen = Vec::new();
        let skipped = replay(&path, &mut |entry| {
            seen.push(entry.clone());
            Ok(())
        })
        .unwrap();
        assert!(skipped.is_empty());
        assert_eq!(seen, vec![Entry::RunEnd(run_end())]);
    }

    #[test]
    fn replay_skips_and_reports_bad_lines_and_keeps_going() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.jsonl");
        let line = |entry: &Entry| serde_json::to_string(entry).unwrap();
        let mut bad_message = message();
        bad_message.local_uid = 0;
        let text = [
            line(&Entry::RunBegin(header())),
            "this is not json".to_owned(),
            line(&Entry::Message(bad_message)),
            line(&Entry::RunBegin(header())),
            r#"{"type":"future_line","x":1}"#.to_owned(),
            line(&Entry::Message(message())),
            // A torn final line: cut off mid-object, no newline.
            r#"{"type":"message","wire_name_hex":"49"#.to_owned(),
        ]
        .join("\n");
        std::fs::write(&path, text).unwrap();

        let mut applied = 0;
        let skipped = replay(&path, &mut |_| {
            applied += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(applied, 1);
        assert_eq!(skipped.iter().map(|s| s.line).collect::<Vec<_>>(), [2, 3, 4, 5, 7]);
        assert!(skipped.iter().all(|s| s.file == "run.jsonl" && !s.reason.is_empty()));

        // A refusal from the caller is reported the same way.
        let skipped = replay(&path, &mut |_| Err("unknown folder".to_owned())).unwrap();
        assert!(skipped.iter().any(|s| s.line == 6 && s.reason == "unknown folder"));
    }

    #[test]
    fn a_complete_final_line_without_a_newline_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.jsonl");
        let text = format!(
            "{}\n{}",
            serde_json::to_string(&Entry::RunBegin(header())).unwrap(),
            serde_json::to_string(&Entry::RunEnd(run_end())).unwrap()
        );
        std::fs::write(&path, text).unwrap();
        let mut applied = 0;
        assert!(
            replay(&path, &mut |_| {
                applied += 1;
                Ok(())
            })
            .unwrap()
            .is_empty()
        );
        assert_eq!(applied, 1);
    }

    #[test]
    fn overlong_lines_are_skipped_without_being_held_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.jsonl");
        let line = |entry: &Entry| serde_json::to_string(entry).unwrap();
        let huge = "x".repeat(usize::try_from(MAX_JOURNAL_LINE_BYTES).unwrap() * 2 + 10);
        let text = [
            line(&Entry::RunBegin(header())),
            huge.clone(),
            line(&Entry::RunEnd(run_end())),
            huge.clone(),
        ];
        std::fs::write(&path, text.join("\n")).unwrap();
        let mut applied = 0;
        let skipped = replay(&path, &mut |_| {
            applied += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(applied, 1);
        assert_eq!(skipped.iter().map(|s| s.line).collect::<Vec<_>>(), [2, 4]);
        assert!(skipped[0].reason.contains("longer than"));

        std::fs::write(&path, huge).unwrap();
        assert!(read_header(&path).unwrap_err().to_string().contains("too long"));
    }

    #[test]
    fn unusable_headers_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.jsonl");
        assert!(matches!(read_header(&path), Err(ArchiveError::Io { .. })));
        std::fs::write(&path, "").unwrap();
        assert!(read_header(&path).unwrap_err().to_string().contains("empty"));
        std::fs::write(&path, "garbage\n").unwrap();
        assert!(read_header(&path).unwrap_err().to_string().contains("not valid"));
        std::fs::write(&path, serde_json::to_string(&Entry::RunEnd(run_end())).unwrap()).unwrap();
        assert!(read_header(&path).unwrap_err().to_string().contains("run_begin"));
        let mut bad = header();
        bad.sequence = 0;
        std::fs::write(&path, serde_json::to_string(&Entry::RunBegin(bad)).unwrap()).unwrap();
        assert!(matches!(read_header(&path), Err(ArchiveError::Journal { .. })));
    }
}
