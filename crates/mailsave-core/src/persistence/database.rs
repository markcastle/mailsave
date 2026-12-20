//! Opening the application database safely.
//!
//! [`AppDatabase::open`] is the only way in, and it is written around three
//! promises:
//!
//! 1. **An existing file is never replaced** (DB-5). If `app.sqlite` is
//!    there but cannot be read, the result is
//!    [`PersistenceError::Unreadable`] and the file is not touched. A new,
//!    empty database is only ever made where no file exists.
//! 2. **Nothing is changed until the file is known to be usable.** The checks
//!    (is it a database, is it MailSave's, is its major version one this
//!    build understands) only read. Write-ahead logging is switched on, and
//!    migrations run, after they pass. A newer, incompatible database is
//!    left byte for byte as it was (RP-7).
//! 3. **A copy is made before any upgrade** (RP-7). Before migrating an
//!    existing database, a consistent copy is written next to it as
//!    `app.sqlite.before-upgrade-v<old>-<UTC time>`, owner-only, never
//!    overwriting an earlier copy. If an upgrade goes wrong, or a rollback
//!    needs the old file, it is there.
//!
//! # Settings, and why
//!
//! | Setting | Value | Reason |
//! |---|---|---|
//! | `foreign_keys` | on | Rows that refer to other rows cannot dangle (job tables will rely on it). |
//! | `journal_mode` | `WAL` | Readers in another process (the CLI listing accounts while the desktop runs a job) do not block the writer, or the other way round. |
//! | `synchronous` | `FULL` | A committed change survives power loss (DB-1). |
//! | `busy_timeout` | 5 seconds | Another process briefly holding the write lock is waited for, not failed on. |
//! | defensive mode | on | SQL cannot corrupt the file or edit the schema tables directly. |
//! | `trusted_schema` | off | Nothing in the schema can run functions with side effects. |
//!
//! The database is opened without `SQLITE_OPEN_CREATE` and without URI
//! parsing: a missing file is created explicitly, owner-only, by
//! [`super::location`], and a path is never interpreted as anything else.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags};

use super::accounts::SqliteAccountRepository;
use super::error::{PersistenceError, io_error, sqlite_error};
use super::jobs::JobStore;
use super::location::{DATABASE_FILE, create_private_file, ensure_private_dir};
use super::schema::{self, Found};
use super::settings::SettingsStore;
use super::transfers::TransferStore;
use crate::clock::{Clock, Timestamp};

/// How long to wait for another connection's lock before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The most copies made before upgrades within the same second.
const MAX_COPY_ATTEMPTS: u32 = 100;

/// An open application database.
///
/// Several may be open at once, in one process or several: SQLite
/// serialises writers. Only the holder of [`super::AppLock`] runs jobs.
pub struct AppDatabase {
    conn: Connection,
    path: PathBuf,
    clock: Box<dyn Clock>,
}

impl std::fmt::Debug for AppDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppDatabase")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl AppDatabase {
    /// Opens the database in the data folder `dir`, creating the folder and
    /// an empty database if neither exists, and upgrading an older one.
    ///
    /// `clock` stamps creation and change times.
    ///
    /// # Errors
    ///
    /// - [`PersistenceError::Unreadable`] if the file exists but is damaged
    ///   or is not a database. It is left untouched.
    /// - [`PersistenceError::NotOurs`] if it is another program's database.
    /// - [`PersistenceError::NewerSchema`] if a newer MailSave changed its
    ///   layout incompatibly. It is left untouched.
    /// - [`PersistenceError::SchemaInvalid`] if a table or column is missing.
    /// - [`PersistenceError::Io`] or [`PersistenceError::Sqlite`] for other
    ///   failures, including the copy made before an upgrade.
    pub fn open(dir: &Path, clock: Box<dyn Clock>) -> Result<Self, PersistenceError> {
        ensure_private_dir(dir)?;
        let path = dir.join(DATABASE_FILE);
        match create_private_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error("create the database", &path)(error)),
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&path, flags).map_err(|error| classify(&path, error))?;
        configure_without_writing(&conn)?;
        let found = match schema::inspect(&conn) {
            Ok(Some(found)) => found,
            Ok(None) => return Err(PersistenceError::NotOurs { path }),
            Err(PersistenceError::Sqlite { source, .. }) => return Err(classify(&path, source)),
            Err(other) => return Err(other),
        };
        let database = Self { conn, path, clock };
        database.configure_for_writing()?;
        if let Found::Version(version) = found
            && version < schema::LATEST_SCHEMA_VERSION
        {
            database.copy_aside(version)?;
        }
        schema::migrate(&database.conn, database.clock.now())?;
        schema::validate(&database.conn)?;
        Ok(database)
    }

    /// The database file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The schema version of the file (may be higher than this build's own,
    /// after a rollback; see [`super::SCHEMA_MAJOR`]).
    ///
    /// # Errors
    ///
    /// [`PersistenceError::Sqlite`] if it cannot be read.
    pub fn schema_version(&self) -> Result<u32, PersistenceError> {
        schema::version(&self.conn)
    }

    /// The saved accounts.
    #[must_use]
    pub fn accounts(&self) -> SqliteAccountRepository<'_> {
        SqliteAccountRepository::new(self)
    }

    /// The saved settings.
    #[must_use]
    pub fn settings(&self) -> SettingsStore<'_> {
        SettingsStore::new(self)
    }

    /// The jobs.
    #[must_use]
    pub fn jobs(&self) -> JobStore<'_> {
        JobStore::new(self)
    }

    /// The per-message records of restore and migration jobs.
    #[must_use]
    pub fn transfers(&self) -> TransferStore<'_> {
        TransferStore::new(self)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn configure_for_writing(&self) -> Result<(), PersistenceError> {
        let journal: String = self
            .conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
            .map_err(sqlite_error("switch to write-ahead logging"))?;
        if !journal.eq_ignore_ascii_case("wal") {
            return Err(PersistenceError::SchemaInvalid {
                reason: format!("it could not be switched to write-ahead logging (mode is {journal})"),
            });
        }
        self.conn
            .pragma_update(None, "synchronous", "FULL")
            .map_err(sqlite_error("be configured"))
    }

    /// Writes a consistent copy next to the database before it is upgraded.
    fn copy_aside(&self, from_version: u32) -> Result<PathBuf, PersistenceError> {
        let stamp: String = self
            .clock
            .now()
            .to_rfc3339()
            .chars()
            .filter(|c| *c != '-' && *c != ':')
            .collect();
        let base = format!("{DATABASE_FILE}.before-upgrade-v{from_version}-{stamp}");
        let dir = self.path.parent().unwrap_or(Path::new("."));
        for attempt in 1..=MAX_COPY_ATTEMPTS {
            let name = if attempt == 1 {
                base.clone()
            } else {
                format!("{base}-{attempt}")
            };
            let copy = dir.join(name);
            match create_private_file(&copy) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error("create the copy made before upgrading", &copy)(error)),
            }
            // `VACUUM INTO` writes a consistent snapshot, including changes
            // still in the write-ahead log, into the empty owner-only file.
            let target = copy.to_string_lossy().into_owned();
            if let Err(error) = self.conn.execute("VACUUM INTO ?1", [&target]) {
                let _ = fs::remove_file(&copy);
                return Err(sqlite_error("be copied before upgrading")(error));
            }
            return Ok(copy);
        }
        Err(PersistenceError::Io {
            action: "find a free name for the copy made before upgrading",
            path: dir.join(base),
            source: io::Error::from(io::ErrorKind::AlreadyExists),
        })
    }
}

