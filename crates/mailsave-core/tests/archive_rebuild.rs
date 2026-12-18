//! Rebuilding the index from the journals (specification AF-12).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::path::Path;

use common::*;
use mailsave_core::archive::{
    ArchiveError, ArchiveReader, ArchiveWriter, FinalRunStatus, Flags, FolderScanOutcome, FsArchiveReader,
    FsArchiveWriter, RunOutcome, RunStatus, SpecialUse, rebuild_index,
};
use mailsave_core::ids::{AccountId, LocalUid, SourceEpoch};

/// Builds an archive that exercises every kind of journal line and every
/// state a run can end in, closes it, and returns the accounts used.
fn eventful_archive(path: &Path) -> (AccountId, AccountId) {
    let (anna, ben) = (AccountId::new_random(), AccountId::new_random());
    let mut archive = create(path);

    // Run 1: two folders, duplicates within and across them, awkward bytes.
    let run = archive.begin_run(new_run(anna)).unwrap();
    let inbox = archive.ensure_folder(run, &new_folder(b"INBOX")).unwrap();
    let raw_name = archive.ensure_folder(run, &new_folder(b"Entw\xfcrfe")).unwrap();
    archive.begin_folder_scan(run, inbox.id, SourceEpoch::new(10)).unwrap();
    store(&mut archive, run, inbox.id, b"alpha", 10, 1);
    store(&mut archive, run, inbox.id, b"alpha", 10, 2);
    store(&mut archive, run, inbox.id, b"beta \0 \xff", 10, 3);
    store(&mut archive, run, inbox.id, b"gamma", 10, 4);
    archive
        .finish_folder_scan(run, inbox.id, completed(&[1, 2, 3, 4]))
        .unwrap();
    archive
        .begin_folder_scan(run, raw_name.id, SourceEpoch::new(0))
        .unwrap();
    store(&mut archive, run, raw_name.id, b"alpha", 0, 1);
    archive.finish_folder_scan(run, raw_name.id, completed(&[1])).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();

    // Run 2: flags change, one message vanishes, one arrives, folder metadata
    // changes, one folder's scan fails, and the run carries a warning.
    let run = archive.begin_run(new_run(anna)).unwrap();
    let mut renamed = new_folder(b"Entw\xfcrfe");
    renamed.display_name = "Drafts".to_owned();
    renamed.special_use = Some(SpecialUse::Drafts);
    renamed.delimiter = None;
    archive.ensure_folder(run, &renamed).unwrap();
    archive.begin_folder_scan(run, inbox.id, SourceEpoch::new(10)).unwrap();
    archive
        .update_flags(
            run,
            inbox.id,
            source(10, 1),
            &Flags::new(["\\Seen", "$Label1"]).unwrap(),
        )
        .unwrap();
    let again = archive.put_object(&mut &b"alpha"[..]).unwrap();
    archive
        .record_occurrence(run, inbox.id, &again, &occurrence(10, 2, &["\\Flagged"]))
        .unwrap();
    store(&mut archive, run, inbox.id, b"delta", 10, 9);
    archive
        .finish_folder_scan(
            run,
            inbox.id,
            FolderScanOutcome::Completed {
                present: uids(&[1, 2, 4, 9, 12]),
                messages_failed: 1,
            },
        )
        .unwrap();
    archive
        .begin_folder_scan(run, raw_name.id, SourceEpoch::new(0))
        .unwrap();
    archive
        .finish_folder_scan(
            run,
            raw_name.id,
            FolderScanOutcome::Failed {
                error: "NO [UNAVAILABLE] try later".to_owned(),
            },
        )
        .unwrap();
    let outcome = RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: true,
        warnings: vec![
            "folder \"Drafts\" could not be scanned".to_owned(),
            "naïve ünïcode \u{1f4e7}".to_owned(),
        ],
    };
    archive.finish_run(run, outcome).unwrap();

    // Run 3: a second account that shares content with the first.
    backup_folder(&mut archive, ben, b"INBOX", 5, &[(1, b"alpha"), (2, b"epsilon")]);

    // Run 4: the first account's server renumbers the folder (epoch change).
    let run = archive.begin_run(new_run(anna)).unwrap();
    archive.begin_folder_scan(run, inbox.id, SourceEpoch::new(11)).unwrap();
    store(&mut archive, run, inbox.id, b"gamma", 11, 100);
    store(&mut archive, run, inbox.id, b"alpha", 11, 101);
    store(&mut archive, run, inbox.id, b"zeta", 11, 102);
    archive
        .finish_folder_scan(run, inbox.id, completed(&[100, 101, 102]))
        .unwrap();
    archive
        .finish_run(
            run,
            RunOutcome {
                status: FinalRunStatus::Failed,
                inventory_complete: false,
                warnings: vec![],
            },
        )
        .unwrap();

    // Run 5: cancelled with a scan still open.
    let run = archive.begin_run(new_run(ben)).unwrap();
    let ben_inbox = archive.ensure_folder(run, &new_folder(b"INBOX")).unwrap();
    archive
        .begin_folder_scan(run, ben_inbox.id, SourceEpoch::new(5))
        .unwrap();
    store(&mut archive, run, ben_inbox.id, b"eta", 5, 3);
    archive
        .finish_run(
            run,
            RunOutcome {
                status: FinalRunStatus::Cancelled,
                inventory_complete: false,
                warnings: vec![],
            },
        )
        .unwrap();

    // Run 6: never finished. Closing records it as interrupted.
    let run = archive.begin_run(new_run(anna)).unwrap();
    archive.begin_folder_scan(run, inbox.id, SourceEpoch::new(11)).unwrap();
    store(&mut archive, run, inbox.id, b"theta", 11, 103);
    archive.close().unwrap();
    (anna, ben)
}

