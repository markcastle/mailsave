//! Creating an archive and writing to it.
//!
//! [`FsArchiveWriter`] is the read-write handle on an archive directory. It
//! holds the single-writer lock for as long as it exists, and it implements
//! [`ArchiveWriter`], the protocol a backup follows.
//!
//! # How a write is made durable
//!
//! Storing one message is two calls, in this order:
//!
//! 1. [`ArchiveWriter::put_object`] writes the bytes to a temporary file,
//!    syncs it and publishes it under its hash (see [`super::object_store`]).
//! 2. [`ArchiveWriter::record_occurrence`] then, in one SQLite transaction,
//!    works out what the message is in this archive (new, re-bound or already
//!    present), expresses that as one journal entry, applies the entry to
//!    the index, appends and syncs the journal line, and commits.
//!
//! The second call takes the [`StoredObject`] returned by the first, so the
//! order cannot be reversed: the index never refers to bytes that are not
//! already safe on disk.
//!
//! What a crash leaves behind, by where it happens:
//!
//! | Crash point | State on disk | On the next attempt |
//! |---|---|---|
//! | While writing the temporary file | A partial file in `.tmp/` | Reported at open. A new temporary file is used. |
//! | After publishing the object | A complete object with no index row (an orphan) | Verified and adopted by `put_object`. |
//! | After the journal line, before the index commit | Orphan object, plus a journal line the index does not reflect | SQLite rolls the transaction back. The retry writes a new line that supersedes the old one on replay. |
//! | After the index commit | Everything recorded | Nothing to do. |
//!
//! Nothing is deleted automatically in any of these cases.
//!
//! # Decisions are made inside the transaction
//!
//! Every write method reads the state it depends on (the folder's next UID,
//! whether the source identity is known) inside the same `IMMEDIATE`
//! transaction that then writes. With the writer lock this is belt and
//! braces, but it means the rules hold even if the lock is ineffective on
//! some file system.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::Path;

use rusqlite::Transaction;

use super::apply::{self, RunContext};
use super::error::{ArchiveError, index_error, invalid, io_error};
use super::export::{self, ExportReport};
use super::fault::{FaultPoint, Faults};
use super::fsio;
use super::index::{Index, IndexMode};
use super::journal::{
    AccountEntry, Entry, FlagsEntry, FolderEntry, JOURNAL_VERSION, JournalWriter, MessageEntry, OUTCOME_REBOUND,
    OUTCOME_STORED, RunBegin, RunEnd, ScanBegin, ScanEnd,
};
use super::layout::{DIRECTORY_SUFFIX, EntryKind, Layout, MANIFEST_FILE, inspect, inspect_as};
use super::lock::WriterLock;
use super::manifest::Manifest;
use super::model::{
    ArchivedAccount, BackupRunRecord, FinalRunStatus, Flags, FolderRecord, FolderScanOutcome, FolderTotals,
    FolderWireName, MAX_NOTE_BYTES, MessageRecord, NewFolder, NewOccurrence, NewRun, ObjectOrigin, Recorded,
    RunFolderRecord, RunOutcome, RunStatus, ScanStatus, SourceOccurrence, StoredObject,
};
use super::object_store::{ObjectStore, count_leftover_temp_files};
use super::queries;
use super::reader::{Core, forward_reading_to_core, read_manifest};
use super::repository::{ArchiveReader, ArchiveWriter};
use super::uidset;
use super::verify::{self, VerifyProgress, VerifyReport};
use crate::clock::{Clock, Timestamp};
use crate::ids::{AccountId, ArchiveId, FolderId, LocalUid, MessageId, ObjectHash, RunId, SourceEpoch, SourceUid};

/// What was found when an archive was opened for writing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenReport {
    /// Backup runs that were still marked as running, which means the
    /// process that owned them ended without finishing. They are now marked
    /// as interrupted. Their stored messages are safe; a new run continues
    /// where they stopped.
    pub interrupted_runs: u64,
    /// Files in `.tmp/` left by writes that never finished. They are not
    /// part of the archive and are safe to delete by hand; the app does not
    /// delete them itself.
    pub leftover_temp_files: u64,
}

