//! Crash-boundary tests for the durable write sequence.
//!
//! Each test arms one [`FaultPoint`], runs a write until it "crashes" there,
//! drops the archive without closing it (which is all a dying process does:
//! SQLite rolls back the open transaction and the operating system releases
//! the lock), reopens it and checks three things: nothing committed was
//! lost, nothing half-written is visible, and a retry completes cleanly.
//!
//! They live inside the crate because the fault points are compiled only
//! into test builds and are not part of the public API. The crash states
//! that can be produced through the public API alone (stopping between
//! `put_object` and `record_occurrence`, dropping without closing) are
//! covered in the integration tests.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use super::fault::FaultPoint;
use super::*;
use crate::clock::{Clock, Timestamp};
use crate::ids::{AccountId, FolderId, LocalUid, ObjectHash, RunId, SourceEpoch, SourceUid};
use crate::security::SecurityProfileKind;

#[derive(Debug, Clone)]
struct StepClock(Arc<AtomicI64>);

impl Clock for StepClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(self.0.fetch_add(1, Ordering::SeqCst)).unwrap()
    }
}

fn clock() -> Box<dyn Clock> {
    Box::new(StepClock(Arc::new(AtomicI64::new(1_797_609_600))))
}

fn new_run(account: AccountId) -> NewRun {
    NewRun {
        account: ArchivedAccount::new(account, "Anna", "mail.example.com", 993, "anna").unwrap(),
        scope: BackupScope::AllSelectableFolders,
        security_profile: SecurityProfileKind::LegacyTls,
    }
}

fn inbox() -> NewFolder {
    NewFolder {
        wire_name: FolderWireName::new(b"INBOX".to_vec()).unwrap(),
        display_name: "INBOX".to_owned(),
        delimiter: Some('.'),
        attributes: Flags::empty(),
        special_use: None,
    }
}

fn occurrence(uid: u32) -> NewOccurrence {
    NewOccurrence {
        source: SourceOccurrence {
            epoch: SourceEpoch::new(1),
            uid: SourceUid::new(uid).unwrap(),
        },
        internal_date: InternalDate {
            at: Timestamp::UNIX_EPOCH,
            origin: DateOrigin::FetchTime,
        },
        flags: Flags::empty(),
        message_id_hint: None,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    path: PathBuf,
    account: AccountId,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Crash.mailarc");
    FsArchiveWriter::create(&path, clock()).unwrap().close().unwrap();
    Fixture {
        _dir: dir,
        path,
        account: AccountId::new_random(),
    }
}

fn open(path: &Path) -> FsArchiveWriter {
    FsArchiveWriter::open(path, clock()).unwrap()
}

/// Opens the archive, begins a run and a scan of INBOX under epoch 1.
fn begin(fixture: &Fixture) -> (FsArchiveWriter, RunId, FolderId) {
    let mut archive = open(&fixture.path);
    let run = archive.begin_run(new_run(fixture.account)).unwrap();
    let folder = archive.ensure_folder(run, &inbox()).unwrap();
    archive.begin_folder_scan(run, folder.id, SourceEpoch::new(1)).unwrap();
    (archive, run, folder.id)
}

fn store(archive: &mut FsArchiveWriter, run: RunId, folder: FolderId, bytes: &[u8], uid: u32) -> Recorded {
    let object = archive.put_object(&mut &bytes[..]).unwrap();
    archive
        .record_occurrence(run, folder, &object, &occurrence(uid))
        .unwrap()
}

fn finish(mut archive: FsArchiveWriter, run: RunId, folder: FolderId, present: &[u32]) {
    let present = present.iter().map(|uid| SourceUid::new(*uid).unwrap()).collect();
    archive
        .finish_folder_scan(
            run,
            folder,
            FolderScanOutcome::Completed {
                present,
                messages_failed: 0,
            },
        )
        .unwrap();
    let outcome = RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: true,
        warnings: vec![],
    };
    archive.finish_run(run, outcome).unwrap();
    archive.close().unwrap();
}

fn journal_lines(path: &Path, run: RunId) -> Vec<String> {
    let text = std::fs::read_to_string(path.join("journal").join(format!("{run}.jsonl"))).unwrap();
    text.lines().map(str::to_owned).collect()
}

/// Message rows of the index as (local UID, source UID, hash), in UID order.
fn message_rows(path: &Path) -> Vec<(u32, u32, String)> {
    let conn = rusqlite::Connection::open(path.join("index.sqlite")).unwrap();
    let mut statement = conn
        .prepare("SELECT local_uid, source_uid, object_hash FROM messages ORDER BY local_uid")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    ObjectHash::of(bytes).to_hex()
}

