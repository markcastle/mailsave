//! Creating, opening, locking, closing and copying an archive directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;

use common::*;
use mailsave_core::archive::{
    ArchiveError, ArchiveReader, ArchiveWriter, FsArchiveReader, FsArchiveWriter, Manifest, RunStatus, ScanStatus,
};
use mailsave_core::ids::{AccountId, LocalUid, ObjectHash};

const CLOSED_LAYOUT: [&str; 6] = [
    ".tmp",
    "index.sqlite",
    "journal",
    "manifest.json",
    "objects",
    "writer.lock",
];

#[test]
fn a_new_archive_has_the_documented_layout_and_closes_to_plain_files() {
    let (_dir, path) = archive_path();
    let archive = create(&path);
    assert_eq!(archive.root(), path);
    assert_eq!(archive.active_run(), None);
    assert!(format!("{archive:?}").contains("Family.mailarc"));
    // While open for writing, SQLite's write-ahead log sits next to the index.
    assert!(path.join("index.sqlite-wal").exists());

    let manifest = *archive.manifest();
    assert_eq!(manifest.format_version(), 1);
    assert_eq!(manifest.created_at().unix_seconds(), START);
    archive.close().unwrap();

    assert_eq!(names(&path), CLOSED_LAYOUT);
    let on_disk = Manifest::parse(&fs::read(path.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(on_disk, manifest);
    assert!(names(&path.join("objects")).is_empty());
    assert!(names(&path.join("journal")).is_empty());
}

#[cfg(unix)]
#[test]
fn a_new_archive_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, path) = archive_path();
    create(&path).close().unwrap();
    for dir in [
        path.clone(),
        path.join("objects"),
        path.join("journal"),
        path.join(".tmp"),
    ] {
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "{}",
            dir.display()
        );
    }
    assert_eq!(
        fs::metadata(path.join("manifest.json")).unwrap().permissions().mode() & 0o077,
        0
    );
}

#[test]
fn create_insists_on_the_suffix_and_never_reuses_existing_content() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["Family", "Family.zip", ".mailarc", "Family.mailarc.bak"] {
        let result = FsArchiveWriter::create(&dir.path().join(bad), clock());
        assert!(matches!(result, Err(ArchiveError::InvalidArchiveName { .. })), "{bad}");
        assert!(!dir.path().join(bad).exists());
    }

    // An empty directory with the right name is acceptable.
    let empty = dir.path().join("Empty.mailarc");
    fs::create_dir(&empty).unwrap();
    FsArchiveWriter::create(&empty, clock()).unwrap().close().unwrap();

    // Anything already inside is not touched.
    let used = dir.path().join("Used.mailarc");
    fs::create_dir(&used).unwrap();
    fs::write(used.join("holiday.jpg"), b"precious").unwrap();
    assert!(matches!(
        FsArchiveWriter::create(&used, clock()),
        Err(ArchiveError::AlreadyExists { .. })
    ));
    assert_eq!(names(&used), ["holiday.jpg"]);

    let file = dir.path().join("File.mailarc");
    fs::write(&file, b"x").unwrap();
    assert!(matches!(
        FsArchiveWriter::create(&file, clock()),
        Err(ArchiveError::AlreadyExists { .. })
    ));
    assert_eq!(fs::read(&file).unwrap(), b"x");

    // Creating over an existing archive is refused too.
    assert!(matches!(
        FsArchiveWriter::create(&empty, clock()),
        Err(ArchiveError::AlreadyExists { .. })
    ));

    let orphaned = dir.path().join("no-such-parent").join("A.mailarc");
    assert!(matches!(
        FsArchiveWriter::create(&orphaned, clock()),
        Err(ArchiveError::Io { .. })
    ));
}

#[cfg(unix)]
#[test]
fn create_refuses_a_link_in_place_of_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere");
    fs::create_dir(&target).unwrap();
    let link = dir.path().join("Linked.mailarc");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(matches!(
        FsArchiveWriter::create(&link, clock()),
        Err(ArchiveError::UnsafePath { .. })
    ));
    assert!(names(&target).is_empty());
}

#[test]
fn only_one_writer_at_a_time_and_readers_are_not_blocked() {
    let (_dir, path) = archive_path();
    let mut writer = create(&path);
    let account = AccountId::new_random();
    backup_folder(&mut writer, account, b"INBOX", 1, &[(1, b"one")]);

    let second = FsArchiveWriter::open(&path, clock());
    let error = second.unwrap_err();
    assert!(matches!(error, ArchiveError::Locked { .. }));
    assert!(error.to_string().contains("already open"));

    // A reader takes no lock and sees committed data while the writer is open.
    let reader = FsArchiveReader::open(&path).unwrap();
    assert_eq!(reader.accounts().unwrap().len(), 1);
    reader.close().unwrap();

    writer.close().unwrap();
    open(&path).close().unwrap();
}

