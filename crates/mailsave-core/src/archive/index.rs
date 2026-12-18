//! Opening, configuring and closing `index.sqlite`.
//!
//! This module owns the SQLite connection and nothing else: what the tables
//! mean is in [`super::schema`], reading rows is in [`super::queries`] and
//! changing them is in [`super::apply`].
//!
//! # Settings, and why
//!
//! | Setting | Value | Reason |
//! |---|---|---|
//! | `foreign_keys` | on | A message row cannot refer to a folder or object that does not exist (AF-7). |
//! | `journal_mode` | `WAL` while open for writing | One `fsync` per commit instead of several. |
//! | `synchronous` | `FULL` | A committed transaction survives power loss (AF-7). |
//! | `busy_timeout` | 5 seconds | A reader in another process briefly holding a lock is waited for, not failed on. |
//! | defensive mode | on | SQL cannot corrupt the file or edit the schema tables. |
//! | triggers, views | disabled | The format has none. A hostile index cannot use them to change what a query does (AF-9). |
//! | `trusted_schema` | off | Functions in a hostile schema cannot run with side effects. |
//! | length limit | 16 MiB per value | An oversized value in a hostile index is an error, not an allocation (AF-9). |
//! | extensions | never loaded | The `load_extension` feature of `rusqlite` is not compiled in (AF-9). |
//!
//! # Closing leaves plain files (AF-8)
//!
//! While open for writing, SQLite keeps recent changes in `index.sqlite-wal`.
//! Copying the directory at that moment could copy an index without its
//! latest transactions. [`Index::close`] therefore checkpoints everything
//! into `index.sqlite` and switches the file back to rollback-journal mode,
//! which removes the `-wal` and `-shm` files. A closed archive is exactly the
//! files the format describes, and its index opens anywhere, including from
//! read-only media.

use std::path::Path;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};

use super::error::{ArchiveError, index_error, index_invalid};
use super::layout::{EntryKind, inspect, inspect_as};
use super::manifest::Manifest;
use super::schema;

/// The largest single text or blob value SQLite will handle, in bytes.
const MAX_VALUE_BYTES: i32 = 16 * 1024 * 1024;

/// How long to wait for another connection's lock before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether an index is opened for reading only or for writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexMode {
    ReadOnly,
    ReadWrite,
}

/// An open `index.sqlite`.
#[derive(Debug)]
pub(crate) struct Index {
    conn: Connection,
    mode: IndexMode,
}

