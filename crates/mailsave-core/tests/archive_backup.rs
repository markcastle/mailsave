//! Storing mail: occurrences, local UIDs, reruns, absence, epoch changes
//! and the bookkeeping of backup runs.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;

use common::*;
use mailsave_core::archive::{
    ArchiveError, ArchiveReader, ArchiveWriter, ArchivedAccount, DateOrigin, FinalRunStatus, Flags, FolderScanOutcome,
    FsArchiveReader, ObjectOrigin, Recorded, RunOutcome, RunStatus, ScanStatus, SourcePresence, SpecialUse,
    object_relative_path,
};
use mailsave_core::ids::{AccountId, FolderId, LocalUid, ObjectHash, RunId, SourceEpoch};

fn presence(archive: &impl ArchiveReader, folder: FolderId) -> Vec<(u32, SourcePresence)> {
    archive
        .messages(folder, None, 1000)
        .unwrap()
        .iter()
        .map(|m| (m.local_uid.get(), m.source_presence))
        .collect()
}

#[test]
fn message_bytes_are_stored_exactly_including_awkward_ones() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let (run, folder) = begin(&mut archive, AccountId::new_random(), b"INBOX", 1);
    let awkward: [&[u8]; 5] = [
        b"",
        b"no final newline",
        b"bare\nLF and bare\rCR and \r\n both",
        b"NUL \0 in the middle \0",
        b"\xff\xfe invalid UTF-8 \x80 and 8-bit header: caf\xe9\r\n\r\nbody",
    ];
    for (i, bytes) in awkward.iter().enumerate() {
        let object = archive.put_object(&mut &bytes[..]).unwrap();
        assert_eq!(object.hash(), ObjectHash::of(bytes));
        assert_eq!(object.byte_length(), bytes.len() as u64);
        assert_eq!(object.origin(), ObjectOrigin::Written);
        archive
            .record_occurrence(run, folder.id, &object, &occurrence(1, i as u32 + 1, &[]))
            .unwrap();
        // The file on disk is the message, byte for byte, at the path its
        // hash dictates: `sha256sum` of the file prints its own name.
        let on_disk = fs::read(path.join(object_relative_path(&object.hash()))).unwrap();
        assert_eq!(&on_disk, bytes);
        assert_eq!(&archive.read_object(&object.hash(), 1 << 20).unwrap(), bytes);
    }
    let stored = archive.messages(folder.id, None, 10).unwrap();
    assert_eq!(stored.len(), 5);
    assert_eq!(stored[4].byte_length, awkward[4].len() as u64);
    archive.close().unwrap();
}

#[test]
fn identical_bytes_twice_in_one_folder_are_two_occurrences_and_one_object() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let (run, folder) = begin(&mut archive, AccountId::new_random(), b"INBOX", 1);
    let bytes = b"Subject: same\r\n\r\nidentical";

    let first = archive.put_object(&mut &bytes[..]).unwrap();
    let a = archive
        .record_occurrence(run, folder.id, &first, &occurrence(1, 5, &["\\Seen"]))
        .unwrap();
    let second = archive.put_object(&mut &bytes[..]).unwrap();
    assert_eq!(second.origin(), ObjectOrigin::AlreadyStored);
    let b = archive
        .record_occurrence(run, folder.id, &second, &occurrence(1, 9, &[]))
        .unwrap();

    assert_eq!(
        a,
        Recorded::Stored {
            local_uid: LocalUid::new(1).unwrap()
        }
    );
    assert_eq!(
        b,
        Recorded::Stored {
            local_uid: LocalUid::new(2).unwrap()
        }
    );
    let messages = archive.messages(folder.id, None, 10).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].object_hash, messages[1].object_hash);
    assert_ne!(messages[0].id, messages[1].id);
    assert_eq!((messages[0].source.uid.get(), messages[1].source.uid.get()), (5, 9));
    // Each occurrence keeps its own metadata.
    assert!(messages[0].flags.contains("\\Seen"));
    assert!(messages[1].flags.is_empty());

    let report = archive.verify(&mut |_| {}).unwrap();
    assert_eq!((report.objects_checked, report.objects_intact), (1, 1));
    let scan = archive.finish_folder_scan(run, folder.id, completed(&[5, 9])).unwrap();
    assert_eq!(scan.counts.messages_stored, 2);
    assert_eq!(scan.counts.bytes_stored, 2 * bytes.len() as u64);
    archive.close().unwrap();
}