/// The run that is currently open, with its journal.
#[derive(Debug)]
struct ActiveRun {
    id: RunId,
    account: AccountId,
    context: RunContext,
    journal: JournalWriter,
}

/// A read-write handle on an archive directory.
///
/// While it exists, no other process can open the archive for writing
/// (AF-7). Call [`FsArchiveWriter::close`] when done: that is what makes the
/// directory safe to copy as plain files (AF-8).
pub struct FsArchiveWriter {
    // Field order is drop order: the index must be closed before the lock
    // is released, or another writer could open a database still in use.
    core: Core,
    active: Option<ActiveRun>,
    clock: Box<dyn Clock>,
    faults: Faults,
    open_report: OpenReport,
    _lock: WriterLock,
}

impl std::fmt::Debug for FsArchiveWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsArchiveWriter")
            .field("root", &self.core.layout.root())
            .field("active_run", &self.active_run())
            .finish_non_exhaustive()
    }
}

impl FsArchiveWriter {
    /// Creates a new, empty archive at `root` and opens it for writing.
    ///
    /// `root` must be named `<something>.mailarc` and must either not exist
    /// or be an empty directory; its parent must exist. The directory is
    /// created readable by its owner only where the operating system
    /// supports that (SE-4).
    ///
    /// The archive is plaintext: anyone who can read the directory can read
    /// the mail in it. Callers should say so and recommend an encrypted
    /// volume (specification section 10).
    ///
    /// # Errors
    ///
    /// - [`ArchiveError::InvalidArchiveName`] if the name has no `.mailarc` suffix.
    /// - [`ArchiveError::AlreadyExists`] if `root` exists and is not an empty directory.
    /// - [`ArchiveError::UnsafePath`] if `root` is a link.
    /// - [`ArchiveError::Io`] or [`ArchiveError::Index`] if something cannot
    ///   be written. A partly created directory is left as it is; it has no
    ///   manifest, so it will not be mistaken for an archive.
    pub fn create(root: &Path, clock: Box<dyn Clock>) -> Result<Self, ArchiveError> {
        let name = root.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if name.len() <= DIRECTORY_SUFFIX.len() || !name.ends_with(DIRECTORY_SUFFIX) {
            return Err(ArchiveError::InvalidArchiveName {
                path: root.to_path_buf(),
            });
        }
        match inspect(root)? {
            None => {
                fsio::create_private_dir(root).map_err(io_error("create the directory", root))?;
                if let Some(parent) = root.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                    fsio::sync_dir(parent).map_err(io_error("save the directory", parent))?;
                }
            }
            Some(EntryKind::Dir) => {
                let mut entries = fs::read_dir(root).map_err(io_error("list", root))?;
                if entries.next().is_some() {
                    return Err(ArchiveError::AlreadyExists {
                        path: root.to_path_buf(),
                    });
                }
            }
            Some(EntryKind::File) => {
                return Err(ArchiveError::AlreadyExists {
                    path: root.to_path_buf(),
                });
            }
        }
        let layout = Layout::new(root);
        for dir in [layout.objects_dir(), layout.journal_dir(), layout.tmp_dir()] {
            fsio::create_private_dir(&dir).map_err(io_error("create the directory", &dir))?;
        }
        let lock = WriterLock::acquire(&layout)?;
        let manifest = Manifest::new(ArchiveId::new_random(), clock.now());
        let index = Index::create(&layout.index(), &manifest)?;
        // The manifest is written last. Its presence is what makes a
        // directory an archive, so it must not exist until the rest does.
        manifest.write_new(&layout.tmp_dir().join(MANIFEST_FILE), &layout.manifest())?;
        fsio::sync_dir(root).map_err(io_error("save the directory", root))?;
        let store = ObjectStore::new(layout.clone());
        Ok(Self {
            core: Core {
                layout,
                manifest,
                index,
                store,
            },
            active: None,
            clock,
            faults: Faults::default(),
            open_report: OpenReport::default(),
            _lock: lock,
        })
    }

    /// Opens an existing archive for writing and takes the writer lock.
    ///
    /// The archive is checked as untrusted input first (see
    /// the archive module's notes on opening). An older index schema is upgraded. Runs left
    /// "running" by a process that died are marked interrupted;
    /// [`FsArchiveWriter::open_report`] says how many.
    ///
    /// # Errors
    ///
    /// Everything [`super::FsArchiveReader::open`] can return, and also:
    ///
    /// - [`ArchiveError::NewerFormat`] if the archive's format is newer than
    ///   this build writes. Nothing is changed (AF-2).
    /// - [`ArchiveError::Locked`] if another process has it open for writing.
    pub fn open(root: &Path, clock: Box<dyn Clock>) -> Result<Self, ArchiveError> {
        let (layout, manifest) = read_manifest(root)?;
        if manifest.is_newer_format() {
            return Err(ArchiveError::NewerFormat {
                found: manifest.format_version(),
                supported: super::layout::FORMAT_VERSION,
            });
        }
        // Lock before touching anything else, so that the directory
        // creation and index upgrade below never race another writer.
        let lock = WriterLock::acquire(&layout)?;
        // An archive copied by a tool that drops empty directories may lack
        // these. Recreating an empty directory changes no user data.
        for dir in [layout.objects_dir(), layout.journal_dir(), layout.tmp_dir()] {
            if !inspect_as(&dir, EntryKind::Dir)? {
                fsio::create_private_dir(&dir).map_err(io_error("create the directory", &dir))?;
            }
        }
        let core = Core::open(layout, manifest, IndexMode::ReadWrite)?;
        let interrupted_runs = apply::mark_interrupted_runs(core.index.conn())?;
        let leftover_temp_files = count_leftover_temp_files(&core.layout)?;
        Ok(Self {
            core,
            active: None,
            clock,
            faults: Faults::default(),
            open_report: OpenReport {
                interrupted_runs,
                leftover_temp_files,
            },
            _lock: lock,
        })
    }

    /// Makes the next write stop at `point` as if the process had died
    /// there. Exists only in test builds; see [`super::fault`].
    #[cfg(test)]
    pub(crate) fn arm_fault(&self, point: FaultPoint) {
        self.faults.arm(point);
    }

    /// What was found when the archive was opened.
    #[must_use]
    pub fn open_report(&self) -> OpenReport {
        self.open_report
    }

    /// The run that is open, if any.
    #[must_use]
    pub fn active_run(&self) -> Option<RunId> {
        self.active.as_ref().map(|run| run.id)
    }

    /// Closes the archive so that its directory can be copied as plain files
    /// (AF-8), and releases the writer lock (UP-6).
    ///
    /// A run that is still open is recorded as interrupted. All changes are
    /// moved from SQLite's write-ahead log into `index.sqlite` and the log
    /// is removed.
    ///
    /// Dropping the handle without calling this loses nothing that was
    /// committed, but may leave `index.sqlite-wal` next to the index until
    /// the archive is next opened; such a directory must not be copied.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Index`] or [`ArchiveError::IndexInvalid`] if the index
    /// could not be checkpointed, for example because another program is
    /// reading it. The lock is released either way.
    pub fn close(self) -> Result<(), ArchiveError> {
        let Self { core, active, .. } = self;
        if let Some(run) = active {
            apply::mark_interrupted_runs(core.index.conn())?;
            run.journal.sync()?;
        }
        core.index.close()?;
        fsio::sync_dir(core.layout.root()).map_err(io_error("save the directory", core.layout.root()))
    }
}

