//! The application database's tables and numbered migrations.
//!
//! # Two version numbers, and why
//!
//! A release can be rolled back (specification RP-6), so an older build may
//! open a database that a newer build has already upgraded. RP-7 makes that
//! safe with one rule: within a major version, migrations only ever *add*
//! (new tables, new indexes, new columns that are nullable or have a
//! default). Old code never notices what it does not read.
//!
//! - The **schema version** is SQLite's `user_version`: how many numbered
//!   migrations have run. A build meeting a higher number than it knows
//!   uses the database as it is and changes nothing about its layout.
//! - The **major version** is `app_meta.schema_major`. It changes only for
//!   a change that is not additive. A build meeting a higher major than it
//!   knows stops with [`PersistenceError::NewerSchema`] and changes nothing.
//!
//! # Rules for writing a migration
//!
//! - Append a script to [`MIGRATIONS`]; never edit one that has shipped.
//! - Additive only, unless [`SCHEMA_MAJOR`] is raised at the same time.
//! - No `CHECK` constraints that list allowed values (profile names, auth
//!   modes): SQLite cannot change a constraint without rebuilding the
//!   table, which is not additive. Those rules live in the Rust types, and
//!   rows are validated through them on every load.
//! - Each migration runs in one `IMMEDIATE` transaction with its version
//!   bump, after re-reading the version inside that transaction. Two
//!   processes upgrading at once therefore cannot apply a step twice, and an
//!   interrupted upgrade leaves the previous version intact.
//!
//! Before any migration of an existing database, the caller copies it aside
//! ([`super::database`] does this; RP-7).
//!
//! # Conventions
//!
//! Tables are `STRICT`. Timestamps are UTC text (`2026-12-18T16:01:02Z`).
//! Every value is a bound parameter.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::error::{PersistenceError, sqlite_error};
use crate::clock::Timestamp;

/// The major layout version this build understands and writes.
///
/// It changes only for a change that is not additive. A database with a
/// higher major version is refused with [`PersistenceError::NewerSchema`]
/// and left untouched. A database with the same major version but a higher
/// [`LATEST_SCHEMA_VERSION`] (written by a newer build before a rollback) is
/// used as it is, because within a major version migrations only add
/// tables and columns (specification RP-7).
pub const SCHEMA_MAJOR: u32 = 1;

/// The newest schema version (number of migrations) this build creates.
pub const LATEST_SCHEMA_VERSION: u32 = 5;

/// Version 1: the database's identity and saved accounts (milestone M1).
const MIGRATION_1: &str = r"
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
";

/// Version 2: settings (milestone M1).
///
/// Settings could have been part of version 1. They are a second step so
/// that the upgrade path, including the copy made before it, is exercised
/// by real migrations from the first release on rather than first meeting
/// users in a later one.
const MIGRATION_2: &str = r"
CREATE TABLE settings (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  TEXT NOT NULL
) STRICT;
";

/// Every migration, in order. Entry `i` upgrades version `i` to `i + 1`.
/// Version 3: jobs (specification section 11), as far as backup needs them.
///
/// `jobs` holds one row per job with its plan and final report as JSON
/// text. `job_folders` holds one row per folder of a job, written when the
/// folder is finished. There is no per-message table: for a backup the
/// archive records each message in the transaction that stores it and is
/// the authority (DB-3, ADR 0005).
const MIGRATION_3: &str = r"
CREATE TABLE jobs (
    id                TEXT    PRIMARY KEY,
    kind              TEXT    NOT NULL,
    state             TEXT    NOT NULL,
    account_id        TEXT    NOT NULL,
    account_name      TEXT    NOT NULL,
    archive_path      TEXT    NOT NULL,
    plan              TEXT,
    queue_position    INTEGER,
    requested_action  TEXT,
    heartbeat_at      TEXT,
    created_at        TEXT    NOT NULL,
    updated_at        TEXT    NOT NULL,
    started_at        TEXT,
    finished_at       TEXT,
    summary           TEXT,
    archive_run_id    TEXT,
    error_code        TEXT,
    error_message     TEXT
) STRICT;

CREATE INDEX jobs_by_state ON jobs (state);