#[test]
fn crash_after_the_temporary_file_is_written() {
    let fixture = fixture();
    let (mut archive, _run, folder) = begin(&fixture);
    archive.arm_fault(FaultPoint::AfterTempWrite);
    assert!(matches!(
        archive.put_object(&mut &b"message"[..]),
        Err(ArchiveError::InjectedFault)
    ));
    drop(archive);

    // Only a stray temporary file exists. No object, no row.
    let mut archive = open(&fixture.path);
    assert_eq!(archive.open_report().leftover_temp_files, 1);
    assert_eq!(archive.open_report().interrupted_runs, 1);
    let report = archive.verify(&mut |_| {}).unwrap();
    assert!(report.is_clean() && report.orphans.is_empty() && report.objects_checked == 0);
    assert!(archive.messages(folder, None, 10).unwrap().is_empty());

    // The retry stores the message normally; the leftover is not touched.
    let run = archive.begin_run(new_run(fixture.account)).unwrap();
    archive.begin_folder_scan(run, folder, SourceEpoch::new(1)).unwrap();
    let object = archive.put_object(&mut &b"message"[..]).unwrap();
    assert_eq!(object.origin(), ObjectOrigin::Written);
    archive.record_occurrence(run, folder, &object, &occurrence(1)).unwrap();
    finish(archive, run, folder, &[1]);
    assert_eq!(std::fs::read_dir(fixture.path.join(".tmp")).unwrap().count(), 1);
    assert_eq!(message_rows(&fixture.path), [(1, 1, hex(b"message"))]);
}

#[test]
fn crash_after_the_object_is_published() {
    let fixture = fixture();
    let (mut archive, _run, folder) = begin(&fixture);
    archive.arm_fault(FaultPoint::AfterPublish);
    assert!(matches!(
        archive.put_object(&mut &b"message"[..]),
        Err(ArchiveError::InjectedFault)
    ));
    drop(archive);

    // A complete object exists that the index does not know: an orphan.
    let mut archive = open(&fixture.path);
    assert_eq!(archive.open_report().leftover_temp_files, 0);
    let report = archive.verify(&mut |_| {}).unwrap();
    assert!(report.is_clean());
    assert_eq!(report.orphans, [ObjectHash::of(b"message")]);

    // The retry verifies and adopts it instead of writing a second copy.
    let run = archive.begin_run(new_run(fixture.account)).unwrap();
    archive.begin_folder_scan(run, folder, SourceEpoch::new(1)).unwrap();
    let object = archive.put_object(&mut &b"message"[..]).unwrap();
    assert_eq!(object.origin(), ObjectOrigin::AdoptedOrphan);
    archive.record_occurrence(run, folder, &object, &occurrence(1)).unwrap();
    assert!(archive.verify(&mut |_| {}).unwrap().orphans.is_empty());
    finish(archive, run, folder, &[1]);
}

#[test]
fn crash_before_the_index_commit_then_a_plain_retry() {
    let fixture = fixture();
    let (mut archive, run, folder) = begin(&fixture);
    store(&mut archive, run, folder, b"committed", 1);
    let object = archive.put_object(&mut &b"in flight"[..]).unwrap();
    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    let crashed = archive.record_occurrence(run, folder, &object, &occurrence(2));
    assert!(matches!(crashed, Err(ArchiveError::InjectedFault)));
    drop(archive);

    // The journal has the line; the index does not have the row.
    assert_eq!(
        journal_lines(&fixture.path, run)
            .iter()
            .filter(|l| l.contains("\"type\":\"message\""))
            .count(),
        2
    );
    assert_eq!(message_rows(&fixture.path), [(1, 1, hex(b"committed"))]);

    let mut archive = open(&fixture.path);
    // The earlier message is intact, the in-flight one is an orphan, and the
    // UID it would have had was not consumed.
    assert_eq!(
        archive.verify(&mut |_| {}).unwrap().orphans,
        [ObjectHash::of(b"in flight")]
    );
    assert_eq!(
        archive.folder(folder).unwrap().unwrap().next_local_uid,
        Some(LocalUid::new(2).unwrap())
    );
    assert_eq!(archive.known_source_uids(folder, SourceEpoch::new(1)).unwrap().len(), 1);

    let run2 = archive.begin_run(new_run(fixture.account)).unwrap();
    archive.begin_folder_scan(run2, folder, SourceEpoch::new(1)).unwrap();
    let retried = store(&mut archive, run2, folder, b"in flight", 2);
    assert_eq!(
        retried,
        Recorded::Stored {
            local_uid: LocalUid::new(2).unwrap()
        }
    );
    finish(archive, run2, folder, &[1, 2]);

    // Nothing lost, nothing duplicated, and the journals still rebuild to
    // exactly this index even though one of them has a line that never
    // committed.
    let expected = vec![(1, 1, hex(b"committed")), (2, 2, hex(b"in flight"))];
    assert_eq!(message_rows(&fixture.path), expected);
    let report = rebuild_index(&fixture.path, &*clock()).unwrap();
    assert!(report.skipped_lines.is_empty());
    assert_eq!(message_rows(&fixture.path), expected);
    let reader = FsArchiveReader::open(&fixture.path).unwrap();
    assert!(reader.verify(&mut |_| {}).unwrap().is_clean());
    assert_eq!(
        reader
            .runs()
            .unwrap()
            .iter()
            .map(|r| r.counts.messages_stored)
            .collect::<Vec<_>>(),
        [1, 1]
    );
}

