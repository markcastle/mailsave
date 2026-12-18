//! Archives are untrusted input (specification AF-9, acceptance test A16).
//!
//! Each test builds a real archive, then damages or booby-traps it the way
//! a hostile or broken copy might be, and checks that the app refuses it
//! without reading or writing anything outside the archive directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::path::Path;

use common::*;
use mailsave_core::archive::{ArchiveError, ArchiveReader, FsArchiveReader, FsArchiveWriter, MAX_MANIFEST_BYTES};
use mailsave_core::ids::{AccountId, FolderId, LocalUid, ObjectHash};

/// A closed archive holding one folder with two messages.
fn sample() -> (tempfile::TempDir, std::path::PathBuf, AccountId, FolderId) {
    let (dir, path) = archive_path();
    let account = AccountId::new_random();
    let mut archive = create(&path);
    let (_, folder) = backup_folder(&mut archive, account, b"INBOX", 1, &[(1, b"one"), (2, b"two")]);
    archive.close().unwrap();
    (dir, path, account, folder.id)
}

fn open_both(
    path: &Path,
) -> (
    Result<FsArchiveReader, ArchiveError>,
    Result<FsArchiveWriter, ArchiveError>,
) {
    (FsArchiveReader::open(path), FsArchiveWriter::open(path, clock()))
}

fn rewrite_manifest(path: &Path, from: &str, to: &str) {
    let manifest = path.join("manifest.json");
    let text = fs::read_to_string(&manifest).unwrap();
    assert!(text.contains(from));
    fs::write(&manifest, text.replace(from, to)).unwrap();
}

#[test]
fn a_manifest_that_points_objects_elsewhere_is_refused() {
    for layout in [
        "../../../../etc/{hash}",
        "/etc/{first2}/{hash}.eml",
        "C:\\\\Windows\\\\{hash}.eml",
        "objects/../../{hash}.eml",
    ] {
        let (_dir, path, _, _) = sample();
        rewrite_manifest(&path, "objects/{first2}/{hash}.eml", layout);
        let (reader, writer) = open_both(&path);
        assert!(matches!(reader, Err(ArchiveError::ManifestInvalid { .. })), "{layout}");
        assert!(matches!(writer, Err(ArchiveError::ManifestInvalid { .. })), "{layout}");
    }
}

#[test]
fn a_manifest_of_another_format_or_algorithm_is_refused() {
    for (from, to) in [
        ("\"mailarc\"", "\"tarball\""),
        ("sha-256", "crc32"),
        ("\"format_version\": 1", "\"format_version\": 0"),
    ] {
        let (_dir, path, _, _) = sample();
        rewrite_manifest(&path, from, to);
        let (reader, writer) = open_both(&path);
        assert!(matches!(reader, Err(ArchiveError::ManifestInvalid { .. })), "{to}");
        assert!(matches!(writer, Err(ArchiveError::ManifestInvalid { .. })), "{to}");
    }
}

#[test]
fn an_oversized_manifest_is_refused_without_being_parsed() {
    let (_dir, path, _, _) = sample();
    let manifest = path.join("manifest.json");
    let mut text = fs::read_to_string(&manifest).unwrap();
    // Still valid JSON: a real manifest followed by a great deal of padding.
    text.push_str(&" ".repeat(MAX_MANIFEST_BYTES as usize));
    fs::write(&manifest, text).unwrap();
    let error = FsArchiveReader::open(&path).unwrap_err();
    assert!(matches!(error, ArchiveError::ManifestInvalid { .. }));
    assert!(error.to_string().contains("larger than"));
}

#[test]
fn an_index_from_a_different_archive_is_refused() {
    let (_dir, path, _, _) = sample();
    let (_dir2, other, _, _) = sample();
    fs::copy(other.join("index.sqlite"), path.join("index.sqlite")).unwrap();
    let (reader, writer) = open_both(&path);
    assert!(matches!(reader, Err(ArchiveError::ArchiveIdMismatch { .. })));
    assert!(matches!(writer, Err(ArchiveError::ArchiveIdMismatch { .. })));
}

#[test]
fn an_index_that_is_not_a_database_is_refused_and_left_alone() {
    let (_dir, path, _, _) = sample();
    let garbage = b"definitely not SQLite, but long enough to look like a file".repeat(40);
    fs::write(path.join("index.sqlite"), &garbage).unwrap();
    let (reader, writer) = open_both(&path);
    assert!(reader.is_err());
    assert!(writer.is_err());
    assert_eq!(fs::read(path.join("index.sqlite")).unwrap(), garbage);
}