forward_reading_to_core!(FsArchiveWriter);

/// Returns the open run if it is the one the caller named.
fn require_run(active: &mut Option<ActiveRun>, run: RunId) -> Result<&mut ActiveRun, ArchiveError> {
    let active = active.as_mut().ok_or(ArchiveError::NoActiveRun)?;
    if active.id == run {
        Ok(active)
    } else {
        Err(ArchiveError::WrongRun {
            given: run,
            active: active.id,
        })
    }
}

/// The one way an entry reaches disk: apply to the index, append to the
/// journal, commit. See the ordering discussion in [`super::journal`].
fn commit_entry(tx: Transaction<'_>, run: &mut ActiveRun, entry: &Entry, faults: &Faults) -> Result<(), ArchiveError> {
    // Applying first means an entry the index rejects never reaches the journal.
    apply::apply(&tx, &run.context, entry)?;
    let length_before = run.journal.append(entry)?;
    // A simulated crash leaves from here: the line stays, the transaction
    // is rolled back when `tx` is dropped, exactly as after a real crash.
    faults.check(FaultPoint::BeforeIndexCommit)?;
    if let Err(error) = tx.commit() {
        // An ordinary failure, with the process still alive: take the line
        // back so the journal does not describe a change that was not made.
        let _ = run.journal.truncate_to(length_before);
        return Err(index_error("be saved")(error));
    }
    Ok(())
}