CREATE TABLE job_folders (
    job_id           TEXT    NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    ordinal          INTEGER NOT NULL,
    wire_name        BLOB    NOT NULL,
    display_name     TEXT    NOT NULL,
    state            TEXT    NOT NULL,
    source_epoch     INTEGER,
    discovered       INTEGER NOT NULL DEFAULT 0,
    stored           INTEGER NOT NULL DEFAULT 0,
    already_present  INTEGER NOT NULL DEFAULT 0,
    rebound          INTEGER NOT NULL DEFAULT 0,
    flags_updated    INTEGER NOT NULL DEFAULT 0,
    vanished         INTEGER NOT NULL DEFAULT 0,
    failed           INTEGER NOT NULL DEFAULT 0,
    skipped          INTEGER NOT NULL DEFAULT 0,
    bytes_stored     INTEGER NOT NULL DEFAULT 0,
    error            TEXT,
    updated_at       TEXT    NOT NULL,
    PRIMARY KEY (job_id, ordinal)
) STRICT;
";

/// Version 4: per-message state for restore and migration (milestone M3,
/// specification 9.5 and section 11).
///
/// `job_items` holds what one job did with one archived message; a row is
/// written before the `APPEND` it describes. `transfer_mappings` holds
/// where each archived message now lives at a destination, across jobs.
/// See `persistence::transfers` for the states and the reasoning.
///
/// The two unique constraints of `transfer_mappings` are ID-2: one place
/// per occurrence and destination folder (the primary key), and one
/// occurrence per destination message within a source-to-destination
/// relationship.
const MIGRATION_4: &str = r"
CREATE TABLE job_items (
    id                   INTEGER PRIMARY KEY,
    job_id               TEXT    NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    folder_ordinal       INTEGER NOT NULL,
    source_folder        BLOB    NOT NULL,
    source_uid_validity  INTEGER NOT NULL,
    source_local_uid     INTEGER NOT NULL,
    object_hash          TEXT    NOT NULL,
    byte_length          INTEGER NOT NULL,
    state                TEXT    NOT NULL,
    destination_folder   BLOB    NOT NULL,
    destination_epoch    INTEGER,
    destination_uid      INTEGER,
    boundary_uid         INTEGER,
    attempt_id           TEXT,
    attempts             INTEGER NOT NULL DEFAULT 0,
    verification_level   INTEGER,
    error_code           TEXT,
    error_message        TEXT,
    created_at           TEXT    NOT NULL,
    updated_at           TEXT    NOT NULL,
    UNIQUE (job_id, source_folder, source_uid_validity, source_local_uid)
) STRICT;

CREATE INDEX job_items_by_state ON job_items (job_id, state);

CREATE TABLE transfer_mappings (
    archive_id              TEXT    NOT NULL,
    source_account_id       TEXT    NOT NULL,
    source_folder           BLOB    NOT NULL,
    source_uid_validity     INTEGER NOT NULL,
    source_local_uid        INTEGER NOT NULL,
    destination_account_id  TEXT    NOT NULL,
    destination_folder      BLOB    NOT NULL,
    destination_epoch       INTEGER NOT NULL,
    destination_uid         INTEGER NOT NULL,
    object_hash             TEXT    NOT NULL,
    origin                  TEXT    NOT NULL,
    flags_set               TEXT,
    verification_level      INTEGER NOT NULL DEFAULT 0,
    verified_at             TEXT,
    job_id                  TEXT    NOT NULL,
    created_at              TEXT    NOT NULL,
    updated_at              TEXT    NOT NULL,
    PRIMARY KEY (archive_id, source_account_id, source_folder, source_uid_validity, source_local_uid,
                 destination_account_id, destination_folder),
    UNIQUE (archive_id, source_account_id, destination_account_id, destination_folder, destination_epoch,
            destination_uid)
) STRICT;
";

/// Version 5 (M4, flag sync): what the destination showed as a message's
/// flags when MailSave last looked, next to `flags_set`, which is what
/// MailSave last asked for. The two differ on a server that cannot keep a
/// keyword. A later run compares the destination's flags with this
/// column: if they still match, nobody else has touched the message and
/// its flags may follow the source's (FS-2).
///
/// Additive, as every migration within a major version must be (RP-7): an
/// older build ignores the column.
const MIGRATION_5: &str = r"
ALTER TABLE transfer_mappings ADD COLUMN flags_seen TEXT;
";

const MIGRATIONS: &[&str] = &[MIGRATION_1, MIGRATION_2, MIGRATION_3, MIGRATION_4, MIGRATION_5];