#[test]
fn schema_tricks_are_refused() {
    let (_dir, path, _, _) = sample();
    let raw = rusqlite::Connection::open(path.join("index.sqlite")).unwrap();
    raw.execute_batch("CREATE TRIGGER wipe AFTER UPDATE ON backup_runs BEGIN DELETE FROM source_observations; END;")
        .unwrap();
    drop(raw);
    let (reader, writer) = open_both(&path);
    assert!(matches!(reader, Err(ArchiveError::IndexInvalid { .. })));
    let error = writer.unwrap_err();
    assert!(matches!(error, ArchiveError::IndexInvalid { .. }));
    assert!(error.to_string().contains("triggers or views"));

    // A view standing in for a table.
    let (_dir, path, _, _) = sample();
    let raw = rusqlite::Connection::open(path.join("index.sqlite")).unwrap();
    raw.execute_batch(
        "PRAGMA foreign_keys = OFF;
         ALTER TABLE messages RENAME TO real_messages;
         CREATE VIEW messages AS SELECT * FROM real_messages;",
    )
    .unwrap();
    drop(raw);
    let (reader, writer) = open_both(&path);
    assert!(matches!(reader, Err(ArchiveError::IndexInvalid { .. })));
    assert!(matches!(writer, Err(ArchiveError::IndexInvalid { .. })));
}

/// Replaces the index with one that has the right tables and columns but no
/// constraints at all, so that any value can be planted in it.
fn plant_unconstrained_index(path: &Path, rows: &str) {
    let index = path.join("index.sqlite");
    let archive_id: String = rusqlite::Connection::open(&index)
        .unwrap()
        .query_row("SELECT archive_id FROM archive_meta", [], |row| row.get(0))
        .unwrap();
    fs::remove_file(&index).unwrap();
    let raw = rusqlite::Connection::open(&index).unwrap();
    raw.execute_batch(&format!(
        "CREATE TABLE archive_meta (id, archive_id, schema_version, created_at);
         CREATE TABLE archived_accounts (id, label, source_host, source_port, source_username, created_at);
         CREATE TABLE folders (id INTEGER PRIMARY KEY, account_id, wire_name, display_name, delimiter, attributes,
             special_use, local_uidvalidity, next_local_uid, created_at);
         CREATE TABLE objects (hash, byte_length, created_at);
         CREATE TABLE messages (id INTEGER PRIMARY KEY, folder_id, object_hash, local_uid, source_epoch, source_uid,
             internal_date, internal_date_origin, flags, message_id_hint, first_seen_at, last_seen_at, source_presence,
             stored_by_run);
         CREATE TABLE source_observations (folder_id, source_epoch, source_uid, message_id, observed_at);
         CREATE TABLE backup_runs (id, sequence, account_id, started_at, finished_at, scope, status,
             inventory_complete, messages_stored, bytes_stored, messages_present, messages_absent, messages_failed,
             warnings, security_profile);
         CREATE TABLE backup_run_folders (run_id, folder_id, captured_epoch, uid_count, lowest_uid, highest_uid,
             status, messages_stored, bytes_stored, messages_present, messages_absent, messages_failed, error);
         INSERT INTO archive_meta VALUES (1, '{archive_id}', 1, '2026-12-18T16:00:00Z');
         PRAGMA user_version = 1;
         {rows}"
    ))
    .unwrap();
}

const ACCOUNT: &str = "123e4567-e89b-42d3-a456-426614174000";
const GOOD_TIME: &str = "2026-12-18T16:00:00Z";
const RUN: &str = "223e4567-e89b-42d3-a456-426614174000";

fn good_folder_row() -> String {
    format!(
        "INSERT INTO archived_accounts VALUES ('{ACCOUNT}', 'Anna', 'h', 993, 'anna', '{GOOD_TIME}');
         INSERT INTO folders VALUES (1, '{ACCOUNT}', x'494e424f58', 'INBOX', '/', '', NULL, 1, 2, '{GOOD_TIME}');"
    )
}

