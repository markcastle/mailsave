//! Verification and EML export (specification AF-10, SE-5, acceptance test A23).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;

use common::*;
use mailsave_core::archive::{
    ArchiveError, ArchiveReader, ArchiveWriter, FsArchiveReader, ObjectOrigin, ObjectProblem, VerifyProgress,
    eml_file_stem, object_relative_path,
};
use mailsave_core::ids::{AccountId, LocalUid, ObjectHash};

#[test]
fn a_healthy_archive_verifies_clean_and_reports_real_progress() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let (_, folder) = backup_folder(
        &mut archive,
        AccountId::new_random(),
        b"INBOX",
        1,
        &[(1, b"a"), (2, b"b"), (3, b"a")],
    );

    let mut progress = Vec::new();
    let report = archive.verify(&mut |p| progress.push(p)).unwrap();
    assert!(report.is_clean());
    assert_eq!((report.objects_checked, report.objects_intact), (2, 2));
    assert!(report.problems.is_empty() && report.orphans.is_empty() && report.foreign_files.is_empty());
    assert_eq!(report.affected_messages(), 0);
    assert_eq!(
        progress,
        [
            VerifyProgress {
                objects_checked: 1,
                objects_total: 2
            },
            VerifyProgress {
                objects_checked: 2,
                objects_total: 2
            }
        ]
    );
    assert_eq!(archive.messages(folder.id, None, 10).unwrap().len(), 3);
    archive.close().unwrap();

    // An empty archive is clean too.
    let (_dir, empty) = archive_path();
    let archive = create(&empty);
    assert!(
        archive
            .verify(&mut |_| panic!("no objects, no progress"))
            .unwrap()
            .is_clean()
    );
}

#[test]
fn corrupt_missing_and_orphan_objects_are_reported_distinctly() {
    // Acceptance test A23: corrupt one archived .eml, remove another.
    let (dir, path) = archive_path();
    let mut archive = create(&path);
    let (_, folder) = backup_folder(
        &mut archive,
        AccountId::new_random(),
        b"INBOX",
        1,
        &[
            (1, b"stays intact"),
            (2, b"will be corrupted"),
            (3, b"will be removed"),
            (4, b"will be corrupted"),
        ],
    );
    // An orphan: bytes stored, but the write stopped before the index knew.
    let orphan = archive.put_object(&mut &b"never recorded"[..]).unwrap();
    assert_eq!(orphan.origin(), ObjectOrigin::Written);
    archive.close().unwrap();

    let corrupt = ObjectHash::of(b"will be corrupted");
    let missing = ObjectHash::of(b"will be removed");
    let corrupt_path = path.join(object_relative_path(&corrupt));
    // Same length, one byte flipped: only the hash can tell.
    fs::write(&corrupt_path, b"will be corrupteD").unwrap();
    fs::remove_file(path.join(object_relative_path(&missing))).unwrap();
    fs::write(path.join("objects").join("Thumbs.db"), b"junk").unwrap();
    let damaged_bytes = fs::read(&corrupt_path).unwrap();

    let reader = FsArchiveReader::open(&path).unwrap();
    let report = reader.verify(&mut |_| {}).unwrap();
    assert!(!report.is_clean());
    assert_eq!((report.objects_checked, report.objects_intact), (3, 1));
    assert_eq!(report.missing().collect::<Vec<_>>(), [missing]);
    assert_eq!(report.corrupt().collect::<Vec<_>>(), [corrupt]);
    assert_eq!(report.orphans, [orphan.hash()]);
    assert_eq!(report.foreign_files, ["objects/Thumbs.db"]);
    assert!(report.index_problems.is_empty());
    // Two occurrences share the corrupt object, one has the missing one.
    assert_eq!(report.affected_messages(), 3);
    let corrupt_finding = report.problems.iter().find(|f| f.hash == corrupt).unwrap();
    assert_eq!(corrupt_finding.referencing_messages, 2);
    assert!(matches!(&corrupt_finding.problem, ObjectProblem::Corrupt { detail } if detail.contains("hash to")));

    // Reading either never succeeds, so a restore cannot report success for them.
    assert!(matches!(
        reader.read_object(&corrupt, 1000),
        Err(ArchiveError::ObjectCorrupt { .. })
    ));
    assert!(matches!(
        reader.read_object(&missing, 1000),
        Err(ArchiveError::ObjectMissing { .. })
    ));
    assert_eq!(
        reader.read_object(&ObjectHash::of(b"stays intact"), 1000).unwrap(),
        b"stays intact"
    );

    // Export writes only the intact message and leaves no partial files.
    let export_dir = dir.path().join("export");
    fs::create_dir(&export_dir).unwrap();
    let messages = reader.messages(folder.id, None, 10).unwrap();
    let exported = reader.export_eml(&messages, &export_dir).unwrap();
    assert_eq!(exported.exported.len(), 1);
    assert_eq!(exported.failed.len(), 3);
    assert_eq!(
        exported
            .failed
            .iter()
            .filter(|f| matches!(f.error, ArchiveError::ObjectCorrupt { .. }))
            .count(),
        2
    );
    assert_eq!(
        exported
            .failed
            .iter()
            .filter(|f| matches!(f.error, ArchiveError::ObjectMissing { .. }))
            .count(),
        1
    );
    assert_eq!(exported.failed[0].local_uid, LocalUid::new(2).unwrap());
    assert_eq!(exported.failed[0].folder_id, folder.id);
    assert_eq!(exported.failed[0].object_hash, corrupt);
    assert_eq!(names(&export_dir).len(), 1);
    assert_eq!(fs::read(&exported.exported[0].path).unwrap(), b"stays intact");
    reader.close().unwrap();

    // Verification and failed reads repaired, moved and deleted nothing.
    assert_eq!(fs::read(&corrupt_path).unwrap(), damaged_bytes);
    assert!(path.join("objects").join("Thumbs.db").exists());
    assert!(path.join(object_relative_path(&orphan.hash())).exists());
}