/// The tables and columns this build reads and writes.
const REQUIRED_COLUMNS: &[(&str, &[&str])] = &[
    ("app_meta", &["id", "schema_major", "created_at"]),
    (
        "accounts",
        &[
            "id",
            "display_name",
            "email_label",
            "host",
            "port",
            "security_profile",
            "tls_wrapping",
            "pinned_fingerprint",
            "acknowledged_at",
            "username",
            "auth_mode",
            "oauth_tenant_id",
            "oauth_client_id",
            "secret_storage",
            "last_test_at",
            "last_test_outcome",
            "last_test_phase",
            "created_at",
            "updated_at",
        ],
    ),
    ("settings", &["key", "value", "updated_at"]),
    (
        "jobs",
        &[
            "id",
            "kind",
            "state",
            "account_id",
            "account_name",
            "archive_path",
            "plan",
            "queue_position",
            "requested_action",
            "heartbeat_at",
            "created_at",
            "updated_at",
            "started_at",
            "finished_at",
            "summary",
            "archive_run_id",
            "error_code",
            "error_message",
        ],
    ),
    (
        "job_folders",
        &[
            "job_id",
            "ordinal",
            "wire_name",
            "display_name",
            "state",
            "source_epoch",
            "discovered",
            "stored",
            "already_present",
            "rebound",
            "flags_updated",
            "vanished",
            "failed",
            "skipped",
            "bytes_stored",
            "error",
            "updated_at",
        ],
    ),
    (
        "job_items",
        &[
            "id",
            "job_id",
            "folder_ordinal",
            "source_folder",
            "source_uid_validity",
            "source_local_uid",
            "object_hash",
            "byte_length",
            "state",
            "destination_folder",
            "destination_epoch",
            "destination_uid",
            "boundary_uid",
            "attempt_id",
            "attempts",
            "verification_level",
            "error_code",
            "error_message",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "transfer_mappings",
        &[
            "archive_id",
            "source_account_id",
            "source_folder",
            "source_uid_validity",
            "source_local_uid",
            "destination_account_id",
            "destination_folder",
            "destination_epoch",
            "destination_uid",
            "object_hash",
            "origin",
            "flags_set",
            "flags_seen",
            "verification_level",
            "verified_at",
            "job_id",
            "created_at",
            "updated_at",
        ],
    ),
];

/// What [`inspect`] found in a database before anything was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// A database with no tables at all: one MailSave just created, or one
    /// whose first migration was interrupted. Safe to set up from scratch.
    Empty,
    /// A MailSave database at this schema version.
    Version(u32),
}

/// Reads the schema version (`PRAGMA user_version`).
pub(crate) fn version(conn: &Connection) -> Result<u32, PersistenceError> {
    let raw: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sqlite_error("report its version"))?;
    u32::try_from(raw).map_err(|_| PersistenceError::SchemaInvalid {
        reason: format!("its schema version is {raw}"),
    })
}

/// Decides, without writing anything, whether this build may use the
/// database: it must be empty, or a MailSave database of a major version
/// this build understands.
///
/// # Errors
///
/// - [`PersistenceError::NotOurs`] (reported by the caller with the path)
///   is signalled as `Ok(None)`.
/// - [`PersistenceError::NewerSchema`] for a higher major version.
/// - SQLite errors, including "not a database", for the caller to classify.
pub(crate) fn inspect(conn: &Connection) -> Result<Option<Found>, PersistenceError> {
    let found = version(conn)?;
    if found == 0 {
        let objects: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))
            .map_err(sqlite_error("be inspected"))?;
        return Ok((objects == 0).then_some(Found::Empty));
    }
    let has_meta: bool = conn
        .query_row(
            "SELECT count(*) = 1 FROM sqlite_schema WHERE type = 'table' AND name = 'app_meta'",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_error("be inspected"))?;
    if !has_meta {
        return Ok(None);
    }
    let major: Option<i64> = conn
        .query_row("SELECT schema_major FROM app_meta WHERE id = 1", [], |row| row.get(0))
        .optional()
        .map_err(sqlite_error("be inspected"))?;
    let Some(major) = major else {
        return Ok(None);
    };
    let supported = i64::from(SCHEMA_MAJOR);
    if major > supported {
        return Err(PersistenceError::NewerSchema {
            found: u32::try_from(major).unwrap_or(u32::MAX),
            supported: SCHEMA_MAJOR,
        });
    }
    if major < 1 {
        return Ok(None);
    }
    Ok(Some(Found::Version(found)))
}

/// Runs every migration this database has not had yet.
///
/// `now` is recorded as the database's creation time when migration 1 runs.
///
/// # Errors
///
/// [`PersistenceError::Sqlite`] if a step fails; that step is rolled back.
pub(crate) fn migrate(conn: &Connection, now: Timestamp) -> Result<(), PersistenceError> {
    migrate_to(conn, LATEST_SCHEMA_VERSION, now)
}