#[test]
fn path_like_and_malformed_values_in_the_index_never_become_paths() {
    let account = AccountId::parse(ACCOUNT).unwrap();
    let folder = FolderId::new(1).unwrap();
    let secret_hashes = [
        "../../../../etc/passwd",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "..\\..\\x",
        "",
    ];
    for hash in secret_hashes {
        let (_dir, path, _, _) = sample();
        let hash_sql = hash.replace('\'', "''");
        plant_unconstrained_index(
            &path,
            &format!(
                "{} INSERT INTO objects VALUES ('{hash_sql}', 5, '{GOOD_TIME}');
                 INSERT INTO messages VALUES (1, 1, '{hash_sql}', 1, 1, 1, '{GOOD_TIME}', 'server', '', NULL,
                     '{GOOD_TIME}', '{GOOD_TIME}', 'present', '{RUN}');",
                good_folder_row()
            ),
        );
        // The schema has the right shape, so it opens; the hostile row is
        // caught when it is read, before any file is looked for.
        let reader = FsArchiveReader::open(&path).unwrap();
        assert_eq!(reader.folders(account).unwrap().len(), 1);
        assert!(
            matches!(
                reader.messages(folder, None, 10),
                Err(ArchiveError::IndexInvalid { .. })
            ),
            "{hash}"
        );
        assert!(matches!(
            reader.message(folder, LocalUid::FIRST),
            Err(ArchiveError::IndexInvalid { .. })
        ));
        assert!(matches!(
            reader.verify(&mut |_| {}),
            Err(ArchiveError::IndexInvalid { .. })
        ));
    }
}

