//! The two traits the rest of the app uses to talk to an archive.
//!
//! "Archive repository" is one of the four places the specification allows a
//! trait (AR-3), because it is a real boundary: on one side the transfer
//! engine and, later, the embedded IMAP server; on the other a directory of
//! files and a SQLite database. The traits let those callers be tested
//! against an in-memory double and keep them from depending on SQLite.
//!
//! There are two traits rather than one because the callers differ:
//!
//! - [`ArchiveReader`] is everything restore, verification and the future
//!   read-only IMAP server need. It cannot change an archive.
//! - [`ArchiveWriter`] is what a backup needs on top. Code that only holds
//!   an `ArchiveReader` cannot be handed the ability to write by accident.
//!
//! Both are object safe and synchronous. Async callers run them on a
//! blocking thread.
//!
//! # The write protocol
//!
//! A backup drives a writer in this order. Each call is one durable step, so
//! stopping between any two leaves the archive consistent.
//!
//! ```text
//! begin_run
//!   for each folder:
//!     ensure_folder
//!     begin_folder_scan            (records the source's UIDVALIDITY)
//!       for each new message:
//!         put_object               (bytes durable in the object store)
//!         record_occurrence        (index row + journal line, one transaction)
//!       for each known message whose flags changed:
//!         update_flags
//!     finish_folder_scan           (only a completed scan marks absences)
//! finish_run
//! ```

use std::io::Read;

use super::error::ArchiveError;
use super::manifest::Manifest;
use super::model::{
    ArchivedAccount, BackupRunRecord, Flags, FolderRecord, FolderScanOutcome, FolderTotals, FolderWireName,
    MessageRecord, NewFolder, NewOccurrence, NewRun, Recorded, RunFolderRecord, RunOutcome, SourceOccurrence,
    StoredObject,
};
use crate::ids::{AccountId, FolderId, LocalUid, MessageId, ObjectHash, RunId, SourceEpoch, SourceUid};

/// Read access to an archive.
///
/// Every method returns validated data or an error; a damaged or hostile
/// archive produces errors, never malformed values.
pub trait ArchiveReader {
    /// The archive's manifest: its identity and format version.
    fn manifest(&self) -> &Manifest;

    /// Every account that has been backed up into this archive.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Index`] or [`ArchiveError::IndexInvalid`] if the index
    /// cannot be read. The same applies to every query method below.
    fn accounts(&self) -> Result<Vec<ArchivedAccount>, ArchiveError>;

    /// The folders of one archived account, in the order first stored.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn folders(&self, account: AccountId) -> Result<Vec<FolderRecord>, ArchiveError>;

    /// One folder by ID, or `None`.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn folder(&self, folder: FolderId) -> Result<Option<FolderRecord>, ArchiveError>;

    /// One folder by its account and exact wire name, or `None`.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn folder_by_wire_name(
        &self,
        account: AccountId,
        wire_name: &FolderWireName,
    ) -> Result<Option<FolderRecord>, ArchiveError>;

    /// A page of a folder's occurrences in local UID order: at most `limit`
    /// of them with a local UID above `after` (`None` starts at the
    /// beginning). An empty page means the end.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn messages(
        &self,
        folder: FolderId,
        after: Option<LocalUid>,
        limit: u32,
    ) -> Result<Vec<MessageRecord>, ArchiveError>;

    /// One occurrence by folder and local UID, or `None`.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn message(&self, folder: FolderId, local_uid: LocalUid) -> Result<Option<MessageRecord>, ArchiveError>;

    /// The occurrence archived for a source identity, or `None`.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn message_by_source(
        &self,
        folder: FolderId,
        source: SourceOccurrence,
    ) -> Result<Option<MessageRecord>, ArchiveError>;

    /// The source UIDs already archived for a folder under one epoch, in
    /// ascending order. An incremental backup fetches only UIDs not in it.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn known_source_uids(&self, folder: FolderId, epoch: SourceEpoch) -> Result<Vec<SourceUid>, ArchiveError>;

    /// A page of the occurrences that `run` stored, in the order they were
    /// stored: at most `limit` of them after the occurrence `after` (`None`
    /// starts at the beginning). An empty page means the end. A backup uses
    /// it to check what it has just written.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn run_messages(
        &self,
        run: RunId,
        after: Option<MessageId>,
        limit: u32,
    ) -> Result<Vec<MessageRecord>, ArchiveError>;

    /// How many occurrences a folder holds, how many are still on the
    /// source, and their bytes.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn folder_totals(&self, folder: FolderId) -> Result<FolderTotals, ArchiveError>;

    /// The number of distinct stored messages in the archive and the bytes
    /// they take on disk, as `(messages, bytes)`.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn object_totals(&self) -> Result<(u64, u64), ArchiveError>;

    /// The exact bytes of a stored message, checked against their hash.
    ///
    /// The bytes are only returned if they are intact, so a caller can never
    /// restore or export a damaged message by mistake (AF-10).
    ///
    /// # Errors
    ///
    /// - [`ArchiveError::ObjectMissing`] if the file is gone.
    /// - [`ArchiveError::ObjectCorrupt`] if its bytes do not match its hash.
    /// - [`ArchiveError::ObjectTooLarge`] if it is over `max_bytes`. The size
    ///   is checked before anything is read.
    /// - [`ArchiveError::UnsafePath`] or [`ArchiveError::Io`] if the file
    ///   cannot be opened safely.
    fn read_object(&self, hash: &ObjectHash, max_bytes: u64) -> Result<Vec<u8>, ArchiveError>;

    /// Every backup run, oldest first.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn runs(&self) -> Result<Vec<BackupRunRecord>, ArchiveError>;

    /// The per-folder coverage records of one run.
    ///
    /// # Errors
    ///
    /// As [`ArchiveReader::accounts`].
    fn run_folders(&self, run: RunId) -> Result<Vec<RunFolderRecord>, ArchiveError>;
}