#[test]
fn storing_a_message_again_never_silently_replaces_a_damaged_copy() {
    let (_dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut archive = create(&path);
    backup_folder(&mut archive, account, b"INBOX", 1, &[(1, b"original bytes")]);
    let hash = ObjectHash::of(b"original bytes");
    let object_path = path.join(object_relative_path(&hash));
    fs::write(&object_path, b"bit rot").unwrap();

    let error = archive.put_object(&mut &b"original bytes"[..]).unwrap_err();
    assert!(matches!(error, ArchiveError::ObjectCorrupt { .. }));
    assert!(error.to_string().contains("left untouched"));
    assert_eq!(fs::read(&object_path).unwrap(), b"bit rot");
    assert!(names(&path.join(".tmp")).is_empty());
    archive.close().unwrap();
}

#[test]
fn an_orphan_is_adopted_when_the_same_message_is_stored_again() {
    let (_dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut archive = create(&path);
    let (run, folder) = begin(&mut archive, account, b"INBOX", 1);
    // Bytes durable, then the process stops before the index transaction.
    archive.put_object(&mut &b"interrupted"[..]).unwrap();
    drop(archive);

    let mut archive = open(&path);
    assert_eq!(
        archive.verify(&mut |_| {}).unwrap().orphans,
        [ObjectHash::of(b"interrupted")]
    );
    assert!(archive.messages(folder.id, None, 10).unwrap().is_empty());
    assert_eq!(archive.runs().unwrap()[0].id, run);

    // The retry finds the file, checks it, and uses it.
    let (run, folder) = begin(&mut archive, account, b"INBOX", 1);
    let object = archive.put_object(&mut &b"interrupted"[..]).unwrap();
    assert_eq!(object.origin(), ObjectOrigin::AdoptedOrphan);
    archive
        .record_occurrence(run, folder.id, &object, &occurrence(1, 1, &[]))
        .unwrap();
    archive.finish_folder_scan(run, folder.id, completed(&[1])).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();

    let report = archive.verify(&mut |_| {}).unwrap();
    assert!(report.is_clean() && report.orphans.is_empty());
    assert_eq!(archive.messages(folder.id, None, 10).unwrap().len(), 1);
    // Exactly one copy of the bytes exists.
    let shard = path.join(object_relative_path(&object.hash()));
    assert_eq!(names(shard.parent().unwrap()).len(), 1);
    archive.close().unwrap();
}

#[test]
fn a_wrong_length_or_broken_reference_in_the_index_is_an_index_problem() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    backup_folder(
        &mut archive,
        AccountId::new_random(),
        b"INBOX",
        1,
        &[(1, b"twelve bytes")],
    );
    archive.close().unwrap();

    let raw = rusqlite::Connection::open(path.join("index.sqlite")).unwrap();
    raw.execute("UPDATE objects SET byte_length = 99", []).unwrap();
    // An observation pointing at a folder that does not exist, written with
    // foreign keys switched off, as an attacker's connection would have them.
    raw.execute_batch("PRAGMA foreign_keys = OFF; UPDATE source_observations SET folder_id = 777;")
        .unwrap();
    drop(raw);

    let reader = FsArchiveReader::open(&path).unwrap();
    let report = reader.verify(&mut |_| {}).unwrap();
    assert!(!report.is_clean());
    assert!(report.problems.is_empty());
    assert_eq!(report.objects_intact, 1);
    assert!(
        report
            .index_problems
            .iter()
            .any(|p| p.contains("12 bytes but the index records 99"))
    );
    assert!(
        report
            .index_problems
            .iter()
            .any(|p| p.contains("source_observations") && p.contains("folders"))
    );
}

#[test]
fn exported_files_have_generated_names_and_are_never_overwritten() {
    let (dir, path) = archive_path();
    let mut archive = create(&path);
    let (run, folder) = begin(&mut archive, AccountId::new_random(), b"../../Escape", 1);
    // A message that would love to choose its own file name.
    let hostile = b"Subject: ../../../../home/user/.bashrc\r\nMessage-ID: <..\\..\\evil.exe>\r\n\r\nboo";
    let object = archive.put_object(&mut &hostile[..]).unwrap();
    let mut occurrence = occurrence(1, 1, &[]);
    occurrence.message_id_hint = Some("<../../evil.exe>".to_owned());
    archive.record_occurrence(run, folder.id, &object, &occurrence).unwrap();
    store(&mut archive, run, folder.id, b"second", 1, 2);
    archive.finish_folder_scan(run, folder.id, completed(&[1, 2])).unwrap();
    archive.finish_run(run, ok_outcome()).unwrap();

    let export_dir = dir.path().join("export");
    fs::create_dir(&export_dir).unwrap();
    let messages = archive.messages(folder.id, None, 10).unwrap();
    let stem = eml_file_stem(&messages[0]);
    assert_eq!(
        stem,
        format!("folder0001-uid0000000001-{}", &object.hash().to_hex()[..16])
    );

    let first = archive.export_eml(&messages, &export_dir).unwrap();
    assert!(first.failed.is_empty());
    assert_eq!(first.exported.len(), 2);
    assert_eq!(first.exported[0].path, export_dir.join(format!("{stem}.eml")));
    assert_eq!(
        (first.exported[0].folder_id, first.exported[0].local_uid),
        (folder.id, LocalUid::FIRST)
    );
    assert_eq!(fs::read(&first.exported[0].path).unwrap(), hostile);
    // Everything landed directly in the chosen folder, nowhere else.
    assert_eq!(names(dir.path()), ["Family.mailarc", "export"]);
    for name in names(&export_dir) {
        assert!(name.starts_with("folder0001-uid") && name.ends_with(".eml"), "{name}");
        assert!(!name.contains("..") && !name.contains('/') && !name.contains('\\'));
    }

    // Someone edits an exported file; exporting again must not replace it.
    fs::write(&first.exported[0].path, b"my notes").unwrap();
    let second = archive.export_eml(&messages[..1], &export_dir).unwrap();
    assert_eq!(second.exported[0].path, export_dir.join(format!("{stem}-2.eml")));
    assert_eq!(fs::read(&first.exported[0].path).unwrap(), b"my notes");
    assert_eq!(fs::read(&second.exported[0].path).unwrap(), hostile);
    let third = archive.export_eml(&messages[..1], &export_dir).unwrap();
    assert_eq!(third.exported[0].path, export_dir.join(format!("{stem}-3.eml")));
    assert_eq!(names(&export_dir).len(), 4);

    // The destination must be an existing folder.
    assert!(matches!(
        archive.export_eml(&messages, &dir.path().join("missing")),
        Err(ArchiveError::Io { .. })
    ));
    assert!(matches!(
        archive.export_eml(&messages, &first.exported[0].path),
        Err(ArchiveError::Io { .. })
    ));
    assert!(archive.export_eml(&[], &export_dir).unwrap().exported.is_empty());
    archive.close().unwrap();
}

#[test]
fn export_gives_up_cleanly_when_every_candidate_name_is_taken() {
    let (dir, path) = archive_path();
    let mut archive = create(&path);
    let (_, folder) = backup_folder(&mut archive, AccountId::new_random(), b"INBOX", 1, &[(1, b"m")]);
    let messages = archive.messages(folder.id, None, 10).unwrap();
    let stem = eml_file_stem(&messages[0]);
    let export_dir = dir.path().join("export");
    fs::create_dir(&export_dir).unwrap();
    fs::write(export_dir.join(format!("{stem}.eml")), b"taken").unwrap();
    for n in 2..=1000 {
        fs::write(export_dir.join(format!("{stem}-{n}.eml")), b"taken").unwrap();
    }
    let report = archive.export_eml(&messages, &export_dir).unwrap();
    assert!(report.exported.is_empty());
    assert!(matches!(
        report.failed[0].error,
        ArchiveError::ExportNameExhausted { .. }
    ));
    assert_eq!(names(&export_dir).len(), 1000);
    assert_eq!(fs::read(export_dir.join(format!("{stem}.eml"))).unwrap(), b"taken");
}

#[test]
fn large_messages_are_refused_by_the_callers_ceiling_before_being_read() {
    let (_dir, path) = archive_path();
    let mut archive = create(&path);
    let big = vec![b'x'; 300_000];
    let object = archive.put_object(&mut big.as_slice()).unwrap();
    assert_eq!(object.byte_length(), 300_000);
    let error = archive.read_object(&object.hash(), 299_999).unwrap_err();
    assert!(matches!(
        error,
        ArchiveError::ObjectTooLarge {
            byte_length: 300_000,
            limit: 299_999,
            ..
        }
    ));
    assert_eq!(archive.read_object(&object.hash(), 300_000).unwrap().len(), 300_000);
    archive.close().unwrap();
}
