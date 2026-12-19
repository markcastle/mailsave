//! The application database as a file: creation, upgrades, refusals, the
//! copy made before an upgrade, permissions and the application lock.
//!
//! These tests use only the public API, plus `rusqlite` to build databases
//! as an older or newer MailSave, or another program, would have left them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use mailsave_core::clock::{Clock, Timestamp};
use mailsave_core::persistence::{
    AppDatabase, AppLock, DATABASE_FILE, LATEST_SCHEMA_VERSION, LOCK_FILE, PersistenceError, SCHEMA_MAJOR, Settings,
    Theme,
};
use rusqlite::Connection;

/// 2026-12-18T16:01:02Z.
#[derive(Debug, Clone, Copy)]
struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(1_797_609_662).unwrap()
    }
}

fn open(dir: &Path) -> Result<AppDatabase, PersistenceError> {
    AppDatabase::open(dir, Box::new(Fixed))
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join(DATABASE_FILE)
}

/// Exactly what schema version 1 looked like when it shipped. A shipped
/// migration never changes, so this copy is the fixture for "a database an
/// older build left behind".
const VERSION_1: &str = r"
CREATE TABLE app_meta (
    id            INTEGER PRIMARY KEY CHECK (id = 1),
    schema_major  INTEGER NOT NULL,
    created_at    TEXT    NOT NULL
) STRICT;
CREATE TABLE accounts (
    id                  TEXT    PRIMARY KEY,
    display_name        TEXT    NOT NULL,
    email_label         TEXT,
    host                TEXT    NOT NULL,
    port                INTEGER NOT NULL,
    security_profile    TEXT    NOT NULL,
    tls_wrapping        TEXT,
    pinned_fingerprint  TEXT,
    acknowledged_at     TEXT,
    username            TEXT    NOT NULL,
    auth_mode           TEXT    NOT NULL,
    oauth_tenant_id     TEXT,
    oauth_client_id     TEXT,
    secret_storage      TEXT    NOT NULL,
    last_test_at        TEXT,
    last_test_outcome   TEXT,
    last_test_phase     TEXT,
    created_at          TEXT    NOT NULL,
    updated_at          TEXT    NOT NULL
) STRICT;
INSERT INTO app_meta VALUES (1, 1, '2026-01-01T00:00:00Z');
INSERT INTO accounts (id, display_name, host, port, security_profile, tls_wrapping, username, auth_mode,
    secret_storage, created_at, updated_at)
VALUES ('123e4567-e89b-42d3-a456-426614174000', 'Old account', 'imap.example.com', 993, 'strict', 'implicit',
    'anna', 'password', 'credential_store', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
PRAGMA user_version = 1;
";

fn write_version_1(dir: &Path) {
    let conn = Connection::open(db_path(dir)).unwrap();
    conn.execute_batch(VERSION_1).unwrap();
}

fn copies_before_upgrade(dir: &Path) -> Vec<PathBuf> {
    let mut copies: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().contains(".before-upgrade-"))
        .collect();
    copies.sort();
    copies
}