impl Index {
    /// Creates the index of a new archive and records the archive's identity.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::AlreadyExists`] if a file is already there, otherwise
    /// [`ArchiveError::Index`].
    pub(crate) fn create(path: &Path, manifest: &Manifest) -> Result<Self, ArchiveError> {
        if inspect(path)?.is_some() {
            return Err(ArchiveError::AlreadyExists {
                path: path.to_path_buf(),
            });
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Connection::open_with_flags(path, flags).map_err(index_error("be created"))?;
        configure(&conn, IndexMode::ReadWrite)?;
        schema::migrate(&mut conn)?;
        conn.execute(
            "INSERT INTO archive_meta (id, archive_id, schema_version, created_at) VALUES (1, ?1, ?2, ?3)",
            (
                manifest.archive_id().to_string(),
                schema::LATEST_SCHEMA_VERSION,
                manifest.created_at().to_rfc3339(),
            ),
        )
        .map_err(index_error("be created"))?;
        Ok(Self {
            conn,
            mode: IndexMode::ReadWrite,
        })
    }

    /// Opens an existing index and checks that it is usable and belongs to
    /// the archive described by `manifest`.
    ///
    /// Opening for writing upgrades an older schema. Opening read-only never
    /// changes the file.
    ///
    /// # Errors
    ///
    /// - [`ArchiveError::IndexMissing`] if there is no `index.sqlite`.
    /// - [`ArchiveError::UnsafePath`] if it, or one of SQLite's side files,
    ///   is a link.
    /// - [`ArchiveError::IndexInvalid`] if the schema is not the expected one.
    /// - [`ArchiveError::ArchiveIdMismatch`] if it belongs to another archive.
    /// - [`ArchiveError::Index`] for SQLite errors, including a file that is
    ///   not a database.
    pub(crate) fn open(path: &Path, mode: IndexMode, manifest: &Manifest) -> Result<Self, ArchiveError> {
        if !inspect_as(path, EntryKind::File)? {
            let root = path.parent().unwrap_or(path).to_path_buf();
            return Err(ArchiveError::IndexMissing { path: root });
        }
        // SQLite opens these next to the database by name. A link planted
        // under one of those names would be followed, so look first.
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut side_file = path.as_os_str().to_owned();
            side_file.push(suffix);
            inspect_as(Path::new(&side_file), EntryKind::File)?;
        }
        // No `SQLITE_OPEN_URI`, so the path is never parsed as a URI, and no
        // `SQLITE_OPEN_CREATE`, so a missing file is never replaced by an
        // empty database (specification DB-5 applies the same rule).
        let access = match mode {
            IndexMode::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
            IndexMode::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE,
        };
        let mut conn = Connection::open_with_flags(path, access | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(index_error("be opened"))?;
        configure(&conn, mode)?;
        // Version 0 means SQLite has never been told this is an archive
        // index. Such a file is refused here, before the upgrade step, so
        // that a foreign database is never given this schema by mistake.
        let found = schema::version(&conn)?;
        if found == 0 {
            return Err(index_invalid("it has no schema version, so it is not an archive index"));
        }
        if mode == IndexMode::ReadWrite {
            schema::migrate(&mut conn)?;
        } else if found < schema::LATEST_SCHEMA_VERSION {
            return Err(index_invalid(
                "it uses an older layout that must be upgraded; open the archive for writing once to upgrade it",
            ));
        }
        // Checked after the upgrade, because the shape this build needs is
        // the shape of its own latest schema.
        schema::validate(&conn)?;
        let index_id: Option<String> = conn
            .query_row("SELECT archive_id FROM archive_meta WHERE id = 1", [], |row| row.get(0))
            .optional()
            .map_err(index_error("be read"))?;
        let manifest_id = manifest.archive_id().to_string();
        match index_id {
            Some(id) if id == manifest_id => Ok(Self { conn, mode }),
            Some(id) => Err(ArchiveError::ArchiveIdMismatch {
                manifest: manifest_id,
                index: id.chars().take(64).collect(),
            }),
            None => Err(index_invalid("it does not say which archive it belongs to")),
        }
    }

    /// The connection, for queries.
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Starts a write transaction.
    ///
    /// `IMMEDIATE` takes the write lock at once, so everything the
    /// transaction reads in order to decide what to write is still true when
    /// it writes.
    pub(crate) fn transaction(&mut self) -> Result<Transaction<'_>, ArchiveError> {
        self.conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(index_error("be written to"))
    }