#[test]
fn identical_bytes_across_folders_and_accounts_stay_separate_occurrences() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let (anna, ben) = (AccountId::new_random(), AccountId::new_random());
    let bytes: &[u8] = b"the same newsletter";

    let (_, inbox) = backup_folder(&mut archive, anna, b"INBOX", 1, &[(1, bytes)]);
    let (_, sent) = backup_folder(&mut archive, anna, b"Sent", 4, &[(77, bytes)]);
    let run = archive
        .begin_run(mailsave_core::archive::NewRun {
            account: ArchivedAccount::new(ben, "Ben", "mail.example.com", 993, "ben").unwrap(),
            ..new_run(ben)
        })
        .unwrap();
    // Ben has a folder with the same wire name as Anna's.
    let ben_inbox = archive.ensure_folder(run, &new_folder(b"INBOX")).unwrap();
    archive
        .begin_folder_scan(run, ben_inbox.id, SourceEpoch::new(1))
        .unwrap();
    store(&mut archive, run, ben_inbox.id, bytes, 1, 1);
    archive.finish_folder_scan(run, ben_inbox.id, completed(&[1])).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();

    assert_ne!(inbox.id, ben_inbox.id);
    for folder in [inbox.id, sent.id, ben_inbox.id] {
        let messages = archive.messages(folder, None, 10).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].local_uid.get(), 1);
        assert_eq!(messages[0].object_hash, ObjectHash::of(bytes));
    }
    assert_eq!(archive.verify(&mut |_| {}).unwrap().objects_checked, 1);
    assert_eq!(archive.accounts().unwrap().len(), 2);
    assert_eq!(archive.folders(anna).unwrap().len(), 2);
    assert_eq!(archive.folders(ben).unwrap().len(), 1);
    assert_eq!(
        archive
            .accounts()
            .unwrap()
            .iter()
            .filter(|a| a.label() == "Ben")
            .count(),
        1
    );
    archive.close().unwrap();
}

#[test]
fn folders_are_identified_by_raw_wire_bytes_and_metadata_is_refreshed() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();
    let run = archive.begin_run(new_run(account)).unwrap();

    // An 8-bit name that is neither UTF-8 nor modified UTF-7 (LG-6).
    let raw: &[u8] = b"Entw\xfcrfe";
    let created = archive.ensure_folder(run, &new_folder(raw)).unwrap();
    assert_eq!(created.wire_name.as_bytes(), raw);
    assert_eq!(created.display_name, "Entw\u{fffd}rfe");
    assert_eq!(created.next_local_uid, Some(LocalUid::FIRST));
    assert_eq!(created.account_id, account);
    assert_eq!(created.delimiter, Some('/'));

    // Asking again with the same metadata changes nothing.
    let same = archive.ensure_folder(run, &new_folder(raw)).unwrap();
    assert_eq!(same, created);

    // New observed metadata replaces the old; identity and UIDVALIDITY stay.
    let mut changed = new_folder(raw);
    changed.display_name = "Entwürfe".to_owned();
    changed.delimiter = None;
    changed.attributes = Flags::new(["\\Drafts", "\\HasNoChildren"]).unwrap();
    changed.special_use = Some(SpecialUse::Drafts);
    let updated = archive.ensure_folder(run, &changed).unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.local_uidvalidity, created.local_uidvalidity);
    assert_eq!(updated.created_at, created.created_at);
    assert_eq!(updated.display_name, "Entwürfe");
    assert_eq!(updated.delimiter, None);
    assert_eq!(updated.special_use, Some(SpecialUse::Drafts));
    assert!(updated.attributes.contains("\\Drafts"));

    let wire = mailsave_core::archive::FolderWireName::new(raw.to_vec()).unwrap();
    assert_eq!(
        archive.folder_by_wire_name(account, &wire).unwrap().unwrap().id,
        created.id
    );
    // Wire names are case-sensitive bytes; a different spelling is a different folder.
    let other = mailsave_core::archive::FolderWireName::new(b"entw\xfcrfe".to_vec()).unwrap();
    assert_eq!(archive.folder_by_wire_name(account, &other).unwrap(), None);
    assert_eq!(archive.folder(FolderId::new(999).unwrap()).unwrap(), None);

    let mut invalid = new_folder(b"x");
    invalid.display_name = String::new();
    assert!(matches!(
        archive.ensure_folder(run, &invalid),
        Err(ArchiveError::InvalidValue { .. })
    ));
    archive.close().unwrap();
}