#[test]
fn a_new_database_is_created_with_the_latest_schema_and_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("nested").join("MailSave");
    let db = open(&data).unwrap();
    assert_eq!(db.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
    assert_eq!(db.path(), db_path(&data));
    assert!(db.accounts_is_empty());
    // A brand new database has nothing to protect, so nothing is copied.
    assert!(copies_before_upgrade(&data).is_empty());
    drop(db);
    // Reopening changes nothing.
    let db = open(&data).unwrap();
    assert_eq!(db.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
    assert!(copies_before_upgrade(&data).is_empty());
    let conn = Connection::open(db_path(&data)).unwrap();
    let major: u32 = conn
        .query_row("SELECT schema_major FROM app_meta", [], |r| r.get(0))
        .unwrap();
    assert_eq!(major, SCHEMA_MAJOR);
}

/// Small helper so tests read naturally.
trait Probe {
    fn accounts_is_empty(&self) -> bool;
}

impl Probe for AppDatabase {
    fn accounts_is_empty(&self) -> bool {
        use mailsave_core::accounts::AccountRepository;
        self.accounts().list().unwrap().is_empty()
    }
}

#[test]
fn a_previous_version_is_copied_aside_then_upgraded_keeping_its_data() {
    let dir = tempfile::tempdir().unwrap();
    write_version_1(dir.path());
    let before = fs::read(db_path(dir.path())).unwrap();

    let db = open(dir.path()).unwrap();
    assert_eq!(db.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
    // The account an older build saved is still there and still valid.
    {
        use mailsave_core::accounts::AccountRepository;
        let accounts = db.accounts().list().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].account.display_name(), "Old account");
    }
    // The new table works.
    db.settings().save(&Settings::default()).unwrap();

    let copies = copies_before_upgrade(dir.path());
    assert_eq!(copies.len(), 1);
    assert_eq!(
        copies[0].file_name().unwrap(),
        "app.sqlite.before-upgrade-v1-20261218T160102Z"
    );
    // The copy is the old database: version 1, same rows, openable alone.
    let copy = Connection::open(&copies[0]).unwrap();
    let version: u32 = copy.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(version, 1);
    let name: String = copy
        .query_row("SELECT display_name FROM accounts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(name, "Old account");
    let has_settings: bool = copy
        .query_row(
            "SELECT count(*) = 1 FROM sqlite_schema WHERE name = 'settings'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!has_settings);
    assert!(!before.is_empty());

    // Opening the upgraded database again makes no further copies.
    drop(db);
    open(dir.path()).unwrap();
    assert_eq!(copies_before_upgrade(dir.path()).len(), 1);
}

#[test]
fn a_newer_additive_schema_is_used_as_it_is() {
    // What a rollback looks like: a newer build added a column and a table
    // and bumped the version, within the same major version (RP-7).
    let dir = tempfile::tempdir().unwrap();
    open(dir.path()).unwrap();
    let conn = Connection::open(db_path(dir.path())).unwrap();
    conn.execute_batch(
        "ALTER TABLE accounts ADD COLUMN future_note TEXT;
         CREATE TABLE future_jobs (id TEXT) STRICT;
         INSERT INTO settings VALUES ('future_setting', 'kept', '2027-01-01T00:00:00Z');
         PRAGMA user_version = 9;",
    )
    .unwrap();
    drop(conn);

    let db = open(dir.path()).unwrap();
    assert_eq!(db.schema_version().unwrap(), 9);
    assert!(copies_before_upgrade(dir.path()).is_empty());
    // Saving settings keeps the key this build does not know.
    let mut settings = db.settings().load().unwrap();
    settings.theme = Theme::Dark;
    db.settings().save(&settings).unwrap();
    drop(db);
    let conn = Connection::open(db_path(dir.path())).unwrap();
    let kept: String = conn
        .query_row("SELECT value FROM settings WHERE key = 'future_setting'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(kept, "kept");
}

#[test]
fn a_newer_major_version_is_refused_and_left_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute_batch(VERSION_1).unwrap();
        conn.execute_batch("UPDATE app_meta SET schema_major = 2; PRAGMA user_version = 40;")
            .unwrap();
    }
    let before = fs::read(db_path(dir.path())).unwrap();
    let error = open(dir.path()).unwrap_err();
    assert!(
        matches!(error, PersistenceError::NewerSchema { found: 2, supported: 1 }),
        "{error:?}"
    );
    assert!(error.to_string().contains("has not been changed"));
    assert_eq!(fs::read(db_path(dir.path())).unwrap(), before);
    assert!(copies_before_upgrade(dir.path()).is_empty());
}

#[test]
fn a_corrupt_database_is_an_error_and_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let garbage = b"this is not a database, but it is somebody's file\n".repeat(200);
    fs::write(db_path(dir.path()), &garbage).unwrap();
    let error = open(dir.path()).unwrap_err();
    assert!(matches!(error, PersistenceError::Unreadable { .. }), "{error:?}");
    assert!(error.to_string().contains("has not been changed or replaced"));
    assert_eq!(fs::read(db_path(dir.path())).unwrap(), garbage);
    assert!(copies_before_upgrade(dir.path()).is_empty());
}

#[test]
fn a_damaged_page_in_a_real_database_is_an_error_and_the_file_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = open(dir.path()).unwrap();
        db.settings().save(&Settings::default()).unwrap();
    }
    // Overwrite the page holding the schema (page 1 after the header).
    let mut bytes = fs::read(db_path(dir.path())).unwrap();
    for byte in &mut bytes[100..600] {
        *byte = 0xA5;
    }
    fs::write(db_path(dir.path()), &bytes).unwrap();
    let error = open(dir.path()).unwrap_err();
    assert!(matches!(error, PersistenceError::Unreadable { .. }), "{error:?}");
    assert_eq!(fs::read(db_path(dir.path())).unwrap(), bytes);
}

#[test]
fn another_programs_database_is_not_ours() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute_batch("CREATE TABLE contacts (name TEXT);").unwrap();
    }
    let before = fs::read(db_path(dir.path())).unwrap();
    assert!(matches!(open(dir.path()), Err(PersistenceError::NotOurs { .. })));
    assert_eq!(fs::read(db_path(dir.path())).unwrap(), before);
}

#[test]
fn an_empty_file_left_by_an_interrupted_first_start_is_set_up() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(db_path(dir.path()), b"").unwrap();
    let db = open(dir.path()).unwrap();
    assert_eq!(db.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
}