#[test]
fn crash_before_the_index_commit_then_another_message_takes_the_uid() {
    let fixture = fixture();
    let (mut archive, run, folder) = begin(&fixture);
    let object = archive.put_object(&mut &b"first attempt"[..]).unwrap();
    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    assert!(
        archive
            .record_occurrence(run, folder, &object, &occurrence(10))
            .is_err()
    );
    drop(archive);

    // After the restart a different message is stored first and receives the
    // local UID the crashed write had written into the journal. Then the
    // crashed message is retried and receives the next one.
    let (mut archive, run2, folder) = {
        let mut archive = open(&fixture.path);
        let run2 = archive.begin_run(new_run(fixture.account)).unwrap();
        archive.begin_folder_scan(run2, folder, SourceEpoch::new(1)).unwrap();
        (archive, run2, folder)
    };
    assert_eq!(store(&mut archive, run2, folder, b"overtaker", 11).local_uid().get(), 1);
    assert_eq!(
        store(&mut archive, run2, folder, b"first attempt", 10)
            .local_uid()
            .get(),
        2
    );
    finish(archive, run2, folder, &[10, 11]);

    let expected = vec![(1, 11, hex(b"overtaker")), (2, 10, hex(b"first attempt"))];
    assert_eq!(message_rows(&fixture.path), expected);
    // Replay: the void line claims UID 1 for "first attempt"; the later
    // lines must win, and the source identity must end up on one row only.
    rebuild_index(&fixture.path, &*clock()).unwrap();
    assert_eq!(message_rows(&fixture.path), expected);
    let conn = rusqlite::Connection::open(fixture.path.join("index.sqlite")).unwrap();
    let observations: i64 = conn
        .query_row("SELECT count(*) FROM source_observations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(observations, 2);
}

#[test]
fn crash_before_the_index_commit_where_the_retry_gets_a_different_uid_first() {
    // The same crash, but the retry of the crashed message happens after
    // another message has taken its UID and the void line's UID is never
    // overwritten by the retry itself: UID 1 goes to "overtaker", the
    // crashed message becomes UID 2. Covered above. Here the order is
    // reversed: the crashed message is retried under UID 1 (same UID as the
    // void line) and the journal then simply contains the line twice.
    let fixture = fixture();
    let (mut archive, run, folder) = begin(&fixture);
    let object = archive.put_object(&mut &b"message"[..]).unwrap();
    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    assert!(
        archive
            .record_occurrence(run, folder, &object, &occurrence(10))
            .is_err()
    );
    // The process survives this time (an injected fault stands in for an
    // error after the journal write) and retries in the same run.
    let retried = archive
        .record_occurrence(run, folder, &object, &occurrence(10))
        .unwrap();
    assert_eq!(retried.local_uid().get(), 1);
    finish(archive, run, folder, &[10]);

    assert_eq!(
        journal_lines(&fixture.path, run)
            .iter()
            .filter(|l| l.contains("\"type\":\"message\""))
            .count(),
        2
    );
    let expected = vec![(1, 10, hex(b"message"))];
    assert_eq!(message_rows(&fixture.path), expected);
    rebuild_index(&fixture.path, &*clock()).unwrap();
    assert_eq!(message_rows(&fixture.path), expected);
    // The message is counted once, in the live index and after the rebuild,
    // although its line appears twice: counts come from rows, not lines.
    let reader = FsArchiveReader::open(&fixture.path).unwrap();
    assert_eq!(reader.messages(folder, None, 10).unwrap().len(), 1);
    assert_eq!(reader.runs().unwrap()[0].counts.messages_stored, 1);
    assert_eq!(reader.messages(folder, None, 10).unwrap()[0].stored_by_run, run);
}

#[test]
fn a_void_line_that_is_never_retried_resurfaces_only_in_a_rebuild() {
    let fixture = fixture();
    let (mut archive, run, folder) = begin(&fixture);
    let object = archive.put_object(&mut &b"seen once, then gone"[..]).unwrap();
    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    assert!(archive.record_occurrence(run, folder, &object, &occurrence(5)).is_err());
    drop(archive);
    open(&fixture.path).close().unwrap();
    assert!(message_rows(&fixture.path).is_empty());

    // Documented behaviour: the rebuild errs on the side of keeping mail.
    // The line describes a real message whose bytes are in the store.
    rebuild_index(&fixture.path, &*clock()).unwrap();
    assert_eq!(message_rows(&fixture.path), [(1, 5, hex(b"seen once, then gone"))]);
    assert!(
        FsArchiveReader::open(&fixture.path)
            .unwrap()
            .verify(&mut |_| {})
            .unwrap()
            .is_clean()
    );
}

#[test]
fn crash_while_beginning_a_run_leaves_no_run_behind() {
    let fixture = fixture();
    let mut archive = open(&fixture.path);
    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    assert!(matches!(
        archive.begin_run(new_run(fixture.account)),
        Err(ArchiveError::InjectedFault)
    ));
    assert_eq!(archive.active_run(), None);
    drop(archive);

    let mut archive = open(&fixture.path);
    assert_eq!(archive.open_report().interrupted_runs, 0);
    assert!(archive.runs().unwrap().is_empty());
    assert!(archive.accounts().unwrap().is_empty());
    // The next run takes sequence 1; nothing was consumed.
    let run = archive.begin_run(new_run(fixture.account)).unwrap();
    let outcome = RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: true,
        warnings: vec![],
    };
    assert_eq!(archive.finish_run(run, outcome).unwrap().sequence, 1);
    archive.close().unwrap();

    // The crashed attempt left a journal with only a header. A rebuild sees
    // two journals claiming sequence 1 and keeps one run, reporting the other.
    let report = rebuild_index(&fixture.path, &*clock()).unwrap();
    assert_eq!(report.runs_replayed, 1);
    assert_eq!(report.skipped_journals.len(), 1);
}