#[test]
fn a_rerun_adds_only_what_is_new_and_refreshes_flags() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();
    let (first_run, folder) = backup_folder(&mut archive, account, b"INBOX", 3, &[(1, b"one"), (2, b"two")]);
    assert_eq!(
        archive.known_source_uids(folder.id, SourceEpoch::new(3)).unwrap(),
        uids(&[1, 2])
    );
    assert!(
        archive
            .known_source_uids(folder.id, SourceEpoch::new(4))
            .unwrap()
            .is_empty()
    );

    let (run, folder) = begin(&mut archive, account, b"INBOX", 3);
    // Offering a known occurrence again stores nothing new...
    let object = archive.put_object(&mut &b"one"[..]).unwrap();
    assert_eq!(object.origin(), ObjectOrigin::AlreadyStored);
    let again = archive
        .record_occurrence(run, folder.id, &object, &occurrence(3, 1, &["\\Seen"]))
        .unwrap();
    assert_eq!(
        again,
        Recorded::AlreadyPresent {
            local_uid: LocalUid::new(1).unwrap()
        }
    );
    assert_eq!(again.local_uid().get(), 1);
    // ...but its flags follow the source.
    assert!(
        archive
            .message(folder.id, LocalUid::new(1).unwrap())
            .unwrap()
            .unwrap()
            .flags
            .contains("\\Seen")
    );

    // The cheaper path for a known message: flags only, no bytes.
    let flagged = Flags::new(["\\Flagged"]).unwrap();
    assert!(archive.update_flags(run, folder.id, source(3, 2), &flagged).unwrap());
    assert!(!archive.update_flags(run, folder.id, source(3, 2), &flagged).unwrap());
    assert_eq!(
        archive
            .message_by_source(folder.id, source(3, 2))
            .unwrap()
            .unwrap()
            .flags,
        flagged
    );
    assert!(matches!(
        archive.update_flags(run, folder.id, source(3, 99), &flagged),
        Err(ArchiveError::InvalidValue { .. })
    ));

    let new = store(&mut archive, run, folder.id, b"three", 3, 3);
    assert_eq!(
        new,
        Recorded::Stored {
            local_uid: LocalUid::new(3).unwrap()
        }
    );
    let scan = archive
        .finish_folder_scan(run, folder.id, completed(&[1, 2, 3]))
        .unwrap();
    assert_eq!(scan.counts.messages_stored, 1);
    assert_eq!(scan.counts.messages_present, 3);
    assert_eq!(
        (
            scan.uid_count,
            scan.lowest_uid.unwrap().get(),
            scan.highest_uid.unwrap().get()
        ),
        (3, 1, 3)
    );
    let finished = archive.finish_run(run, ok_outcome()).unwrap();
    assert_eq!(finished.status, RunStatus::Completed);
    assert_eq!(finished.sequence, 2);
    assert_eq!(finished.counts.messages_stored, 1);
    assert_eq!(
        archive.runs().unwrap().iter().map(|r| r.id).collect::<Vec<_>>(),
        [first_run, run]
    );

    // first_seen_at is when it was stored; last_seen_at moves with completed scans.
    let one = archive.message(folder.id, LocalUid::new(1).unwrap()).unwrap().unwrap();
    assert!(one.last_seen_at > one.first_seen_at);
    assert_eq!(one.internal_date.origin, DateOrigin::Server);
    assert_eq!(one.message_id_hint.as_deref(), Some("<1@example.com>"));
    archive.close().unwrap();
}