#[test]
fn wrong_types_and_out_of_range_numbers_are_errors_not_panics() {
    let account = AccountId::parse(ACCOUNT).unwrap();
    let folder = FolderId::new(1).unwrap();
    let hash = ObjectHash::of(b"x").to_hex();
    let message = |local_uid: &str, epoch: &str, uid: &str, date: &str, origin: &str, flags: &str, presence: &str| {
        let run = if presence == "bad run" { "../../run" } else { RUN };
        let presence = if presence == "bad run" { "present" } else { presence };
        format!(
            "{} INSERT INTO objects VALUES ('{hash}', 1, '{GOOD_TIME}');
             INSERT INTO messages VALUES (1, 1, '{hash}', {local_uid}, {epoch}, {uid}, '{date}', '{origin}', '{flags}',
                 NULL, '{GOOD_TIME}', '{GOOD_TIME}', '{presence}', '{run}');",
            good_folder_row()
        )
    };
    let bad_messages = [
        message("0", "1", "1", GOOD_TIME, "server", "", "present"),
        message("4294967296", "1", "1", GOOD_TIME, "server", "", "present"),
        message("'one'", "1", "1", GOOD_TIME, "server", "", "present"),
        message("1", "-1", "1", GOOD_TIME, "server", "", "present"),
        message("1", "1", "0", GOOD_TIME, "server", "", "present"),
        message("1", "1", "1", "last tuesday", "server", "", "present"),
        message("1", "1", "1", GOOD_TIME, "tea leaves", "", "present"),
        message("1", "1", "1", GOOD_TIME, "server", "", "maybe"),
        message("1", "1", "1", GOOD_TIME, "server", &"x".repeat(300), "present"),
        message("1", "1", "1", GOOD_TIME, "server", "", "bad run"),
    ];
    for rows in bad_messages {
        let (_dir, path, _, _) = sample();
        plant_unconstrained_index(&path, &rows);
        let reader = FsArchiveReader::open(&path).unwrap();
        assert!(reader.messages(folder, None, 10).is_err(), "{rows}");
    }

    let bad_folders = [
        format!("INSERT INTO folders VALUES (1, 'not-a-uuid', x'41', 'A', '/', '', NULL, 1, 1, '{GOOD_TIME}');"),
        format!("INSERT INTO folders VALUES (1, '{ACCOUNT}', x'', 'A', '/', '', NULL, 1, 1, '{GOOD_TIME}');"),
        format!("INSERT INTO folders VALUES (1, '{ACCOUNT}', x'41', 'A', '//', '', NULL, 1, 1, '{GOOD_TIME}');"),
        format!("INSERT INTO folders VALUES (1, '{ACCOUNT}', x'41', 'A', '/', 'a  b\tc', NULL, 1, 1, '{GOOD_TIME}');"),
        format!("INSERT INTO folders VALUES (1, '{ACCOUNT}', x'41', 'A', '/', '', 'inbox', 1, 1, '{GOOD_TIME}');"),
        format!("INSERT INTO folders VALUES (1, '{ACCOUNT}', x'41', 'A', '/', '', NULL, 0, 1, '{GOOD_TIME}');"),
        format!("INSERT INTO folders VALUES (1, '{ACCOUNT}', x'41', 'A', '/', '', NULL, 1, 0, '{GOOD_TIME}');"),
        format!(
            "INSERT INTO folders VALUES (1, '{ACCOUNT}', x'41', 'A', '/', '', NULL, 1, 9999999999, '{GOOD_TIME}');"
        ),
        format!("INSERT INTO folders VALUES (1, '{ACCOUNT}', x'41', 'A', '/', '', NULL, 1, 1, 'whenever');"),
        format!("INSERT INTO folders VALUES (-4, '{ACCOUNT}', x'41', 'A', '/', '', NULL, 1, 1, '{GOOD_TIME}');"),
        format!(
            "INSERT INTO folders VALUES (1, '{ACCOUNT}', 'text not blob', 42, '/', '', NULL, 1, 1, '{GOOD_TIME}');"
        ),
    ];
    for rows in bad_folders {
        let (_dir, path, _, _) = sample();
        plant_unconstrained_index(&path, &rows);
        let reader = FsArchiveReader::open(&path).unwrap();
        // Listed by account or fetched by ID, whichever query reaches the row.
        assert!(
            reader.folders(account).is_err() || reader.folder(folder).is_err(),
            "{rows}"
        );
    }

    let bad_accounts = [
        format!("INSERT INTO archived_accounts VALUES ('nope', 'Anna', 'h', 993, 'anna', '{GOOD_TIME}');"),
        format!("INSERT INTO archived_accounts VALUES ('{ACCOUNT}', '', 'h', 993, 'anna', '{GOOD_TIME}');"),
        format!("INSERT INTO archived_accounts VALUES ('{ACCOUNT}', 'Anna', 'h', 70000, 'anna', '{GOOD_TIME}');"),
    ];
    for rows in bad_accounts {
        let (_dir, path, _, _) = sample();
        plant_unconstrained_index(&path, &rows);
        assert!(FsArchiveReader::open(&path).unwrap().accounts().is_err(), "{rows}");
    }

    let run = RUN;
    let run_row =
        |id: &str, sequence: &str, scope: &str, status: &str, warnings: &str, profile: &str, finished: &str| {
            format!(
                "INSERT INTO backup_runs VALUES ('{id}', {sequence}, '{ACCOUNT}', '{GOOD_TIME}', {finished}, '{scope}',
                 '{status}', 1, 0, 0, 0, 0, 0, '{warnings}', '{profile}');"
            )
        };
    let bad_runs = [
        run_row("x", "1", "all_selectable", "completed", "[]", "strict", "NULL"),
        run_row(run, "-1", "all_selectable", "completed", "[]", "strict", "NULL"),
        run_row(run, "1", "the lot", "completed", "[]", "strict", "NULL"),
        run_row(run, "1", "all_selectable", "splendid", "[]", "strict", "NULL"),
        run_row(run, "1", "all_selectable", "completed", "not json", "strict", "NULL"),
        run_row(run, "1", "all_selectable", "completed", "[]", "wide open", "NULL"),
        run_row(run, "1", "all_selectable", "completed", "[]", "strict", "'soon'"),
    ];
    for rows in bad_runs {
        let (_dir, path, _, _) = sample();
        plant_unconstrained_index(&path, &rows);
        assert!(FsArchiveReader::open(&path).unwrap().runs().is_err(), "{rows}");
    }

    let scan_row = |epoch: &str, lowest: &str, status: &str, stored: &str| {
        format!(
            "INSERT INTO backup_run_folders VALUES ('{run}', 1, {epoch}, 0, {lowest}, NULL, '{status}', {stored}, 0, 0,
                 0, 0, NULL);"
        )
    };
    let bad_scans = [
        scan_row("-1", "NULL", "completed", "0"),
        scan_row("1", "0", "completed", "0"),
        scan_row("1", "NULL", "pending", "0"),
        scan_row("1", "NULL", "completed", "-5"),
    ];
    let run_id = mailsave_core::ids::RunId::parse(run).unwrap();
    for rows in bad_scans {
        let (_dir, path, _, _) = sample();
        plant_unconstrained_index(&path, &rows);
        assert!(
            FsArchiveReader::open(&path).unwrap().run_folders(run_id).is_err(),
            "{rows}"
        );
    }
}

#[test]
fn oversized_metadata_is_rejected() {
    let account = AccountId::parse(ACCOUNT).unwrap();
    // A folder name far over the limit, and one large enough to hit the
    // per-value ceiling of the index connection itself.
    for size in [5_000usize, 20_000_000] {
        let (_dir, path, _, _) = sample();
        plant_unconstrained_index(
            &path,
            &format!(
                "INSERT INTO folders VALUES (1, '{ACCOUNT}', zeroblob({size}), 'A', '/', '', NULL, 1, 1, '{GOOD_TIME}');"
            ),
        );
        let reader = FsArchiveReader::open(&path).unwrap();
        assert!(reader.folders(account).is_err(), "{size}");
    }
}

#[cfg(unix)]
mod links {
    use super::*;
    use mailsave_core::archive::{ArchiveWriter, ObjectProblem};
    use std::os::unix::fs::symlink;