/// The folder, if it exists and belongs to the run's account.
fn folder_of_run(tx: &Transaction<'_>, run: &ActiveRun, folder: FolderId) -> Result<FolderRecord, ArchiveError> {
    queries::folder(tx, folder)?
        .filter(|record| record.account_id == run.account)
        .ok_or(ArchiveError::UnknownFolder { folder })
}

/// The folder's scan in this run, which must be in progress.
fn open_scan(tx: &Transaction<'_>, run: &ActiveRun, folder: FolderId) -> Result<RunFolderRecord, ArchiveError> {
    queries::run_folder(tx, run.id, folder)?
        .filter(|scan| scan.status == ScanStatus::Scanning)
        .ok_or(ArchiveError::ScanNotActive { folder })
}

/// A UIDVALIDITY for a folder being stored for the first time.
///
/// The low 32 bits of the current time in seconds, as mail servers commonly
/// do: it differs between a folder and a later re-creation of a folder with
/// the same name. Zero is not a valid UIDVALIDITY, so it becomes 1.
fn new_local_uidvalidity(now: Timestamp) -> u32 {
    let low_bits = now.unix_seconds().rem_euclid(1 << 32);
    u32::try_from(low_bits).unwrap_or(1).max(1)
}

impl ArchiveWriter for FsArchiveWriter {
    fn begin_run(&mut self, new: NewRun) -> Result<RunId, ArchiveError> {
        if let Some(active) = &self.active {
            return Err(ArchiveError::RunAlreadyActive { active: active.id });
        }
        let id = RunId::new_random();
        let now = self.clock.now();
        let tx = self.core.index.transaction()?;
        let entry = Entry::RunBegin(RunBegin {
            journal_version: JOURNAL_VERSION,
            run_id: id.to_string(),
            sequence: queries::next_run_sequence(&tx)?,
            archive_id: self.core.manifest.archive_id().to_string(),
            started_at: now.to_rfc3339(),
            account: AccountEntry {
                id: new.account.id().to_string(),
                label: new.account.label().to_owned(),
                host: new.account.host().to_owned(),
                port: new.account.port(),
                username: new.account.username().to_owned(),
            },
            scope: new.scope.as_str().to_owned(),
            security_profile: new.security_profile.as_str().to_owned(),
        });
        let journal_path = self.core.layout.journal(id);
        let journal_dir = self.core.layout.journal_dir();
        let journal = JournalWriter::create(&journal_path)?;
        let mut run = ActiveRun {
            id,
            account: new.account.id(),
            context: RunContext {
                run_id: id.to_string(),
                account_id: new.account.id().to_string(),
            },
            journal,
        };
        let started = fsio::sync_dir(&journal_dir)
            .map_err(io_error("save the directory", &journal_dir))
            .and_then(|()| commit_entry(tx, &mut run, &entry, &self.faults));
        match started {
            Ok(()) => {
                self.active = Some(run);
                Ok(id)
            }
            #[cfg(test)]
            Err(fault @ ArchiveError::InjectedFault) => Err(fault),
            Err(error) => {
                // The run never began. Its journal was created by this call
                // and holds at most a header nobody will ever read.
                drop(run);
                let _ = fs::remove_file(&journal_path);
                Err(error)
            }
        }
    }