#[test]
fn only_a_completed_scan_marks_messages_absent_and_bytes_are_kept() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();
    let (_, folder) = backup_folder(
        &mut archive,
        account,
        b"INBOX",
        1,
        &[(1, b"one"), (2, b"two"), (3, b"three")],
    );
    let all_present = vec![
        (1, SourcePresence::Present),
        (2, SourcePresence::Present),
        (3, SourcePresence::Present),
    ];
    assert_eq!(presence(&archive, folder.id), all_present);

    // A scan that fails part-way reports no UID list and marks nothing.
    let (run, _) = begin(&mut archive, account, b"INBOX", 1);
    let failed = archive
        .finish_folder_scan(
            run,
            folder.id,
            FolderScanOutcome::Failed {
                error: "connection reset".to_owned(),
            },
        )
        .unwrap();
    assert_eq!(failed.status, ScanStatus::Failed);
    assert_eq!(failed.error.as_deref(), Some("connection reset"));
    assert_eq!(failed.counts.messages_absent, 0);
    let run_record = archive.finish_run(run, ok_outcome()).unwrap();
    assert_eq!(run_record.status, RunStatus::CompletedWithWarnings);
    assert!(!run_record.inventory_complete);
    assert_eq!(presence(&archive, folder.id), all_present);

    // A scan that is never finished marks nothing either.
    let (run, _) = begin(&mut archive, account, b"INBOX", 1);
    let cancelled = archive
        .finish_run(
            run,
            RunOutcome {
                status: FinalRunStatus::Cancelled,
                inventory_complete: false,
                warnings: vec![],
            },
        )
        .unwrap();
    assert_eq!(cancelled.status, RunStatus::Cancelled);
    assert_eq!(archive.run_folders(run).unwrap()[0].status, ScanStatus::Interrupted);
    assert_eq!(presence(&archive, folder.id), all_present);

    // A completed scan that no longer lists UID 2 marks exactly that one.
    let (run, _) = begin(&mut archive, account, b"INBOX", 1);
    let scan = archive.finish_folder_scan(run, folder.id, completed(&[1, 3])).unwrap();
    assert_eq!((scan.counts.messages_present, scan.counts.messages_absent), (2, 1));
    archive.finish_run(run, ok_outcome()).unwrap();
    assert_eq!(
        presence(&archive, folder.id),
        [
            (1, SourcePresence::Present),
            (2, SourcePresence::Absent),
            (3, SourcePresence::Present)
        ]
    );
    // The vanished message is still fully there (RR-3).
    let gone = archive.message(folder.id, LocalUid::new(2).unwrap()).unwrap().unwrap();
    assert_eq!(archive.read_object(&gone.object_hash, 100).unwrap(), b"two");
    let present = archive.message(folder.id, LocalUid::new(1).unwrap()).unwrap().unwrap();
    assert!(present.last_seen_at > gone.last_seen_at);

    // A failed scan changes nothing about any message: it neither marks
    // messages absent nor confirms them present.
    let (run, _) = begin(&mut archive, account, b"INBOX", 1);
    archive
        .finish_folder_scan(
            run,
            folder.id,
            FolderScanOutcome::Failed {
                error: "BYE".to_owned(),
            },
        )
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
    assert_eq!(
        archive.message(folder.id, LocalUid::new(2).unwrap()).unwrap().unwrap(),
        gone
    );
    assert_eq!(
        archive.message(folder.id, LocalUid::new(1).unwrap()).unwrap().unwrap(),
        present
    );

    // If a later listing shows the UID again, it is present again.
    let (run, _) = begin(&mut archive, account, b"INBOX", 1);
    archive
        .finish_folder_scan(run, folder.id, completed(&[1, 2, 3]))
        .unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();
    assert_eq!(presence(&archive, folder.id), all_present);

    // An empty folder is a valid completed scan: everything is absent.
    let (run, _) = begin(&mut archive, account, b"INBOX", 1);
    let scan = archive.finish_folder_scan(run, folder.id, completed(&[])).unwrap();
    assert_eq!((scan.uid_count, scan.lowest_uid, scan.highest_uid), (0, None, None));
    assert_eq!(scan.counts.messages_absent, 3);
    archive.finish_run(run, ok_outcome()).unwrap();
    assert_eq!(archive.messages(folder.id, None, 10).unwrap().len(), 3);
    assert!(archive.verify(&mut |_| {}).unwrap().is_clean());
    archive.close().unwrap();
}