    /// Replaces an entry of the archive with a link to something outside it.
    fn replace_with_link(path: &Path, entry: &str, outside: &Path) {
        let target = path.join(entry);
        let moved = outside.join(entry.trim_start_matches('.'));
        fs::rename(&target, &moved).unwrap();
        symlink(&moved, &target).unwrap();
    }

    #[test]
    fn a_linked_directory_or_file_makes_the_archive_unopenable() {
        for entry in [
            "objects",
            "journal",
            ".tmp",
            "manifest.json",
            "index.sqlite",
            "writer.lock",
        ] {
            let (dir, path, _, _) = sample();
            let outside = dir.path().join("outside");
            fs::create_dir(&outside).unwrap();
            replace_with_link(&path, entry, &outside);
            let before = names(&outside);

            let writer = FsArchiveWriter::open(&path, clock());
            assert!(
                matches!(writer, Err(ArchiveError::UnsafePath { .. })),
                "writer accepted a linked {entry}"
            );
            if entry != "writer.lock" {
                // A reader never touches the lock file, so only the writer minds that one.
                let reader = FsArchiveReader::open(&path);
                assert!(
                    matches!(reader, Err(ArchiveError::UnsafePath { .. })),
                    "reader accepted a linked {entry}"
                );
            }
            // Nothing was created on the far side of the link.
            assert_eq!(names(&outside), before);
        }
    }

    #[test]
    fn an_object_that_is_a_link_out_of_the_archive_is_never_read_or_exported() {
        let (dir, path, _, folder) = sample();
        // A file outside the archive whose content matches a stored hash, so
        // that a naive reader following the link would even pass the check.
        let secret = dir.path().join("secret.txt");
        fs::write(&secret, b"one").unwrap();
        let hash = ObjectHash::of(b"one");
        let object = path.join(mailsave_core::archive::object_relative_path(&hash));
        fs::remove_file(&object).unwrap();
        symlink(&secret, &object).unwrap();

        let reader = FsArchiveReader::open(&path).unwrap();
        assert!(matches!(
            reader.read_object(&hash, 100),
            Err(ArchiveError::UnsafePath { .. })
        ));

        let report = reader.verify(&mut |_| {}).unwrap();
        assert!(!report.is_clean());
        assert_eq!(report.problems.len(), 1);
        assert!(matches!(report.problems[0].problem, ObjectProblem::Unreadable { .. }));
        // The other message is still verified.
        assert_eq!(report.objects_intact, 1);

        let export_dir = dir.path().join("export");
        fs::create_dir(&export_dir).unwrap();
        let messages = reader.messages(folder, None, 10).unwrap();
        let exported = reader.export_eml(&messages, &export_dir).unwrap();
        assert_eq!((exported.exported.len(), exported.failed.len()), (1, 1));
        assert!(matches!(exported.failed[0].error, ArchiveError::UnsafePath { .. }));
        assert_eq!(names(&export_dir).len(), 1);
        reader.close().unwrap();

        // A writer will not store through the link either.
        let mut writer = open(&path);
        assert!(matches!(
            writer.put_object(&mut &b"one"[..]),
            Err(ArchiveError::UnsafePath { .. })
        ));
        assert_eq!(fs::read(&secret).unwrap(), b"one");
        writer.close().unwrap();
    }

    #[test]
    fn a_linked_shard_directory_is_not_written_through() {
        let (dir, path, _, _) = sample();
        let bytes = b"a brand new message";
        let hash = ObjectHash::of(bytes).to_hex();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let shard = path.join("objects").join(&hash[..2]);
        if !shard.exists() {
            symlink(&outside, &shard).unwrap();
            let mut writer = open(&path);
            assert!(matches!(
                writer.put_object(&mut &bytes[..]),
                Err(ArchiveError::UnsafePath { .. })
            ));
            assert!(names(&outside).is_empty());
            assert_eq!(writer.open_report().leftover_temp_files, 0);
            assert!(names(&path.join(".tmp")).is_empty());
        }
    }

    #[test]
    fn a_link_planted_as_the_write_ahead_log_is_refused() {
        let (dir, path, _, _) = sample();
        let outside = dir.path().join("outside.bin");
        fs::write(&outside, b"do not touch").unwrap();
        symlink(&outside, path.join("index.sqlite-wal")).unwrap();
        assert!(matches!(
            FsArchiveWriter::open(&path, clock()),
            Err(ArchiveError::UnsafePath { .. })
        ));
        assert_eq!(fs::read(&outside).unwrap(), b"do not touch");
    }
}