#[test]
fn a_rebuilt_index_equals_the_original() {
    let (_dir, path) = archive_path();
    let (anna, _ben) = eventful_archive(&path);
    let index = path.join("index.sqlite");
    let original = dump_index(&index);
    let original_bytes = fs::read(&index).unwrap();
    let journals_before = names(&path.join("journal"));
    assert_eq!(journals_before.len(), 6);
    // The archive really is as eventful as intended.
    assert!(original.contains("completed_with_warnings") && original.contains("interrupted"));
    assert!(original.contains("cancelled") && original.contains("failed") && original.contains("absent"));

    let report = rebuild_index(&path, &StepClock::new()).unwrap();
    assert_eq!(report.runs_replayed, 6);
    assert!(report.skipped_lines.is_empty(), "{:?}", report.skipped_lines);
    assert!(report.skipped_journals.is_empty(), "{:?}", report.skipped_journals);
    assert_eq!(report.interrupted_runs, 1);
    assert!(report.entries_applied > 30);

    assert_eq!(dump_index(&index), original);

    // The old index was renamed and kept, byte for byte. Nothing was deleted.
    let previous = report.previous_index.unwrap();
    assert_eq!(previous, path.join("index.sqlite.replaced-20261218T160000Z"));
    assert_eq!(fs::read(&previous).unwrap(), original_bytes);
    assert_eq!(names(&path.join("journal")), journals_before);
    assert!(names(&path.join(".tmp")).is_empty());
    assert!(!path.join("index.sqlite-wal").exists());

    // The rebuilt archive is fully usable: it verifies, and a new backup
    // carries on with the next local UID and the next run sequence.
    let mut archive = open(&path);
    assert_eq!(archive.open_report().interrupted_runs, 0);
    assert!(archive.verify(&mut |_| {}).unwrap().is_clean());
    let inbox = archive.folders(anna).unwrap().remove(0);
    let highest = archive
        .messages(inbox.id, None, 100)
        .unwrap()
        .last()
        .unwrap()
        .local_uid
        .get();
    let run = archive.begin_run(new_run(anna)).unwrap();
    archive.begin_folder_scan(run, inbox.id, SourceEpoch::new(11)).unwrap();
    let recorded = store(&mut archive, run, inbox.id, b"after the rebuild", 11, 500);
    assert_eq!(recorded.local_uid().get(), highest + 1);
    assert_eq!(archive.finish_run(run, ok_outcome()).unwrap().sequence, 7);
    archive.close().unwrap();

    // A second rebuild keeps both earlier indexes.
    let second = rebuild_index(&path, &StepClock::new()).unwrap();
    assert_eq!(
        second.previous_index.unwrap(),
        path.join("index.sqlite.replaced-20261218T160000Z-2")
    );
    assert!(previous.exists());
}

#[test]
fn a_lost_index_is_recreated_from_the_journals_alone() {
    let (_dir, path) = archive_path();
    eventful_archive(&path);
    let index = path.join("index.sqlite");
    let original = dump_index(&index);
    fs::remove_file(&index).unwrap();
    assert!(matches!(
        FsArchiveReader::open(&path),
        Err(ArchiveError::IndexMissing { .. })
    ));

    let report = rebuild_index(&path, &StepClock::new()).unwrap();
    assert_eq!(report.previous_index, None);
    assert_eq!(dump_index(&index), original);
    let reader = FsArchiveReader::open(&path).unwrap();
    assert!(reader.verify(&mut |_| {}).unwrap().is_clean());
    assert_eq!(reader.runs().unwrap().last().unwrap().status, RunStatus::Interrupted);
}

