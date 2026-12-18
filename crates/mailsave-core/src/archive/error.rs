//! Everything that can go wrong with an archive.
//!
//! One enum, because callers usually need to tell these cases apart: a locked
//! archive wants "close the other window", a newer format wants "update the
//! app", a corrupt object wants a report line. Each message says what
//! happened and what the person can do about it.

use std::io;
use std::path::{Path, PathBuf};

use crate::ids::{FolderId, ObjectHash, RunId, SourceEpoch, SourceUid};

/// A failed archive operation.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The operating system refused a file operation.
    #[error(
        "could not {action} {path}: {source}. Check that the disk is connected, has free space and that you may write to it"
    )]
    Io {
        /// What was being attempted, as a verb phrase ("create the directory").
        action: &'static str,
        /// The file or directory involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// A new archive's directory name does not end in `.mailarc`.
    #[error("an archive directory name must end in .mailarc, for example \"Family.mailarc\", but {path} was given")]
    InvalidArchiveName {
        /// The rejected path.
        path: PathBuf,
    },
    /// A new archive was asked for where something already exists.
    #[error("{path} already exists and is not empty; choose a new name, or open it instead if it is an archive")]
    AlreadyExists {
        /// The path that is in the way.
        path: PathBuf,
    },
    /// The directory is not an archive, or part of it is missing.
    #[error("{path} is not a usable archive: {reason}")]
    NotAnArchive {
        /// The directory that was opened.
        path: PathBuf,
        /// What is missing or wrong.
        reason: String,
    },
    /// `manifest.json` cannot be understood.
    #[error(
        "the archive's manifest.json is not valid: {reason}. The archive may be damaged or was not made by this app"
    )]
    ManifestInvalid {
        /// What is wrong with it.
        reason: String,
    },
    /// The archive was written by a newer version of the format (AF-2).
    #[error(
        "this archive uses format version {found}, but this version of the app understands up to version \
         {supported}. Update the app to work with it; nothing in the archive was changed"
    )]
    NewerFormat {
        /// The version in the manifest.
        found: u32,
        /// The newest version this build can handle.
        supported: u32,
    },
    /// Part of the archive is a symbolic link, a reparse point or another
    /// kind of entry that could lead outside the archive (AF-9).
    #[error(
        "{path} is not safe to use: {reason}. An archive must contain only ordinary files and directories; \
         nothing was read or written through it"
    )]
    UnsafePath {
        /// The offending entry.
        path: PathBuf,
        /// What kind of entry it is.
        reason: &'static str,
    },
    /// Another process has the archive open for writing (AF-7).
    #[error(
        "the archive at {path} is already open for writing in another window or program. \
         Close it there and try again"
    )]
    Locked {
        /// The archive directory.
        path: PathBuf,
    },
    /// `index.sqlite` does not exist.
    #[error(
        "the archive at {path} has no index.sqlite. If the index was lost, it can be rebuilt from the \
         archive's journal with \"verify --rebuild-index\""
    )]
    IndexMissing {
        /// The archive directory.
        path: PathBuf,
    },
    /// SQLite reported an error on the index.
    #[error("the archive index could not {action}: {source}")]
    Index {
        /// What was being attempted, as a verb phrase ("be opened").
        action: &'static str,
        /// The underlying error.
        #[source]
        source: rusqlite::Error,
    },
    /// The index exists but does not have the expected shape or content.
    #[error(
        "the archive index is damaged or was altered: {reason}. Nothing was changed. It can be rebuilt from \
         the archive's journal with \"verify --rebuild-index\""
    )]
    IndexInvalid {
        /// What was found.
        reason: String,
    },
    /// The index belongs to a different archive than the manifest.
    #[error(
        "index.sqlite belongs to archive {index} but manifest.json says {manifest}. \
         The files of two archives were mixed; restore the matching pair"
    )]
    ArchiveIdMismatch {
        /// The ID in `manifest.json`.
        manifest: String,
        /// The ID in `index.sqlite`.
        index: String,
    },
    /// A referenced message file is not in the object store (AF-10).
    #[error("the stored message {hash} is missing from the archive's objects directory")]
    ObjectMissing {
        /// The object that should exist.
        hash: ObjectHash,
    },
    /// A message file's bytes no longer match its hash (AF-10).
    #[error(
        "the stored message {hash} is damaged: {detail}. It was left untouched. \
         Restore that file from a copy of the archive, or back the mailbox up again"
    )]
    ObjectCorrupt {
        /// The object whose bytes are wrong.
        hash: ObjectHash,
        /// What was observed.
        detail: String,
    },
    /// A message is larger than the caller is willing to hold in memory.
    #[error("the stored message {hash} is {byte_length} bytes, which is over the limit of {limit} bytes")]
    ObjectTooLarge {
        /// The object.
        hash: ObjectHash,
        /// Its size.
        byte_length: u64,
        /// The ceiling the caller gave.
        limit: u64,
    },
    /// A value offered for storage, or found in an archive, breaks a rule of
    /// the format (too long, empty, malformed).
    #[error("the {field} is not acceptable: {reason}")]
    InvalidValue {
        /// The field, in plain words.
        field: &'static str,
        /// What is wrong.
        reason: String,
    },
    /// A folder has used all 4,294,967,295 local UIDs (AF-6).
    #[error(
        "the archived folder \"{folder}\" cannot hold any more messages because its UID numbers are used up. \
         Back this folder up into a new archive"
    )]
    LocalUidsExhausted {
        /// The folder's display name.
        folder: String,
    },
    /// A second backup run was started while one is open.
    #[error("backup run {active} is still open in this archive; finish it before starting another")]
    RunAlreadyActive {
        /// The run that is open.
        active: RunId,
    },
    /// A write needs an open backup run and there is none.
    #[error("no backup run is open in this archive; start one first")]
    NoActiveRun,
    /// A write named a run other than the open one.
    #[error("backup run {given} is not the run that is open in this archive ({active})")]
    WrongRun {
        /// The run the caller named.
        given: RunId,
        /// The run that is open.
        active: RunId,
    },
    /// A folder ID that is not in the index, or belongs to another account
    /// than the open run's.
    #[error("folder {folder} is not part of the account this backup run is for")]
    UnknownFolder {
        /// The folder the caller named.
        folder: FolderId,
    },
    /// A message or scan result was offered for a folder whose scan is not open.
    #[error("folder {folder} has no scan in progress in this backup run; begin the folder scan first")]
    ScanNotActive {
        /// The folder.
        folder: FolderId,
    },
    /// A folder was scanned twice in one run.
    #[error("folder {folder} was already scanned in this backup run")]
    ScanAlreadyRecorded {
        /// The folder.
        folder: FolderId,
    },
    /// A message was offered with a different epoch than the scan captured.
    #[error(
        "the folder's UIDVALIDITY changed during the scan (captured {captured}, now {given}); \
         the folder must be scanned again from the start"
    )]
    EpochMismatch {
        /// The epoch recorded when the scan began.
        captured: SourceEpoch,
        /// The epoch of the offered message.
        given: SourceEpoch,
    },
    /// The server returned different bytes for a UID the archive has already
    /// stored under the same epoch. IMAP forbids this, so the archive keeps
    /// what it has and reports the conflict.
    #[error(
        "the server returned different content for message UID {uid} (UIDVALIDITY {epoch}) than was archived \
         before; the archived copy {existing} was kept and the new content {offered} was not recorded"
    )]
    SourceIdentityConflict {
        /// The epoch of the occurrence.
        epoch: SourceEpoch,
        /// The UID of the occurrence.
        uid: SourceUid,
        /// The hash already archived for it.
        existing: ObjectHash,
        /// The hash of the bytes offered now.
        offered: ObjectHash,
    },
    /// A journal file could not be used.
    #[error("the journal file {path} could not be used: {reason}")]
    Journal {
        /// The journal file.
        path: PathBuf,
        /// What is wrong.
        reason: String,
    },
    /// No unused file name could be found for an exported message.
    #[error("could not find an unused file name for {name} in the export folder; export into an empty folder")]
    ExportNameExhausted {
        /// The name that was tried.
        name: String,
    },
    /// A deliberate failure injected by a crash test. Never built in a release.
    #[cfg(test)]
    #[error("injected fault")]
    InjectedFault,
}

/// Builds the closure that wraps an `io::Error` with what was being done.
pub(crate) fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> ArchiveError {
    let path = path.to_path_buf();
    move |source| ArchiveError::Io { action, path, source }
}

/// Builds the closure that wraps a SQLite error with what was being done.
pub(crate) fn index_error(action: &'static str) -> impl FnOnce(rusqlite::Error) -> ArchiveError {
    move |source| ArchiveError::Index { action, source }
}

/// Shorthand for [`ArchiveError::InvalidValue`].
pub(crate) fn invalid(field: &'static str, reason: impl Into<String>) -> ArchiveError {
    ArchiveError::InvalidValue {
        field,
        reason: reason.into(),
    }
}

/// Shorthand for [`ArchiveError::IndexInvalid`].
pub(crate) fn index_invalid(reason: impl Into<String>) -> ArchiveError {
    ArchiveError::IndexInvalid { reason: reason.into() }
}