#[test]
fn a_closed_archive_can_be_copied_as_plain_files_and_used_elsewhere() {
    // The shape of acceptance test A03: copy, then open, verify and read
    // with the original gone.
    let (dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut writer = create(&path);
    let (_, folder) = backup_folder(&mut writer, account, b"INBOX", 7, &[(1, b"first"), (2, b"second")]);
    writer.close().unwrap();
    assert_eq!(names(&path), CLOSED_LAYOUT);

    let copy = dir.path().join("elsewhere").join("Copy.mailarc");
    copy_dir(&path, &copy);
    fs::remove_dir_all(&path).unwrap();

    let reader = FsArchiveReader::open(&copy).unwrap();
    assert!(!reader.manifest().is_newer_format());
    let report = reader.verify(&mut |_| {}).unwrap();
    assert!(report.is_clean());
    assert_eq!(report.objects_intact, 2);
    let messages = reader.messages(folder.id, None, 10).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(reader.read_object(&messages[1].object_hash, 1024).unwrap(), b"second");
    reader.close().unwrap();

    // The copy is a full archive: it can be written to as well.
    let mut writer = open(&copy);
    backup_folder(
        &mut writer,
        account,
        b"INBOX",
        7,
        &[(1, b"first"), (2, b"second"), (3, b"third")],
    );
    assert_eq!(writer.messages(folder.id, None, 10).unwrap().len(), 3);
    writer.close().unwrap();
}

#[test]
fn local_uids_survive_reopen_and_keep_counting() {
    let (_dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut writer = create(&path);
    let (_, folder) = backup_folder(&mut writer, account, b"INBOX", 1, &[(10, b"a"), (20, b"b")]);
    let validity = folder.local_uidvalidity;
    writer.close().unwrap();

    let mut writer = open(&path);
    let (_, folder) = backup_folder(&mut writer, account, b"INBOX", 1, &[(10, b"a"), (20, b"b"), (30, b"c")]);
    assert_eq!(folder.local_uidvalidity, validity);
    let uids: Vec<u32> = writer
        .messages(folder.id, None, 10)
        .unwrap()
        .iter()
        .map(|m| m.local_uid.get())
        .collect();
    assert_eq!(uids, [1, 2, 3]);
    assert_eq!(
        writer.folder(folder.id).unwrap().unwrap().next_local_uid,
        Some(LocalUid::new(4).unwrap())
    );
    writer.close().unwrap();
}

#[test]
fn dropping_a_writer_without_closing_loses_nothing_that_was_committed() {
    let (_dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut writer = create(&path);
    let (run, folder) = begin(&mut writer, account, b"INBOX", 1);
    store(&mut writer, run, folder.id, b"kept", 1, 1);
    assert_eq!(writer.active_run(), Some(run));
    // No finish, no close: the process "dies" here.
    drop(writer);

    let writer = open(&path);
    assert_eq!(writer.open_report().interrupted_runs, 1);
    assert_eq!(writer.open_report().leftover_temp_files, 0);
    let messages = writer.messages(folder.id, None, 10).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(writer.read_object(&ObjectHash::of(b"kept"), 100).unwrap(), b"kept");
    let runs = writer.runs().unwrap();
    assert_eq!(runs[0].status, RunStatus::Interrupted);
    assert_eq!(runs[0].finished_at, None);
    assert!(!runs[0].inventory_complete);
    assert_eq!(runs[0].counts.messages_stored, 1);
    assert_eq!(writer.run_folders(run).unwrap()[0].status, ScanStatus::Interrupted);
    writer.close().unwrap();

    // The mark is made once; a second open has nothing to report.
    let writer = open(&path);
    assert_eq!(writer.open_report().interrupted_runs, 0);
    writer.close().unwrap();
}

#[test]
fn closing_with_a_run_open_records_it_as_interrupted() {
    let (_dir, path) = archive_path();
    let mut writer = create(&path);
    let (run, _folder) = begin(&mut writer, AccountId::new_random(), b"INBOX", 1);
    writer.close().unwrap();
    assert_eq!(names(&path), CLOSED_LAYOUT);
    let reader = FsArchiveReader::open(&path).unwrap();
    let recorded = &reader.runs().unwrap()[0];
    assert_eq!((recorded.id, recorded.status), (run, RunStatus::Interrupted));
}

#[test]
fn things_that_are_not_archives_are_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("Missing.mailarc");
    let file = dir.path().join("File.mailarc");
    fs::write(&file, b"x").unwrap();
    let empty = dir.path().join("Empty.mailarc");
    fs::create_dir(&empty).unwrap();

    for path in [&missing, &file, &empty] {
        assert!(matches!(
            FsArchiveReader::open(path),
            Err(ArchiveError::NotAnArchive { .. })
        ));
        assert!(matches!(
            FsArchiveWriter::open(path, clock()),
            Err(ArchiveError::NotAnArchive { .. })
        ));
    }
    // Opening never creates anything.
    assert!(!missing.exists());
    assert!(names(&empty).is_empty());
}

#[test]
fn a_missing_index_is_reported_and_not_replaced() {
    let (_dir, path) = archive_path();
    create(&path).close().unwrap();
    fs::remove_file(path.join("index.sqlite")).unwrap();
    let error = FsArchiveWriter::open(&path, clock()).unwrap_err();
    assert!(matches!(error, ArchiveError::IndexMissing { .. }));
    assert!(error.to_string().contains("rebuild"));
    assert!(matches!(
        FsArchiveReader::open(&path),
        Err(ArchiveError::IndexMissing { .. })
    ));
    assert!(!path.join("index.sqlite").exists());
}

#[test]
fn empty_directories_lost_in_a_copy_are_recreated_by_a_writer() {
    let (_dir, path) = archive_path();
    create(&path).close().unwrap();
    for dir in ["objects", "journal", ".tmp"] {
        fs::remove_dir(path.join(dir)).unwrap();
    }
    fs::remove_file(path.join("writer.lock")).unwrap();

    // A reader copes without them and creates nothing.
    let reader = FsArchiveReader::open(&path).unwrap();
    assert!(reader.verify(&mut |_| {}).unwrap().is_clean());
    reader.close().unwrap();
    assert_eq!(names(&path), ["index.sqlite", "manifest.json"]);

    let mut writer = open(&path);
    backup_folder(&mut writer, AccountId::new_random(), b"INBOX", 1, &[(1, b"m")]);
    writer.close().unwrap();
    assert_eq!(names(&path), CLOSED_LAYOUT);
}

#[test]
fn a_newer_format_is_never_written_and_can_only_be_read() {
    let (_dir, path) = archive_path();
    let mut writer = create(&path);
    backup_folder(&mut writer, AccountId::new_random(), b"INBOX", 1, &[(1, b"m")]);
    writer.close().unwrap();

    let manifest_path = path.join("manifest.json");
    let text = fs::read_to_string(&manifest_path)
        .unwrap()
        .replace("\"format_version\": 1", "\"format_version\": 2");
    fs::write(&manifest_path, &text).unwrap();
    let before = dump_index(&path.join("index.sqlite"));

    let error = FsArchiveWriter::open(&path, clock()).unwrap_err();
    assert!(matches!(error, ArchiveError::NewerFormat { found: 2, supported: 1 }));
    assert!(error.to_string().contains("Update the app"));
    let rebuild = mailsave_core::archive::rebuild_index(&path, &StepClock::new());
    assert!(matches!(rebuild, Err(ArchiveError::NewerFormat { .. })));

    // Read-only is allowed, and flags the situation for an upgrade notice.
    let reader = FsArchiveReader::open(&path).unwrap();
    assert!(reader.manifest().is_newer_format());
    assert_eq!(reader.manifest().format_version(), 2);
    assert_eq!(reader.accounts().unwrap().len(), 1);
    reader.close().unwrap();

    assert_eq!(fs::read_to_string(&manifest_path).unwrap(), text);
    assert_eq!(dump_index(&path.join("index.sqlite")), before);
}

#[test]
fn handles_can_move_to_a_blocking_thread() {
    fn assert_send<T: Send>() {}
    assert_send::<FsArchiveWriter>();
    assert_send::<FsArchiveReader>();

    let (_dir, path) = archive_path();
    let writer = create(&path);
    let account = AccountId::new_random();
    let handle = std::thread::spawn(move || {
        let mut writer = writer;
        backup_folder(&mut writer, account, b"INBOX", 1, &[(1, b"from another thread")]);
        writer.close().unwrap();
    });
    handle.join().unwrap();
    assert_eq!(FsArchiveReader::open(&path).unwrap().runs().unwrap().len(), 1);
}

#[test]
fn a_real_clock_works_too() {
    let (_dir, path) = archive_path();
    let mut writer = FsArchiveWriter::create(&path, Box::new(mailsave_core::clock::SystemClock)).unwrap();
    let run = writer.begin_run(new_run(AccountId::new_random())).unwrap();
    let finished = writer.finish_run(run, ok_outcome()).unwrap();
    assert!(finished.finished_at.unwrap() >= finished.started_at);
    writer.close().unwrap();
}
