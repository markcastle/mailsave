//! Shared helpers for the archive integration tests.
//!
//! These tests use only the crate's public API, plus `rusqlite` and plain
//! file operations to play the part of an attacker or a failing disk.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use mailsave_core::archive::{
    ArchiveReader, ArchiveWriter, ArchivedAccount, BackupScope, DateOrigin, FinalRunStatus, Flags, FolderRecord,
    FolderScanOutcome, FolderWireName, FsArchiveWriter, InternalDate, NewFolder, NewOccurrence, NewRun, Recorded,
    RunOutcome, SourceOccurrence,
};
use mailsave_core::clock::{Clock, Timestamp};
use mailsave_core::ids::{AccountId, FolderId, RunId, SourceEpoch, SourceUid};
use mailsave_core::security::SecurityProfileKind;

/// 2026-12-18T16:00:00Z, the instant every test archive is "created".
pub const START: i64 = 1_797_609_600;

/// A clock that moves forward one second every time it is read, so that
/// every timestamp in a test archive is distinct and predictable.
#[derive(Debug, Clone)]
pub struct StepClock(Arc<AtomicI64>);

impl StepClock {
    pub fn new() -> Self {
        Self(Arc::new(AtomicI64::new(START)))
    }
}

impl Clock for StepClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(self.0.fetch_add(1, Ordering::SeqCst)).unwrap()
    }
}

pub fn clock() -> Box<dyn Clock> {
    Box::new(StepClock::new())
}

/// A temporary directory and the path of an archive inside it.
pub fn archive_path() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Family.mailarc");
    (dir, path)
}

pub fn create(path: &Path) -> FsArchiveWriter {
    FsArchiveWriter::create(path, clock()).unwrap()
}

pub fn open(path: &Path) -> FsArchiveWriter {
    FsArchiveWriter::open(path, clock()).unwrap()
}

pub fn account(id: AccountId) -> ArchivedAccount {
    ArchivedAccount::new(id, "Anna", "mail.example.com", 993, "anna").unwrap()
}

pub fn new_run(id: AccountId) -> NewRun {
    NewRun {
        account: account(id),
        scope: BackupScope::AllSelectableFolders,
        security_profile: SecurityProfileKind::Strict,
    }
}

pub fn new_folder(wire_name: &[u8]) -> NewFolder {
    NewFolder {
        wire_name: FolderWireName::new(wire_name.to_vec()).unwrap(),
        display_name: String::from_utf8_lossy(wire_name).into_owned(),
        delimiter: Some('/'),
        attributes: Flags::new(["\\HasNoChildren"]).unwrap(),
        special_use: None,
    }
}

pub fn source(epoch: u32, uid: u32) -> SourceOccurrence {
    SourceOccurrence {
        epoch: SourceEpoch::new(epoch),
        uid: SourceUid::new(uid).unwrap(),
    }
}

pub fn occurrence(epoch: u32, uid: u32, flags: &[&str]) -> NewOccurrence {
    NewOccurrence {
        source: source(epoch, uid),
        internal_date: InternalDate {
            at: Timestamp::from_unix_seconds(1_600_000_000 + i64::from(uid)).unwrap(),
            origin: DateOrigin::Server,
        },
        flags: Flags::new(flags.iter().copied()).unwrap(),
        message_id_hint: Some(format!("<{uid}@example.com>")),
    }
}

pub fn uids(list: &[u32]) -> Vec<SourceUid> {
    list.iter().map(|uid| SourceUid::new(*uid).unwrap()).collect()
}

pub fn completed(present: &[u32]) -> FolderScanOutcome {
    FolderScanOutcome::Completed {
        present: uids(present),
        messages_failed: 0,
    }
}

pub fn ok_outcome() -> RunOutcome {
    RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: true,
        warnings: vec![],
    }
}

/// Stores bytes and records them as one occurrence.
pub fn store(
    archive: &mut FsArchiveWriter,
    run: RunId,
    folder: FolderId,
    bytes: &[u8],
    epoch: u32,
    uid: u32,
) -> Recorded {
    let object = archive.put_object(&mut &bytes[..]).unwrap();
    archive
        .record_occurrence(run, folder, &object, &occurrence(epoch, uid, &[]))
        .unwrap()
}

/// Opens a run, ensures a folder and starts its scan.
pub fn begin(
    archive: &mut FsArchiveWriter,
    account_id: AccountId,
    wire_name: &[u8],
    epoch: u32,
) -> (RunId, FolderRecord) {
    let run = archive.begin_run(new_run(account_id)).unwrap();
    let folder = archive.ensure_folder(run, &new_folder(wire_name)).unwrap();
    archive
        .begin_folder_scan(run, folder.id, SourceEpoch::new(epoch))
        .unwrap();
    (run, folder)
}

/// One complete, successful backup run of one folder with the given
/// (uid, bytes) messages, all of which the source lists.
pub fn backup_folder(
    archive: &mut FsArchiveWriter,
    account_id: AccountId,
    wire_name: &[u8],
    epoch: u32,
    messages: &[(u32, &[u8])],
) -> (RunId, FolderRecord) {
    let (run, folder) = begin(archive, account_id, wire_name, epoch);
    let known = archive.known_source_uids(folder.id, SourceEpoch::new(epoch)).unwrap();
    for (uid, bytes) in messages {
        if !known.iter().any(|k| k.get() == *uid) {
            store(archive, run, folder.id, bytes, epoch, *uid);
        }
    }
    let present: Vec<u32> = messages.iter().map(|(uid, _)| *uid).collect();
    archive.finish_folder_scan(run, folder.id, completed(&present)).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();
    (run, folder)
}

/// Every row of every table of an index, as text, for comparing two indexes.
pub fn dump_index(index: &Path) -> String {
    let conn = rusqlite::Connection::open_with_flags(index, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut out = String::new();
    for (table, order) in [
        ("archive_meta", "id"),
        ("archived_accounts", "id"),
        ("folders", "id"),
        ("objects", "hash"),
        ("messages", "id"),
        ("source_observations", "folder_id, source_epoch, source_uid"),
        ("backup_runs", "sequence"),
        ("backup_run_folders", "run_id, folder_id"),
    ] {
        out.push_str(&format!("== {table}\n"));
        let mut statement = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))
            .unwrap();
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let cells: Vec<String> = (0..columns)
                .map(|i| format!("{:?}", row.get::<_, rusqlite::types::Value>(i).unwrap()))
                .collect();
            out.push_str(&cells.join(" | "));
            out.push('\n');
        }
    }
    out
}

/// Copies a directory tree with plain file operations, as a person would.
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// The names in a directory, sorted.
pub fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}