#[test]
fn an_epoch_change_rebinds_by_content_and_does_not_mark_everything_deleted() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();
    // Two identical messages (a and its twin), plus b and c.
    let (_, folder) = backup_folder(
        &mut archive,
        account,
        b"INBOX",
        100,
        &[(1, b"a"), (2, b"a"), (3, b"b"), (4, b"c")],
    );

    // The server renumbers everything: new UIDVALIDITY, new UIDs. "c" is gone,
    // "d" is new, and only one of the identical pair is offered so far.
    let (run, _) = begin(&mut archive, account, b"INBOX", 200);
    assert!(
        archive
            .known_source_uids(folder.id, SourceEpoch::new(200))
            .unwrap()
            .is_empty()
    );
    let b = store(&mut archive, run, folder.id, b"b", 200, 11);
    let a1 = store(&mut archive, run, folder.id, b"a", 200, 12);
    assert_eq!(
        b,
        Recorded::Rebound {
            local_uid: LocalUid::new(3).unwrap()
        }
    );
    assert_eq!(
        a1,
        Recorded::Rebound {
            local_uid: LocalUid::new(1).unwrap()
        }
    );

    // Mid-scan, nothing has been marked absent: a crash here loses nothing.
    assert!(
        presence(&archive, folder.id)
            .iter()
            .all(|(_, p)| *p == SourcePresence::Present)
    );

    let a2 = store(&mut archive, run, folder.id, b"a", 200, 13);
    // One to one: the second identical message takes the second occurrence.
    assert_eq!(
        a2,
        Recorded::Rebound {
            local_uid: LocalUid::new(2).unwrap()
        }
    );
    // A third identical message has no old occurrence left to take.
    let a3 = store(&mut archive, run, folder.id, b"a", 200, 14);
    assert_eq!(
        a3,
        Recorded::Stored {
            local_uid: LocalUid::new(5).unwrap()
        }
    );
    let d = store(&mut archive, run, folder.id, b"d", 200, 15);
    assert_eq!(
        d,
        Recorded::Stored {
            local_uid: LocalUid::new(6).unwrap()
        }
    );

    let scan = archive
        .finish_folder_scan(run, folder.id, completed(&[11, 12, 13, 14, 15]))
        .unwrap();
    assert_eq!(scan.captured_epoch, SourceEpoch::new(200));
    assert_eq!(scan.counts.messages_stored, 2);
    assert_eq!((scan.counts.messages_present, scan.counts.messages_absent), (5, 1));
    archive.finish_run(run, ok_outcome()).unwrap();

    // Only "c", which the new epoch really lacks, is absent.
    assert_eq!(
        presence(&archive, folder.id),
        [
            (1, SourcePresence::Present),
            (2, SourcePresence::Present),
            (3, SourcePresence::Present),
            (4, SourcePresence::Absent),
            (5, SourcePresence::Present),
            (6, SourcePresence::Present),
        ]
    );
    let rebound = archive.message(folder.id, LocalUid::new(3).unwrap()).unwrap().unwrap();
    assert_eq!(rebound.source, source(200, 11));
    assert_eq!(archive.read_object(&rebound.object_hash, 10).unwrap(), b"b");
    // Both the old and the new source identity lead to the same occurrence.
    assert_eq!(
        archive
            .message_by_source(folder.id, source(100, 3))
            .unwrap()
            .unwrap()
            .id,
        rebound.id
    );
    assert_eq!(
        archive
            .message_by_source(folder.id, source(200, 11))
            .unwrap()
            .unwrap()
            .id,
        rebound.id
    );
    assert_eq!(
        archive.known_source_uids(folder.id, SourceEpoch::new(200)).unwrap(),
        uids(&[11, 12, 13, 14, 15])
    );
    archive.close().unwrap();
}

#[test]
fn a_uid_number_reused_under_a_new_epoch_does_not_keep_an_old_message_present() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();
    let (_, folder) = backup_folder(&mut archive, account, b"INBOX", 1, &[(1, b"a"), (2, b"b")]);

    // New epoch. The server happens to use UIDs 1 and 2 again, for other
    // content: UID 1 is a new message and UID 2 is what used to be UID 1.
    // "b" is gone, although the number 2 is still listed.
    let (run, _) = begin(&mut archive, account, b"INBOX", 2);
    assert_eq!(
        store(&mut archive, run, folder.id, b"z", 2, 1),
        Recorded::Stored {
            local_uid: LocalUid::new(3).unwrap()
        }
    );
    assert_eq!(
        store(&mut archive, run, folder.id, b"a", 2, 2),
        Recorded::Rebound {
            local_uid: LocalUid::new(1).unwrap()
        }
    );
    archive.finish_folder_scan(run, folder.id, completed(&[1, 2])).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();

    assert_eq!(
        presence(&archive, folder.id),
        [
            (1, SourcePresence::Present),
            (2, SourcePresence::Absent),
            (3, SourcePresence::Present)
        ]
    );
    // The old identity (epoch 1, UID 2) still leads to "b", and the new
    // identity with the same number leads to "a".
    let old = archive.message_by_source(folder.id, source(1, 2)).unwrap().unwrap();
    assert_eq!(archive.read_object(&old.object_hash, 10).unwrap(), b"b");
    let new = archive.message_by_source(folder.id, source(2, 2)).unwrap().unwrap();
    assert_eq!(archive.read_object(&new.object_hash, 10).unwrap(), b"a");
    archive.close().unwrap();
}