/// Write access to an archive, for a backup. See the module documentation
/// for the order of calls.
///
/// Every method that names a run fails with [`ArchiveError::NoActiveRun`] or
/// [`ArchiveError::WrongRun`] unless that run is the open one, and with
/// [`ArchiveError::Index`] or [`ArchiveError::Io`] if the change could not
/// be made durable. A failed call changes nothing.
pub trait ArchiveWriter {
    /// Opens a backup run for one account and starts its journal.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::RunAlreadyActive`] if a run is open. One archive has
    /// one run at a time.
    fn begin_run(&mut self, run: NewRun) -> Result<RunId, ArchiveError>;

    /// Stores a folder of the run's account, or refreshes its observed
    /// metadata if it is already stored. A folder is identified by its wire
    /// name; its local UIDVALIDITY and UID counter never change.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::InvalidValue`] if the display name is empty or too long.
    fn ensure_folder(&mut self, run: RunId, folder: &NewFolder) -> Result<FolderRecord, ArchiveError>;

    /// Starts the scan of one folder and records the source's UIDVALIDITY.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::UnknownFolder`] if the folder is not one of the run's
    /// account, [`ArchiveError::ScanAlreadyRecorded`] if this run already
    /// scanned it.
    fn begin_folder_scan(&mut self, run: RunId, folder: FolderId, epoch: SourceEpoch) -> Result<(), ArchiveError>;

    /// Streams a message's bytes into the object store and makes them
    /// durable. The bytes are stored exactly as read.
    ///
    /// The returned [`StoredObject`] is the proof of durability that
    /// [`ArchiveWriter::record_occurrence`] requires. If the same bytes are
    /// already stored, the existing object is verified and reused.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Io`] if reading or writing fails, and
    /// [`ArchiveError::ObjectCorrupt`] if an object with the same hash exists
    /// but is damaged; it is left as it is.
    fn put_object(&mut self, bytes: &mut dyn Read) -> Result<StoredObject, ArchiveError>;

    /// Records that a message was observed at a source identity, in one
    /// index transaction with its journal line.
    ///
    /// - A new source identity becomes a new occurrence with the folder's
    ///   next local UID, even if identical bytes are already in the folder:
    ///   two copies on the source are two occurrences in the archive (AF-5).
    /// - After the source's epoch changed, a message whose bytes match an
    ///   occurrence stored under an earlier epoch is re-bound to it, one to
    ///   one, instead of being stored again (AF-11).
    /// - A source identity already recorded with the same bytes is left
    ///   alone, apart from refreshing its flags.
    ///
    /// # Errors
    ///
    /// - [`ArchiveError::ScanNotActive`] or [`ArchiveError::EpochMismatch`]
    ///   if the folder's scan is not open under this epoch.
    /// - [`ArchiveError::ObjectMissing`] if `object` is not in this archive.
    /// - [`ArchiveError::SourceIdentityConflict`] if this source identity is
    ///   already recorded with different bytes.
    /// - [`ArchiveError::LocalUidsExhausted`] if the folder has no UID left.
    /// - [`ArchiveError::InvalidValue`] if the Message-ID hint is too long.
    fn record_occurrence(
        &mut self,
        run: RunId,
        folder: FolderId,
        object: &StoredObject,
        occurrence: &NewOccurrence,
    ) -> Result<Recorded, ArchiveError>;

    /// Updates the archived flags of a known occurrence to those now
    /// observed on the source. Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ScanNotActive`] or [`ArchiveError::EpochMismatch`] as
    /// for [`ArchiveWriter::record_occurrence`], and
    /// [`ArchiveError::InvalidValue`] if no occurrence is archived for that
    /// source identity.
    fn update_flags(
        &mut self,
        run: RunId,
        folder: FolderId,
        source: SourceOccurrence,
        flags: &Flags,
    ) -> Result<bool, ArchiveError>;

    /// Ends a folder's scan.
    ///
    /// A completed scan marks every occurrence of the folder that the source
    /// no longer lists as absent, and every listed one as present. A failed
    /// scan marks nothing (AF-11). Archived bytes are never removed either
    /// way (RR-3).
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ScanNotActive`] if the folder's scan is not open.
    fn finish_folder_scan(
        &mut self,
        run: RunId,
        folder: FolderId,
        outcome: FolderScanOutcome,
    ) -> Result<RunFolderRecord, ArchiveError>;

    /// Ends the run and closes its journal.
    ///
    /// The archive records what actually happened, which may be less than
    /// the caller claims: `inventory_complete` is recorded as false if any
    /// scan did not complete, and a `Completed` run with warnings, failed
    /// messages or unfinished scans is recorded as completed with warnings.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::InvalidValue`] if a warning is empty or too long, or
    /// there are too many.
    fn finish_run(&mut self, run: RunId, outcome: RunOutcome) -> Result<BackupRunRecord, ArchiveError>;
}