/// Runs the migrations up to and including version `target`. Only tests use
/// a target other than [`LATEST_SCHEMA_VERSION`], to build a database as an
/// older build left it.
pub(crate) fn migrate_to(conn: &Connection, target: u32, now: Timestamp) -> Result<(), PersistenceError> {
    for (step, script) in MIGRATIONS.iter().enumerate().take(target as usize) {
        let target = step + 1;
        let failed = || sqlite_error("be upgraded");
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(failed())?;
        // Re-read inside the write lock: another process may have done it.
        if version(&tx)? as usize >= target {
            continue;
        }
        tx.execute_batch(script).map_err(failed())?;
        if target == 1 {
            tx.execute(
                "INSERT INTO app_meta (id, schema_major, created_at) VALUES (1, ?1, ?2)",
                (SCHEMA_MAJOR, now.to_rfc3339()),
            )
            .map_err(failed())?;
        }
        tx.pragma_update(None, "user_version", target as i64)
            .map_err(failed())?;
        tx.commit().map_err(failed())?;
    }
    Ok(())
}

/// Checks that the tables and columns this build uses are all there.
///
/// # Errors
///
/// [`PersistenceError::SchemaInvalid`] naming the first missing piece.
pub(crate) fn validate(conn: &Connection) -> Result<(), PersistenceError> {
    let read = || sqlite_error("be inspected");
    for (table, columns) in REQUIRED_COLUMNS {
        let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1)").map_err(read())?;
        let present: Vec<String> = statement
            .query_map([table], |row| row.get(0))
            .and_then(Iterator::collect)
            .map_err(read())?;
        if present.is_empty() {
            return Err(PersistenceError::SchemaInvalid {
                reason: format!("the table {table} is missing"),
            });
        }
        if let Some(missing) = columns
            .iter()
            .find(|column| !present.iter().any(|name| name == *column))
        {
            return Err(PersistenceError::SchemaInvalid {
                reason: format!("the column {table}.{missing} is missing"),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    #[test]
    fn migrate_creates_the_schema_and_is_idempotent() {
        let conn = memory();
        assert_eq!(inspect(&conn).unwrap(), Some(Found::Empty));
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
        assert_eq!(inspect(&conn).unwrap(), Some(Found::Version(LATEST_SCHEMA_VERSION)));
        validate(&conn).unwrap();
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        let meta: (i64, String) = conn
            .query_row("SELECT schema_major, created_at FROM app_meta", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(meta, (1, "1970-01-01T00:00:00Z".to_owned()));
    }

    #[test]
    fn an_older_version_is_brought_up_to_date() {
        let conn = memory();
        migrate_to(&conn, 1, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(inspect(&conn).unwrap(), Some(Found::Version(1)));
        assert!(validate(&conn).unwrap_err().to_string().contains("settings is missing"));
        migrate_to(&conn, 2, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(version(&conn).unwrap(), 2);
        assert!(validate(&conn).unwrap_err().to_string().contains("jobs is missing"));
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
        validate(&conn).unwrap();
    }

    #[test]
    fn foreign_and_damaged_layouts_are_not_ours() {
        let conn = memory();
        conn.execute_batch("CREATE TABLE notes (x TEXT);").unwrap();
        assert_eq!(inspect(&conn).unwrap(), None);

        let conn = memory();
        conn.execute_batch("CREATE TABLE notes (x TEXT); PRAGMA user_version = 3;")
            .unwrap();
        assert_eq!(inspect(&conn).unwrap(), None);

        let conn = memory();
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        conn.execute_batch("DELETE FROM app_meta;").unwrap();
        assert_eq!(inspect(&conn).unwrap(), None);

        let conn = memory();
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        conn.execute_batch("UPDATE app_meta SET schema_major = 0;").unwrap();
        assert_eq!(inspect(&conn).unwrap(), None);

        let conn = memory();
        conn.pragma_update(None, "user_version", -1).unwrap();
        assert!(matches!(inspect(&conn), Err(PersistenceError::SchemaInvalid { .. })));
    }

    #[test]
    fn a_newer_major_is_refused() {
        let conn = memory();
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        conn.execute_batch("UPDATE app_meta SET schema_major = 2;").unwrap();
        assert!(matches!(
            inspect(&conn),
            Err(PersistenceError::NewerSchema { found: 2, supported: 1 })
        ));
    }

    #[test]
    fn validate_names_what_is_missing() {
        let conn = memory();
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        conn.execute_batch("ALTER TABLE accounts DROP COLUMN last_test_phase;")
            .unwrap();
        assert!(
            validate(&conn)
                .unwrap_err()
                .to_string()
                .contains("accounts.last_test_phase")
        );
        let conn = memory();
        migrate(&conn, Timestamp::UNIX_EPOCH).unwrap();
        conn.execute_batch("DROP TABLE settings;").unwrap();
        assert!(validate(&conn).unwrap_err().to_string().contains("settings is missing"));
    }
}