#[test]
fn an_epoch_change_followed_by_a_failed_scan_marks_nothing() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();
    let (_, folder) = backup_folder(&mut archive, account, b"INBOX", 1, &[(1, b"a"), (2, b"b")]);

    let (run, _) = begin(&mut archive, account, b"INBOX", 2);
    store(&mut archive, run, folder.id, b"a", 2, 50);
    archive
        .finish_folder_scan(
            run,
            folder.id,
            FolderScanOutcome::Failed {
                error: "timed out".to_owned(),
            },
        )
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
    assert!(
        presence(&archive, folder.id)
            .iter()
            .all(|(_, p)| *p == SourcePresence::Present)
    );
    assert_eq!(archive.messages(folder.id, None, 10).unwrap().len(), 2);
    archive.close().unwrap();
}

#[test]
fn local_uids_are_never_reused_and_exhaustion_is_an_error_not_a_wrap() {
    let (_dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut archive = create(&path);
    let (_, folder) = backup_folder(&mut archive, account, b"INBOX", 1, &[(1, b"first")]);
    archive.close().unwrap();

    // Jump the folder's counter to the last possible UID. Getting there by
    // storing four billion messages is not practical in a test.
    let raw = rusqlite::Connection::open(path.join("index.sqlite")).unwrap();
    raw.execute("UPDATE folders SET next_local_uid = 4294967295", [])
        .unwrap();
    drop(raw);

    let mut archive = open(&path);
    let (run, _) = begin(&mut archive, account, b"INBOX", 1);
    let last = store(&mut archive, run, folder.id, b"last", 1, 2);
    assert_eq!(
        last,
        Recorded::Stored {
            local_uid: LocalUid::MAX
        }
    );
    assert_eq!(archive.folder(folder.id).unwrap().unwrap().next_local_uid, None);

    let object = archive.put_object(&mut &b"one too many"[..]).unwrap();
    let error = archive
        .record_occurrence(run, folder.id, &object, &occurrence(1, 3, &[]))
        .unwrap_err();
    assert!(matches!(error, ArchiveError::LocalUidsExhausted { .. }));
    assert!(error.to_string().contains("INBOX"));

    // Nothing wrapped, nothing was overwritten, and the folder still works
    // for everything that does not need a new UID.
    let uids: Vec<u32> = archive
        .messages(folder.id, None, 10)
        .unwrap()
        .iter()
        .map(|m| m.local_uid.get())
        .collect();
    assert_eq!(uids, [1, u32::MAX]);
    assert_eq!(archive.read_object(&ObjectHash::of(b"first"), 10).unwrap(), b"first");
    assert_eq!(archive.messages(folder.id, Some(LocalUid::MAX), 10).unwrap().len(), 0);
    archive.finish_folder_scan(run, folder.id, completed(&[1, 2])).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();
    archive.close().unwrap();

    // The state survives a reopen.
    let reader = FsArchiveReader::open(&path).unwrap();
    assert_eq!(reader.folder(folder.id).unwrap().unwrap().next_local_uid, None);
}

#[test]
fn messages_are_paged_in_local_uid_order() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let messages: Vec<(u32, Vec<u8>)> = (1..=25).map(|i| (i * 3, format!("message {i}").into_bytes())).collect();
    let borrowed: Vec<(u32, &[u8])> = messages.iter().map(|(uid, bytes)| (*uid, bytes.as_slice())).collect();
    let (_, folder) = backup_folder(&mut archive, AccountId::new_random(), b"INBOX", 1, &borrowed);

    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let page = archive.messages(folder.id, after, 10).unwrap();
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 10);
        after = page.last().map(|m| m.local_uid);
        seen.extend(page.iter().map(|m| m.local_uid.get()));
    }
    assert_eq!(seen, (1..=25).collect::<Vec<u32>>());
    assert_eq!(archive.message(folder.id, LocalUid::new(26).unwrap()).unwrap(), None);
    assert!(
        archive
            .messages(FolderId::new(42).unwrap(), None, 10)
            .unwrap()
            .is_empty()
    );
    archive.close().unwrap();
}