/// Settings that do not write to the file, applied before it is inspected.
fn configure_without_writing(conn: &Connection) -> Result<(), PersistenceError> {
    let failed = || sqlite_error("be configured");
    conn.busy_timeout(BUSY_TIMEOUT).map_err(failed())?;
    for (setting, value) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, true),
    ] {
        conn.set_db_config(setting, value).map_err(failed())?;
    }
    Ok(())
}

/// Turns "this is not a usable database" errors into
/// [`PersistenceError::Unreadable`]; anything else stays a SQLite error.
fn classify(path: &Path, error: rusqlite::Error) -> PersistenceError {
    match error.sqlite_error_code() {
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt | ErrorCode::CannotOpen) => {
            PersistenceError::Unreadable {
                path: path.to_path_buf(),
                reason: error.to_string(),
            }
        }
        _ => sqlite_error("be opened")(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Timestamp;

    #[derive(Debug, Clone, Copy)]
    struct Fixed;
    impl Clock for Fixed {
        fn now(&self) -> Timestamp {
            Timestamp::from_unix_seconds(1_797_609_662).unwrap()
        }
    }

    fn open(dir: &Path) -> AppDatabase {
        AppDatabase::open(dir, Box::new(Fixed)).unwrap()
    }

    #[test]
    fn copies_made_in_the_same_second_get_distinct_names() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path());
        let first = db.copy_aside(1).unwrap();
        let second = db.copy_aside(1).unwrap();
        assert_eq!(
            first.file_name().unwrap(),
            "app.sqlite.before-upgrade-v1-20261218T160102Z"
        );
        assert_eq!(
            second.file_name().unwrap(),
            "app.sqlite.before-upgrade-v1-20261218T160102Z-2"
        );
        // Each copy is a complete, openable database.
        let copy = Connection::open(&second).unwrap();
        assert_eq!(schema::version(&copy).unwrap(), schema::LATEST_SCHEMA_VERSION);
    }

    #[test]
    fn copy_aside_gives_up_after_too_many_names() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path());
        let base = "app.sqlite.before-upgrade-v1-20261218T160102Z";
        fs::write(dir.path().join(base), b"").unwrap();
        for attempt in 2..=MAX_COPY_ATTEMPTS {
            fs::write(dir.path().join(format!("{base}-{attempt}")), b"").unwrap();
        }
        assert!(matches!(db.copy_aside(1), Err(PersistenceError::Io { .. })));
    }

    #[test]
    fn a_failed_copy_leaves_no_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path());
        // VACUUM INTO cannot run inside a transaction.
        db.conn.execute_batch("BEGIN").unwrap();
        assert!(matches!(db.copy_aside(1), Err(PersistenceError::Sqlite { .. })));
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("before-upgrade")
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn debug_names_the_file_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path());
        assert!(format!("{db:?}").contains("app.sqlite"));
        assert_eq!(db.path(), dir.path().join("app.sqlite"));
    }
}