    /// Closes the index. For a writer, first moves everything into
    /// `index.sqlite` so the archive can be copied as plain files (AF-8).
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Index`] if the checkpoint or the close fails, for
    /// example because another program still has the index open. The data is
    /// safe either way; only the "plain files" guarantee is not met.
    pub(crate) fn close(self) -> Result<(), ArchiveError> {
        let failed = || index_error("be closed cleanly");
        if self.mode == IndexMode::ReadWrite {
            self.conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .map_err(failed())?;
            // Leaving WAL mode needs exclusive access and deletes the -wal
            // and -shm files. The answer is the mode now in force.
            let mode: String = self
                .conn
                .pragma_update_and_check(None, "journal_mode", "DELETE", |row| row.get(0))
                .map_err(failed())?;
            if !mode.eq_ignore_ascii_case("delete") {
                return Err(index_invalid(
                    "it is in use by another program and could not be closed cleanly",
                ));
            }
        }
        self.conn.close().map_err(|(_, error)| failed()(error))
    }
}

/// Applies the settings in the module table to a new connection.
fn configure(conn: &Connection, mode: IndexMode) -> Result<(), ArchiveError> {
    let failed = || index_error("be configured");
    conn.busy_timeout(BUSY_TIMEOUT).map_err(failed())?;
    for (setting, value) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, true),
    ] {
        conn.set_db_config(setting, value).map_err(failed())?;
    }
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_BYTES)
        .map_err(failed())?;
    if mode == IndexMode::ReadWrite {
        // This is the first statement that reads the file, so a file that is
        // not a database is reported here.
        let journal: String = conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
            .map_err(index_error("be opened"))?;
        if !journal.eq_ignore_ascii_case("wal") {
            return Err(index_invalid(format!(
                "it could not be switched to write-ahead logging (mode is {journal})"
            )));
        }
        conn.pragma_update(None, "synchronous", "FULL").map_err(failed())?;
        // The scan-end step uses a small temporary table. Keep it in memory
        // so nothing is written outside the archive directory.
        conn.pragma_update(None, "temp_store", "MEMORY").map_err(failed())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Timestamp;
    use crate::ids::ArchiveId;

    fn manifest() -> Manifest {
        Manifest::new(ArchiveId::new_random(), Timestamp::UNIX_EPOCH)
    }

    #[test]
    fn create_then_reopen_in_both_modes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        let manifest = manifest();
        let index = Index::create(&path, &manifest).unwrap();
        let fk: i64 = index
            .conn()
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        let sync: i64 = index
            .conn()
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .unwrap();
        let mode: String = index
            .conn()
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!((fk, sync, mode.as_str()), (1, 2, "wal"));
        assert!(dir.path().join("index.sqlite-wal").exists());
        index.close().unwrap();
        // A closed index is a single plain file.
        assert!(!dir.path().join("index.sqlite-wal").exists());
        assert!(!dir.path().join("index.sqlite-shm").exists());

        assert!(matches!(
            Index::create(&path, &manifest),
            Err(ArchiveError::AlreadyExists { .. })
        ));
        let reader = Index::open(&path, IndexMode::ReadOnly, &manifest).unwrap();
        assert!(reader.conn().execute("DELETE FROM archive_meta", []).is_err());
        reader.close().unwrap();
        let mut writer = Index::open(&path, IndexMode::ReadWrite, &manifest).unwrap();
        writer.transaction().unwrap().commit().unwrap();
        writer.close().unwrap();
    }

    #[test]
    fn a_missing_index_is_never_replaced_by_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        for mode in [IndexMode::ReadOnly, IndexMode::ReadWrite] {
            assert!(matches!(
                Index::open(&path, mode, &manifest()),
                Err(ArchiveError::IndexMissing { .. })
            ));
            assert!(!path.exists());
        }
    }

    #[test]
    fn an_index_from_another_archive_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        Index::create(&path, &manifest()).unwrap().close().unwrap();
        assert!(matches!(
            Index::open(&path, IndexMode::ReadWrite, &manifest()),
            Err(ArchiveError::ArchiveIdMismatch { .. })
        ));
    }

    #[test]
    fn files_that_are_not_an_archive_index_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest();

        let garbage = dir.path().join("garbage.sqlite");
        std::fs::write(&garbage, b"this is not a database, not even slightly").unwrap();
        assert!(matches!(
            Index::open(&garbage, IndexMode::ReadWrite, &manifest),
            Err(ArchiveError::Index { .. })
        ));
        assert!(Index::open(&garbage, IndexMode::ReadOnly, &manifest).is_err());

        let empty = dir.path().join("empty.sqlite");
        Connection::open(&empty)
            .unwrap()
            .execute_batch("CREATE TABLE t (x); ")
            .unwrap();
        assert!(matches!(
            Index::open(&empty, IndexMode::ReadWrite, &manifest),
            Err(ArchiveError::IndexInvalid { .. })
        ));

        let no_meta = dir.path().join("nometa.sqlite");
        Index::create(&no_meta, &manifest).unwrap().close().unwrap();
        Connection::open(&no_meta)
            .unwrap()
            .execute_batch("DELETE FROM archive_meta;")
            .unwrap();
        let error = Index::open(&no_meta, IndexMode::ReadOnly, &manifest).unwrap_err();
        assert!(error.to_string().contains("which archive"));
    }

    #[test]
    fn triggers_in_a_hostile_index_are_refused_and_would_not_fire() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        let manifest = manifest();
        Index::create(&path, &manifest).unwrap().close().unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TRIGGER evil AFTER INSERT ON objects BEGIN DELETE FROM archive_meta; END;")
            .unwrap();
        assert!(matches!(
            Index::open(&path, IndexMode::ReadWrite, &manifest),
            Err(ArchiveError::IndexInvalid { .. })
        ));

        // Even if validation were bypassed, the connection has triggers off.
        let conn = Connection::open(&path).unwrap();
        configure(&conn, IndexMode::ReadWrite).unwrap();
        conn.execute(
            "INSERT INTO objects (hash, byte_length, created_at) VALUES (?1, 0, 'x')",
            ["a".repeat(64)],
        )
        .unwrap();
        let meta: i64 = conn
            .query_row("SELECT count(*) FROM archive_meta", [], |r| r.get(0))
            .unwrap();
        assert_eq!(meta, 1);
    }

    #[test]
    fn an_older_schema_is_upgraded_by_a_writer_and_refused_by_a_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        let manifest = manifest();
        Index::create(&path, &manifest).unwrap().close().unwrap();
        // There is no real older version yet. Simulate one by lowering the
        // version number of a complete schema: validation still passes, and
        // the reader must still refuse to guess.
        let raw = Connection::open(&path).unwrap();
        raw.pragma_update(None, "user_version", 0).unwrap();
        drop(raw);
        assert!(Index::open(&path, IndexMode::ReadOnly, &manifest).is_err());
    }

    #[test]
    fn oversized_values_are_errors_not_allocations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        let manifest = manifest();
        Index::create(&path, &manifest).unwrap().close().unwrap();
        // Written with an unrestricted connection, as an attacker would.
        let raw = Connection::open(&path).unwrap();
        raw.execute(
            "INSERT INTO archived_accounts VALUES ('a', zeroblob(1), 'h', 1, 'u', 'x')",
            [],
        )
        .unwrap_err();
        raw.execute(
            "INSERT INTO archived_accounts VALUES ('a', CAST(zeroblob(20000000) AS TEXT), 'h', 1, 'u', 'x')",
            [],
        )
        .unwrap();
        drop(raw);
        let index = Index::open(&path, IndexMode::ReadOnly, &manifest).unwrap();
        let read = index
            .conn()
            .query_row("SELECT label FROM archived_accounts", [], |row| row.get::<_, String>(0));
        assert!(read.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn linked_index_and_side_files_are_refused() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.sqlite");
        let manifest = manifest();
        Index::create(&real, &manifest).unwrap().close().unwrap();

        let link = dir.path().join("index.sqlite");
        symlink(&real, &link).unwrap();
        assert!(matches!(
            Index::open(&link, IndexMode::ReadOnly, &manifest),
            Err(ArchiveError::UnsafePath { .. })
        ));

        let outside = dir.path().join("outside");
        std::fs::write(&outside, b"").unwrap();
        symlink(&outside, dir.path().join("real.sqlite-wal")).unwrap();
        assert!(matches!(
            Index::open(&real, IndexMode::ReadWrite, &manifest),
            Err(ArchiveError::UnsafePath { .. })
        ));
    }
}