#[test]
fn a_damaged_index_is_set_aside_with_its_side_files() {
    let (_dir, path) = archive_path();
    eventful_archive(&path);
    let index = path.join("index.sqlite");
    let original = dump_index(&index);
    fs::write(&index, b"scrambled beyond recognition").unwrap();
    // A stale write-ahead log from the damaged database must not be left
    // next to the new index.
    fs::write(path.join("index.sqlite-wal"), b"stale log").unwrap();

    let report = rebuild_index(&path, &StepClock::new()).unwrap();
    let previous = report.previous_index.unwrap();
    assert_eq!(fs::read(&previous).unwrap(), b"scrambled beyond recognition");
    assert_eq!(
        fs::read(path.join("index.sqlite-wal.replaced-20261218T160000Z")).unwrap(),
        b"stale log"
    );
    assert!(!path.join("index.sqlite-wal").exists());
    assert_eq!(dump_index(&index), original);
    FsArchiveWriter::open(&path, clock()).unwrap().close().unwrap();
}

#[test]
fn damaged_and_foreign_journal_content_is_skipped_and_reported() {
    let (dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut archive = create(&path);
    let (run, folder) = backup_folder(
        &mut archive,
        account,
        b"INBOX",
        1,
        &[(1, b"one"), (2, b"two"), (3, b"three")],
    );
    archive.close().unwrap();

    // Damage the journal: garbage in the middle, a line that refers to a
    // folder nobody declared, a path-like hash, and a torn final line.
    let journal_path = path.join("journal").join(format!("{run}.jsonl"));
    let lines: Vec<String> = fs::read_to_string(&journal_path)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let message_two = lines.iter().position(|l| l.contains("\"source_uid\":2")).unwrap();
    let mut damaged = lines.clone();
    damaged[message_two] = "\u{0}\u{0}\u{0} disk error \u{0}".to_owned();
    damaged.push(
        lines[message_two]
            .replace("494e424f58", "deadbeef")
            .replace("\"local_uid\":2", "\"local_uid\":7"),
    );
    damaged.push(lines[message_two].replacen("\"object_hash\":\"", "\"object_hash\":\"../../", 1));
    // The source identity of message three under a second local UID.
    let message_three = lines.iter().position(|l| l.contains("\"source_uid\":3")).unwrap();
    damaged.push(lines[message_three].replace("\"local_uid\":3", "\"local_uid\":9"));
    // Flags for a message that was never stored, and a second end of the
    // scan and of the run.
    damaged.push(
        "{\"type\":\"flags\",\"wire_name_hex\":\"494e424f58\",\"local_uid\":55,\"flags\":[],\
         \"observed_at\":\"2026-12-18T16:00:00Z\"}"
            .to_owned(),
    );
    damaged.push(
        lines
            .iter()
            .find(|l| l.contains("\"type\":\"scan_end\""))
            .unwrap()
            .clone(),
    );
    damaged.push(
        lines
            .iter()
            .find(|l| l.contains("\"type\":\"run_end\""))
            .unwrap()
            .clone(),
    );
    damaged.push("{\"type\":\"message\",\"wire_name_hex\":\"49".to_owned());
    fs::write(&journal_path, damaged.join("\n")).unwrap();

    // Plant things in journal/ that are not this archive's journals.
    let journal_dir = path.join("journal");
    fs::write(journal_dir.join("notes.txt"), b"hello").unwrap();
    fs::write(journal_dir.join("not-a-uuid.jsonl"), b"{}").unwrap();
    fs::write(journal_dir.join("123e4567-e89b-42d3-a456-426614174000.jsonl"), b"").unwrap();
    fs::create_dir(journal_dir.join("223e4567-e89b-42d3-a456-426614174000.jsonl")).unwrap();
    // A valid journal copied in from a different archive.
    let other = dir.path().join("Other.mailarc");
    let mut other_archive = create(&other);
    let (other_run, _) = backup_folder(&mut other_archive, account, b"INBOX", 1, &[(1, b"from elsewhere")]);
    other_archive.close().unwrap();
    let foreign = format!("{other_run}.jsonl");
    fs::copy(other.join("journal").join(&foreign), journal_dir.join(&foreign)).unwrap();
    // A journal whose name and header disagree.
    fs::copy(
        &journal_path,
        journal_dir.join("323e4567-e89b-42d3-a456-426614174000.jsonl"),
    )
    .unwrap();

    let report = rebuild_index(&path, &StepClock::new()).unwrap();
    assert_eq!(report.runs_replayed, 1);
    let skipped_files: Vec<&str> = report.skipped_journals.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(skipped_files.len(), 6, "{:?}", report.skipped_journals);
    for name in ["notes.txt", "not-a-uuid.jsonl", foreign.as_str()] {
        assert!(skipped_files.contains(&name), "{name}");
    }
    assert!(
        report
            .skipped_journals
            .iter()
            .any(|(_, reason)| reason.contains("different archive"))
    );
    assert!(
        report
            .skipped_journals
            .iter()
            .any(|(_, reason)| reason.contains("does not match"))
    );
    assert_eq!(report.skipped_lines.len(), 8, "{:?}", report.skipped_lines);
    for reason in [
        "no folder line",
        "another occurrence",
        "no message line",
        "not in progress",
        "not open",
    ] {
        assert!(
            report.skipped_lines.iter().any(|s| s.reason.contains(reason)),
            "{reason}"
        );
    }
    assert!(report.skipped_lines.iter().all(|s| s.file == format!("{run}.jsonl")));

    // Everything that could be recovered was: two of the three messages.
    let reader = FsArchiveReader::open(&path).unwrap();
    let recovered: Vec<u32> = reader
        .messages(folder.id, None, 10)
        .unwrap()
        .iter()
        .map(|m| m.local_uid.get())
        .collect();
    assert_eq!(recovered, [1, 3]);
    assert_eq!(
        reader.folder(folder.id).unwrap().unwrap().next_local_uid,
        Some(LocalUid::new(4).unwrap())
    );
    // The lost message's bytes are still in the store, reported as an orphan.
    let verify = reader.verify(&mut |_| {}).unwrap();
    assert!(verify.is_clean());
    assert_eq!(verify.orphans, [mailsave_core::ids::ObjectHash::of(b"two")]);
    assert_eq!(reader.accounts().unwrap().len(), 1);
}

#[test]
fn an_archive_with_no_journals_rebuilds_to_an_empty_index() {
    let (_dir, path) = archive_path();
    create(&path).close().unwrap();
    fs::remove_dir(path.join("journal")).unwrap();
    fs::remove_dir(path.join(".tmp")).unwrap();
    let before = dump_index(&path.join("index.sqlite"));
    let report = rebuild_index(&path, &StepClock::new()).unwrap();
    assert_eq!((report.runs_replayed, report.entries_applied), (0, 0));
    assert_eq!(dump_index(&path.join("index.sqlite")), before);
    assert!(FsArchiveReader::open(&path).unwrap().accounts().unwrap().is_empty());
}

#[test]
fn rebuild_refuses_an_open_archive_and_a_non_archive() {
    let (dir, path) = archive_path();
    let archive = create(&path);
    assert!(matches!(
        rebuild_index(&path, &StepClock::new()),
        Err(ArchiveError::Locked { .. })
    ));
    archive.close().unwrap();

    let empty = dir.path().join("Empty.mailarc");
    fs::create_dir(&empty).unwrap();
    assert!(matches!(
        rebuild_index(&empty, &StepClock::new()),
        Err(ArchiveError::NotAnArchive { .. })
    ));
    assert!(names(&empty).is_empty());
}

#[cfg(unix)]
#[test]
fn rebuild_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    let (dir, path) = archive_path();
    let mut archive = create(&path);
    let (run, _) = backup_folder(&mut archive, AccountId::new_random(), b"INBOX", 1, &[(1, b"m")]);
    archive.close().unwrap();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();

    // A journal that is a link is skipped, not read.
    let journal = path.join("journal").join(format!("{run}.jsonl"));
    let moved = outside.join("moved.jsonl");
    fs::rename(&journal, &moved).unwrap();
    symlink(&moved, &journal).unwrap();
    let report = rebuild_index(&path, &StepClock::new()).unwrap();
    assert_eq!(report.runs_replayed, 0);
    assert_eq!(report.skipped_journals.len(), 1);

    // A linked journal directory or scratch directory stops the rebuild.
    for entry in ["journal", ".tmp"] {
        let real = path.join(entry);
        let parked = outside.join(format!("parked-{}", entry.trim_start_matches('.')));
        fs::rename(&real, &parked).unwrap();
        symlink(&parked, &real).unwrap();
        let before = names(&parked);
        assert!(
            matches!(
                rebuild_index(&path, &StepClock::new()),
                Err(ArchiveError::UnsafePath { .. })
            ),
            "{entry}"
        );
        assert_eq!(names(&parked), before);
        fs::remove_file(&real).unwrap();
        fs::rename(&parked, &real).unwrap();
    }
}