#[test]
fn a_tampered_layout_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    open(dir.path()).unwrap();
    let conn = Connection::open(db_path(dir.path())).unwrap();
    conn.execute_batch("DROP TABLE settings;").unwrap();
    drop(conn);
    let error = open(dir.path()).unwrap_err();
    assert!(matches!(error, PersistenceError::SchemaInvalid { .. }), "{error:?}");
}

#[test]
fn a_directory_in_place_of_the_database_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(db_path(dir.path())).unwrap();
    assert!(open(dir.path()).is_err());
    assert!(db_path(dir.path()).is_dir());
}

#[test]
fn settings_are_unsaved_until_saved_and_read_as_camel_case_json() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path()).unwrap();
    let store = db.settings();
    assert!(store.is_unsaved().unwrap());
    store.save(&Settings::default()).unwrap();
    assert!(!store.is_unsaved().unwrap());

    let json = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "theme": "system", "checkForUpdates": true, "autoUpdate": false })
    );
    // Missing keys take their defaults, so an older file always loads.
    let partial: Settings = serde_json::from_str(r#"{ "theme": "dark" }"#).unwrap();
    assert_eq!(partial.theme, Theme::Dark);
    assert!(partial.check_for_updates);
}

#[test]
fn settings_default_round_trip_and_bad_values_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path()).unwrap();
    let store = db.settings();
    assert_eq!(store.load().unwrap(), Settings::default());
    assert_eq!(Settings::default().theme, Theme::System);
    for theme in [Theme::Light, Theme::Dark, Theme::System] {
        let settings = Settings {
            theme,
            check_for_updates: false,
            auto_update: true,
        };
        store.save(&settings).unwrap();
        assert_eq!(store.load().unwrap(), settings);
    }
    let conn = Connection::open(db_path(dir.path())).unwrap();
    let stored: String = conn
        .query_row("SELECT value FROM settings WHERE key = 'theme'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, Theme::System.as_str());

    conn.execute("UPDATE settings SET value = 'purple' WHERE key = 'theme'", [])
        .unwrap();
    let error = store.load().unwrap_err();
    assert!(
        matches!(&error, PersistenceError::InvalidSetting { key, .. } if key == "theme"),
        "{error:?}"
    );
    conn.execute("UPDATE settings SET value = 'dark' WHERE key = 'theme'; ", [])
        .unwrap();
    conn.execute("UPDATE settings SET value = 'yes' WHERE key = 'auto_update'", [])
        .unwrap();
    assert!(matches!(
        store.load(),
        Err(PersistenceError::InvalidSetting { key, .. }) if key == "auto_update"
    ));
    // Saving again is how the person replaces the bad value.
    store.save(&Settings::default()).unwrap();
    assert_eq!(store.load().unwrap(), Settings::default());
}

#[test]
fn the_application_lock_admits_one_holder_and_readers_still_read() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("MailSave");
    let first = AppLock::try_acquire(&data).unwrap();
    assert_eq!(first.path(), data.join(LOCK_FILE));
    let second = AppLock::try_acquire(&data).unwrap_err();
    assert!(matches!(second, PersistenceError::Locked { .. }), "{second:?}");
    assert!(second.to_string().contains("already running jobs"));

    // Another "process" can still open the database and read accounts.
    let reader = open(&data).unwrap();
    assert!(reader.accounts_is_empty());
    let writer = open(&data).unwrap();
    writer.settings().save(&Settings::default()).unwrap();
    assert_eq!(reader.settings().load().unwrap(), Settings::default());

    drop(first);
    let again = AppLock::try_acquire(&data).unwrap();
    // The lock file is never deleted.
    drop(again);
    assert!(data.join(LOCK_FILE).exists());
}

#[test]
fn a_directory_in_place_of_the_lock_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(LOCK_FILE)).unwrap();
    assert!(matches!(
        AppLock::try_acquire(dir.path()),
        Err(PersistenceError::Io { .. })
    ));
}

#[cfg(unix)]
#[test]
fn files_and_the_folder_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("MailSave");
    let db = open(&data).unwrap();
    db.settings().save(&Settings::default()).unwrap();
    let _lock = AppLock::try_acquire(&data).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&data), 0o700);
    assert_eq!(mode(&db_path(&data)), 0o600);
    assert_eq!(mode(&data.join(LOCK_FILE)), 0o600);
    // SQLite gives its side files the database file's permissions.
    let wal = data.join(format!("{DATABASE_FILE}-wal"));
    assert!(wal.exists(), "the database is in WAL mode while open");
    assert_eq!(mode(&wal), 0o600);
    assert_eq!(mode(&data.join(format!("{DATABASE_FILE}-shm"))), 0o600);
    drop(db);

    // The copy made before an upgrade is owner-only too.
    let old = dir.path().join("old");
    fs::create_dir(&old).unwrap();
    write_version_1(&old);
    open(&old).unwrap();
    let copies = copies_before_upgrade(&old);
    assert_eq!(mode(&copies[0]), 0o600);
}