    fn ensure_folder(&mut self, run: RunId, folder: &NewFolder) -> Result<FolderRecord, ArchiveError> {
        folder.validate()?;
        let Self {
            core,
            active,
            clock,
            faults,
            ..
        } = self;
        let run = require_run(active, run)?;
        let tx = core.index.transaction()?;
        let existing = queries::folder_by_wire_name(&tx, run.account, &folder.wire_name)?;
        if let Some(record) = &existing {
            let unchanged = record.display_name == folder.display_name
                && record.delimiter == folder.delimiter
                && record.attributes == folder.attributes
                && record.special_use == folder.special_use;
            if unchanged {
                return Ok(record.clone());
            }
        }
        let now = clock.now();
        let entry = Entry::Folder(FolderEntry {
            wire_name_hex: folder.wire_name.to_hex(),
            display_name: folder.display_name.clone(),
            delimiter: folder.delimiter.map(String::from),
            attributes: folder.attributes.to_vec(),
            special_use: folder.special_use.map(|role| role.as_str().to_owned()),
            local_uidvalidity: existing
                .map_or_else(|| new_local_uidvalidity(now), |record| record.local_uidvalidity.get()),
            observed_at: now.to_rfc3339(),
        });
        commit_entry(tx, run, &entry, faults)?;
        queries::folder_by_wire_name(core.index.conn(), run.account, &folder.wire_name)?
            .ok_or_else(|| invalid("folder", "it could not be read back after being stored"))
    }

    fn begin_folder_scan(&mut self, run: RunId, folder: FolderId, epoch: SourceEpoch) -> Result<(), ArchiveError> {
        let Self {
            core,
            active,
            clock,
            faults,
            ..
        } = self;
        let run = require_run(active, run)?;
        let tx = core.index.transaction()?;
        let record = folder_of_run(&tx, run, folder)?;
        if queries::run_folder(&tx, run.id, folder)?.is_some() {
            return Err(ArchiveError::ScanAlreadyRecorded { folder });
        }
        let entry = Entry::ScanBegin(ScanBegin {
            wire_name_hex: record.wire_name.to_hex(),
            source_epoch: epoch.get(),
            started_at: clock.now().to_rfc3339(),
        });
        commit_entry(tx, run, &entry, faults)
    }

    fn put_object(&mut self, bytes: &mut dyn Read) -> Result<StoredObject, ArchiveError> {
        let put = self.core.store.put(bytes, &self.faults)?;
        let origin = if !put.existed {
            ObjectOrigin::Written
        } else if queries::object_is_indexed(self.core.index.conn(), &put.hash)? {
            ObjectOrigin::AlreadyStored
        } else {
            ObjectOrigin::AdoptedOrphan
        };
        Ok(StoredObject {
            hash: put.hash,
            byte_length: put.byte_length,
            origin,
        })
    }