#[test]
fn the_archive_records_what_happened_not_what_the_caller_claims() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();

    // Warnings turn "completed" into "completed with warnings".
    let run = archive.begin_run(new_run(account)).unwrap();
    let outcome = RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: true,
        warnings: vec!["slow".to_owned()],
    };
    let record = archive.finish_run(run, outcome).unwrap();
    assert_eq!(record.status, RunStatus::CompletedWithWarnings);
    assert_eq!(record.warnings, ["slow"]);
    assert!(record.inventory_complete);
    assert!(record.finished_at.is_some());

    // A message the source listed but that could not be stored does too.
    let (run, folder) = begin(&mut archive, account, b"INBOX", 1);
    store(&mut archive, run, folder.id, b"ok", 1, 1);
    let scan = archive
        .finish_folder_scan(
            run,
            folder.id,
            FolderScanOutcome::Completed {
                present: uids(&[1, 2]),
                messages_failed: 1,
            },
        )
        .unwrap();
    assert_eq!(scan.status, ScanStatus::Completed);
    assert_eq!(scan.counts.messages_failed, 1);
    let record = archive.finish_run(run, ok_outcome()).unwrap();
    assert_eq!(record.status, RunStatus::CompletedWithWarnings);
    // The folder's inventory itself was complete.
    assert!(record.inventory_complete);
    assert_eq!(record.counts.messages_failed, 1);

    // The caller saying the inventory was incomplete is always believed.
    let run = archive.begin_run(new_run(account)).unwrap();
    let outcome = RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: false,
        warnings: vec![],
    };
    let record = archive.finish_run(run, outcome).unwrap();
    assert_eq!(record.status, RunStatus::CompletedWithWarnings);
    assert!(!record.inventory_complete);

    let run = archive.begin_run(new_run(account)).unwrap();
    let outcome = RunOutcome {
        status: FinalRunStatus::Failed,
        inventory_complete: true,
        warnings: vec![],
    };
    assert_eq!(archive.finish_run(run, outcome).unwrap().status, RunStatus::Failed);

    // Oversized or empty warnings are rejected, not shortened, and the run stays open.
    let run = archive.begin_run(new_run(account)).unwrap();
    let outcome = RunOutcome {
        status: FinalRunStatus::Completed,
        inventory_complete: true,
        warnings: vec![String::new()],
    };
    assert!(matches!(
        archive.finish_run(run, outcome),
        Err(ArchiveError::InvalidValue { .. })
    ));
    assert_eq!(archive.active_run(), Some(run));
    archive.finish_run(run, ok_outcome()).unwrap();
    assert_eq!(archive.runs().unwrap().len(), 5);
    archive.close().unwrap();
}