#[test]
fn crashes_in_the_bookkeeping_steps_roll_back_cleanly() {
    let fixture = fixture();
    let mut archive = open(&fixture.path);
    let run = archive.begin_run(new_run(fixture.account)).unwrap();

    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    assert!(archive.ensure_folder(run, &inbox()).is_err());
    assert!(archive.folders(fixture.account).unwrap().is_empty());
    let folder = archive.ensure_folder(run, &inbox()).unwrap().id;

    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    assert!(archive.begin_folder_scan(run, folder, SourceEpoch::new(1)).is_err());
    assert!(archive.run_folders(run).unwrap().is_empty());
    archive.begin_folder_scan(run, folder, SourceEpoch::new(1)).unwrap();
    store(&mut archive, run, folder, b"m", 1);

    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    let flags = Flags::new(["\\Seen"]).unwrap();
    assert!(archive.update_flags(run, folder, occurrence(1).source, &flags).is_err());
    assert!(
        archive
            .message(folder, LocalUid::FIRST)
            .unwrap()
            .unwrap()
            .flags
            .is_empty()
    );

    // A completed scan that would have marked the message absent must not
    // have done so if its transaction never committed.
    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    let gone = FolderScanOutcome::Completed {
        present: vec![],
        messages_failed: 0,
    };
    assert!(archive.finish_folder_scan(run, folder, gone).is_err());
    let message = archive.message(folder, LocalUid::FIRST).unwrap().unwrap();
    assert_eq!(message.source_presence, SourcePresence::Present);
    assert_eq!(archive.run_folders(run).unwrap()[0].status, ScanStatus::Scanning);

    archive.arm_fault(FaultPoint::BeforeIndexCommit);
    let outcome = RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: true,
        warnings: vec![],
    };
    assert!(archive.finish_run(run, outcome.clone()).is_err());
    assert_eq!(archive.active_run(), Some(run));
    assert_eq!(archive.runs().unwrap()[0].status, RunStatus::Running);

    // Every step can simply be done again.
    finish(archive, run, folder, &[1]);
    let reader = FsArchiveReader::open(&fixture.path).unwrap();
    assert_eq!(reader.runs().unwrap()[0].status, RunStatus::Completed);
    assert_eq!(
        reader
            .message(folder, LocalUid::FIRST)
            .unwrap()
            .unwrap()
            .source_presence,
        SourcePresence::Present
    );
}