    fn record_occurrence(
        &mut self,
        run: RunId,
        folder: FolderId,
        object: &StoredObject,
        occurrence: &NewOccurrence,
    ) -> Result<Recorded, ArchiveError> {
        occurrence.validate()?;
        let Self {
            core,
            active,
            clock,
            faults,
            ..
        } = self;
        let run = require_run(active, run)?;
        // A `StoredObject` proves durability in the archive that issued it.
        // This cheap look at the file catches one handed over from another
        // archive, before the index is made to refer to it.
        if core.store.byte_length(&object.hash)? != Some(object.byte_length) {
            return Err(ArchiveError::ObjectMissing { hash: object.hash });
        }
        let tx = core.index.transaction()?;
        let record = folder_of_run(&tx, run, folder)?;
        let scan = open_scan(&tx, run, folder)?;
        let source = occurrence.source;
        if scan.captured_epoch != source.epoch {
            return Err(ArchiveError::EpochMismatch {
                captured: scan.captured_epoch,
                given: source.epoch,
            });
        }
        let now = clock.now().to_rfc3339();
        let wire_name_hex = record.wire_name.to_hex();

        if let Some(known) = queries::message_by_source(&tx, folder, source)? {
            if known.object_hash != object.hash {
                return Err(ArchiveError::SourceIdentityConflict {
                    epoch: source.epoch,
                    uid: source.uid,
                    existing: known.object_hash,
                    offered: object.hash,
                });
            }
            if known.flags != occurrence.flags {
                let entry = Entry::Flags(FlagsEntry {
                    wire_name_hex,
                    local_uid: known.local_uid.get(),
                    flags: occurrence.flags.to_vec(),
                    observed_at: now,
                });
                commit_entry(tx, run, &entry, faults)?;
            }
            return Ok(Recorded::AlreadyPresent {
                local_uid: known.local_uid,
            });
        }

        // After an epoch change every message is offered again under the new
        // epoch. Bind it to the occurrence that already holds these bytes,
        // one to one, so the archive does not grow a second copy of the
        // folder and local UIDs stay stable (AF-11, AF-6).
        let rebind = queries::rebind_candidate(&tx, folder, &object.hash, source.epoch, occurrence.internal_date.at)?;
        let (local_uid, first_seen_at, outcome, recorded) = match rebind {
            Some(old) => (
                old.local_uid,
                old.first_seen_at.to_rfc3339(),
                OUTCOME_REBOUND,
                Recorded::Rebound {
                    local_uid: old.local_uid,
                },
            ),
            None => {
                // AF-6: no UID left is an error, never a wrap to 1.
                let local_uid = record.next_local_uid.ok_or_else(|| ArchiveError::LocalUidsExhausted {
                    folder: record.display_name.clone(),
                })?;
                (local_uid, now.clone(), OUTCOME_STORED, Recorded::Stored { local_uid })
            }
        };
        let entry = Entry::Message(MessageEntry {
            wire_name_hex,
            local_uid: local_uid.get(),
            object_hash: object.hash.to_hex(),
            byte_length: object.byte_length,
            internal_date: occurrence.internal_date.at.to_rfc3339(),
            internal_date_origin: occurrence.internal_date.origin.as_str().to_owned(),
            flags: occurrence.flags.to_vec(),
            message_id_hint: occurrence.message_id_hint.clone(),
            source_epoch: source.epoch.get(),
            source_uid: source.uid.get(),
            first_seen_at,
            observed_at: now,
            outcome: outcome.to_owned(),
        });
        commit_entry(tx, run, &entry, faults)?;
        Ok(recorded)
    }

    fn update_flags(
        &mut self,
        run: RunId,
        folder: FolderId,
        source: SourceOccurrence,
        flags: &Flags,
    ) -> Result<bool, ArchiveError> {
        let Self {
            core,
            active,
            clock,
            faults,
            ..
        } = self;
        let run = require_run(active, run)?;
        let tx = core.index.transaction()?;
        let record = folder_of_run(&tx, run, folder)?;
        let scan = open_scan(&tx, run, folder)?;
        if scan.captured_epoch != source.epoch {
            return Err(ArchiveError::EpochMismatch {
                captured: scan.captured_epoch,
                given: source.epoch,
            });
        }
        let known = queries::message_by_source(&tx, folder, source)?
            .ok_or_else(|| invalid("source message", "no archived message has that UID and UIDVALIDITY"))?;
        if known.flags == *flags {
            return Ok(false);
        }
        let entry = Entry::Flags(FlagsEntry {
            wire_name_hex: record.wire_name.to_hex(),
            local_uid: known.local_uid.get(),
            flags: flags.to_vec(),
            observed_at: clock.now().to_rfc3339(),
        });
        commit_entry(tx, run, &entry, faults)?;
        Ok(true)
    }