#[test]
fn the_write_protocol_is_enforced() {
    let (dir, path) = archive_path();
    let mut archive = create(&path);
    let account = AccountId::new_random();
    let stranger = RunId::new_random();
    let object = archive.put_object(&mut &b"m"[..]).unwrap();

    // Nothing can be recorded without an open run.
    assert!(matches!(
        archive.ensure_folder(stranger, &new_folder(b"INBOX")),
        Err(ArchiveError::NoActiveRun)
    ));
    assert!(matches!(
        archive.finish_run(stranger, ok_outcome()),
        Err(ArchiveError::NoActiveRun)
    ));

    let run = archive.begin_run(new_run(account)).unwrap();
    assert!(
        matches!(archive.begin_run(new_run(account)), Err(ArchiveError::RunAlreadyActive { active }) if active == run)
    );
    assert!(matches!(
        archive.ensure_folder(stranger, &new_folder(b"INBOX")),
        Err(ArchiveError::WrongRun { given, active }) if given == stranger && active == run
    ));

    let folder = archive.ensure_folder(run, &new_folder(b"INBOX")).unwrap();
    let nowhere = FolderId::new(999).unwrap();
    assert!(matches!(
        archive.begin_folder_scan(run, nowhere, SourceEpoch::new(1)),
        Err(ArchiveError::UnknownFolder { folder }) if folder == nowhere
    ));

    // A message cannot be recorded before the folder's scan has begun.
    let message = occurrence(1, 1, &[]);
    assert!(matches!(
        archive.record_occurrence(run, folder.id, &object, &message),
        Err(ArchiveError::ScanNotActive { .. })
    ));
    assert!(matches!(
        archive.finish_folder_scan(run, folder.id, completed(&[])),
        Err(ArchiveError::ScanNotActive { .. })
    ));
    assert!(matches!(
        archive.update_flags(run, folder.id, source(1, 1), &Flags::empty()),
        Err(ArchiveError::ScanNotActive { .. })
    ));

    archive.begin_folder_scan(run, folder.id, SourceEpoch::new(1)).unwrap();
    assert!(matches!(
        archive.begin_folder_scan(run, folder.id, SourceEpoch::new(1)),
        Err(ArchiveError::ScanAlreadyRecorded { .. })
    ));

    // A message from another epoch than the scan captured is refused.
    assert!(matches!(
        archive.record_occurrence(run, folder.id, &object, &occurrence(2, 1, &[])),
        Err(ArchiveError::EpochMismatch { .. })
    ));
    assert!(matches!(
        archive.update_flags(run, folder.id, source(2, 1), &Flags::empty()),
        Err(ArchiveError::EpochMismatch { .. })
    ));

    archive.record_occurrence(run, folder.id, &object, &message).unwrap();
    // The same source identity with different bytes: the archived copy wins.
    let other = archive.put_object(&mut &b"different"[..]).unwrap();
    let conflict = archive.record_occurrence(run, folder.id, &other, &message).unwrap_err();
    assert!(matches!(conflict, ArchiveError::SourceIdentityConflict { .. }));
    assert!(conflict.to_string().contains("was kept"));
    assert_eq!(archive.messages(folder.id, None, 10).unwrap().len(), 1);

    // Oversized hint: rejected, not truncated.
    let mut long_hint = occurrence(1, 2, &[]);
    long_hint.message_id_hint = Some("x".repeat(5000));
    assert!(matches!(
        archive.record_occurrence(run, folder.id, &other, &long_hint),
        Err(ArchiveError::InvalidValue { .. })
    ));

    // A scan error text must say something and fit.
    for error in [String::new(), "e".repeat(3000)] {
        assert!(matches!(
            archive.finish_folder_scan(run, folder.id, FolderScanOutcome::Failed { error }),
            Err(ArchiveError::InvalidValue { .. })
        ));
    }

    // A folder of another account cannot be used in this run.
    archive.finish_run(run, ok_outcome()).unwrap();
    let other_account = AccountId::new_random();
    let run2 = archive.begin_run(new_run(other_account)).unwrap();
    assert!(matches!(
        archive.begin_folder_scan(run2, folder.id, SourceEpoch::new(1)),
        Err(ArchiveError::UnknownFolder { .. })
    ));
    // After a scan has ended, nothing more can be recorded in it.
    let folder2 = archive.ensure_folder(run2, &new_folder(b"INBOX")).unwrap();
    archive
        .begin_folder_scan(run2, folder2.id, SourceEpoch::new(1))
        .unwrap();
    archive.finish_folder_scan(run2, folder2.id, completed(&[])).unwrap();
    assert!(matches!(
        archive.record_occurrence(run2, folder2.id, &object, &message),
        Err(ArchiveError::ScanNotActive { .. })
    ));

    // A proof of storage from a different archive is not accepted here.
    let other_path = dir.path().join("Other.mailarc");
    let mut other_archive = create(&other_path);
    let foreign = other_archive
        .put_object(&mut &b"only in the other archive"[..])
        .unwrap();
    other_archive.close().unwrap();
    let folder3 = archive.ensure_folder(run2, &new_folder(b"Sent")).unwrap();
    archive
        .begin_folder_scan(run2, folder3.id, SourceEpoch::new(1))
        .unwrap();
    assert!(matches!(
        archive.record_occurrence(run2, folder3.id, &foreign, &message),
        Err(ArchiveError::ObjectMissing { .. })
    ));
    assert!(archive.messages(folder3.id, None, 10).unwrap().is_empty());
    archive.close().unwrap();
}

#[test]
fn nothing_in_an_archive_names_the_product() {
    // Specification N-2: a rename of the app must never touch saved data.
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let (run, folder) = begin(&mut archive, AccountId::new_random(), b"INBOX", 1);
    store(&mut archive, run, folder.id, b"hello", 1, 1);
    archive
        .update_flags(run, folder.id, source(1, 1), &Flags::new(["\\Seen"]).unwrap())
        .unwrap();
    archive.finish_folder_scan(run, folder.id, completed(&[1])).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();
    archive.close().unwrap();

    let needle = mailsave_core::PRODUCT_NAME.to_lowercase();
    let mut checked = 0;
    let mut pending = vec![path.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            assert!(!entry.file_name().to_string_lossy().to_lowercase().contains(&needle));
            if entry.file_type().unwrap().is_dir() {
                pending.push(entry.path());
            } else {
                let content = String::from_utf8_lossy(&fs::read(entry.path()).unwrap()).to_lowercase();
                assert!(
                    !content.contains(&needle),
                    "{} names the product",
                    entry.path().display()
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 5);

    // The journal is plain text with one JSON object per line.
    let journal = fs::read_to_string(path.join("journal").join(format!("{run}.jsonl"))).unwrap();
    let kinds: Vec<String> = journal
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "run_begin",
            "folder",
            "scan_begin",
            "message",
            "flags",
            "scan_end",
            "run_end"
        ]
    );
    assert!(journal.contains(&format!("\"object_hash\":\"{}\"", ObjectHash::of(b"hello"))));
    assert!(journal.contains("\"wire_name_hex\":\"494e424f58\""));
}