    fn finish_folder_scan(
        &mut self,
        run: RunId,
        folder: FolderId,
        outcome: FolderScanOutcome,
    ) -> Result<RunFolderRecord, ArchiveError> {
        let Self {
            core,
            active,
            clock,
            faults,
            ..
        } = self;
        let run = require_run(active, run)?;
        let tx = core.index.transaction()?;
        let record = folder_of_run(&tx, run, folder)?;
        let scan = open_scan(&tx, run, folder)?;
        let finished_at = clock.now().to_rfc3339();
        let wire_name_hex = record.wire_name.to_hex();
        let entry = match outcome {
            FolderScanOutcome::Completed {
                present,
                messages_failed,
            } => {
                let present: HashSet<u32> = present.iter().map(|uid| uid.get()).collect();
                // An occurrence is still on the source only if the source
                // listed its UID under the epoch this scan captured. Anything
                // bound to an older epoch was offered again during this scan
                // and re-bound if its bytes were still there.
                let absent: Vec<u32> = queries::folder_bindings(&tx, folder)?
                    .into_iter()
                    .filter(|(_, epoch, uid)| *epoch != scan.captured_epoch || !present.contains(uid))
                    .map(|(local_uid, _, _)| local_uid)
                    .collect();
                Entry::ScanEnd(ScanEnd {
                    wire_name_hex,
                    status: ScanStatus::Completed.as_str().to_owned(),
                    uid_count: present.len() as u64,
                    lowest_uid: present.iter().min().copied(),
                    highest_uid: present.iter().max().copied(),
                    absent_local_uids: uidset::format(&absent),
                    messages_failed,
                    error: None,
                    finished_at,
                })
            }
            FolderScanOutcome::Failed { error } => {
                if error.is_empty() || error.len() > MAX_NOTE_BYTES {
                    return Err(invalid(
                        "scan error text",
                        format!("it must be 1 to {MAX_NOTE_BYTES} bytes long"),
                    ));
                }
                // No list of UIDs exists for a failed scan, so there is
                // nothing here that could mark a message absent (AF-11).
                Entry::ScanEnd(ScanEnd {
                    wire_name_hex,
                    status: ScanStatus::Failed.as_str().to_owned(),
                    uid_count: 0,
                    lowest_uid: None,
                    highest_uid: None,
                    absent_local_uids: String::new(),
                    messages_failed: 0,
                    error: Some(error),
                    finished_at,
                })
            }
        };
        commit_entry(tx, run, &entry, faults)?;
        queries::run_folder(core.index.conn(), run.id, folder)?
            .ok_or_else(|| invalid("folder scan", "it could not be read back after being stored"))
    }

    fn finish_run(&mut self, run: RunId, outcome: RunOutcome) -> Result<BackupRunRecord, ArchiveError> {
        outcome.validate()?;
        let Self {
            core,
            active,
            clock,
            faults,
            ..
        } = self;
        let run = require_run(active, run)?;
        let tx = core.index.transaction()?;
        let scans = queries::run_folders(&tx, run.id)?;
        let every_scan_completed = scans.iter().all(|scan| scan.status == ScanStatus::Completed);
        let any_message_failed = scans.iter().any(|scan| scan.counts.messages_failed > 0);
        // "Never report a level that was not reached": the caller's claims
        // are lowered to what the recorded scans support, never raised.
        let inventory_complete = outcome.inventory_complete && every_scan_completed;
        let status = match outcome.status {
            FinalRunStatus::Completed if outcome.warnings.is_empty() && inventory_complete && !any_message_failed => {
                RunStatus::Completed
            }
            FinalRunStatus::Completed => RunStatus::CompletedWithWarnings,
            FinalRunStatus::Failed => RunStatus::Failed,
            FinalRunStatus::Cancelled => RunStatus::Cancelled,
        };
        let entry = Entry::RunEnd(RunEnd {
            status: status.as_str().to_owned(),
            inventory_complete,
            warnings: outcome.warnings,
            finished_at: clock.now().to_rfc3339(),
        });
        commit_entry(tx, run, &entry, faults)?;
        let id = run.id;
        run.journal.sync()?;
        self.active = None;
        queries::run(self.core.index.conn(), id)?
            .ok_or_else(|| invalid("backup run", "it could not be read back after being stored"))
    }
}
