//! The schema of `index.sqlite` and its numbered migrations.
//!
//! The index records everything about an archive that can change: which
//! folders exist, which occurrence is in which folder, what was seen on the
//! source and when. The message bytes are not in it; they are the `.eml`
//! files, found by hash.
//!
//! # Versioning rules
//!
//! - The schema version is SQLite's `user_version`, repeated in
//!   `archive_meta.schema_version` for people reading with `sqlite3`.
//! - A migration is a numbered SQL script. Migrations are applied in order,
//!   each in its own transaction together with the version bump, so an
//!   interrupted upgrade leaves the previous version intact.
//! - Within format version 1 every migration MUST be additive: new tables,
//!   new indexes, new columns that are nullable or have a default
//!   (specification RP-7). That is what allows an older build, after a
//!   rollback, to keep using an index a newer build has upgraded. It is also
//!   why this build accepts an index whose version is higher than
//!   [`LATEST_SCHEMA_VERSION`] and simply leaves the version alone.
//! - A change that is not additive needs a new `format_version` in the
//!   manifest, which older builds refuse to write (AF-2).
//!
//! # Conventions
//!
//! Tables are `STRICT`, so SQLite enforces column types. Timestamps are UTC
//! text (`2026-12-18T16:01:02Z`). Booleans are 0 or 1. Every value written
//! by the app is passed as a bound parameter.

use rusqlite::Connection;

use super::error::{ArchiveError, index_error, index_invalid};

/// The newest schema version this build creates.
pub const LATEST_SCHEMA_VERSION: u32 = 1;

/// Version 1: the tables of the specification's logical schema.
pub(crate) const MIGRATION_1: &str = r"
CREATE TABLE archive_meta (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    archive_id      TEXT    NOT NULL,
    schema_version  INTEGER NOT NULL,
    created_at      TEXT    NOT NULL
) STRICT;

CREATE TABLE archived_accounts (
    id               TEXT    PRIMARY KEY,
    label            TEXT    NOT NULL,
    source_host      TEXT    NOT NULL,
    source_port      INTEGER NOT NULL CHECK (source_port BETWEEN 0 AND 65535),
    source_username  TEXT    NOT NULL,
    created_at       TEXT    NOT NULL
) STRICT;

CREATE TABLE folders (
    id                 INTEGER PRIMARY KEY,
    account_id         TEXT    NOT NULL REFERENCES archived_accounts (id),
    wire_name          BLOB    NOT NULL,
    display_name       TEXT    NOT NULL,
    delimiter          TEXT,
    attributes         TEXT    NOT NULL,
    special_use        TEXT,
    local_uidvalidity  INTEGER NOT NULL CHECK (local_uidvalidity BETWEEN 1 AND 4294967295),
    next_local_uid     INTEGER NOT NULL CHECK (next_local_uid BETWEEN 1 AND 4294967296),
    created_at         TEXT    NOT NULL,
    UNIQUE (account_id, wire_name)
) STRICT;

CREATE TABLE objects (
    hash         TEXT    PRIMARY KEY CHECK (length(hash) = 64 AND hash NOT GLOB '*[^0-9a-f]*'),
    byte_length  INTEGER NOT NULL CHECK (byte_length >= 0),
    created_at   TEXT    NOT NULL
) STRICT;

CREATE TABLE messages (
    id                    INTEGER PRIMARY KEY,
    folder_id             INTEGER NOT NULL REFERENCES folders (id),
    object_hash           TEXT    NOT NULL REFERENCES objects (hash),
    local_uid             INTEGER NOT NULL CHECK (local_uid BETWEEN 1 AND 4294967295),
    source_epoch          INTEGER NOT NULL CHECK (source_epoch BETWEEN 0 AND 4294967295),
    source_uid            INTEGER NOT NULL CHECK (source_uid BETWEEN 1 AND 4294967295),
    internal_date         TEXT    NOT NULL,
    internal_date_origin  TEXT    NOT NULL CHECK (internal_date_origin IN ('server', 'date_header', 'fetch_time')),
    flags                 TEXT    NOT NULL,
    message_id_hint       TEXT,
    first_seen_at         TEXT    NOT NULL,
    last_seen_at          TEXT    NOT NULL,
    source_presence       TEXT    NOT NULL CHECK (source_presence IN ('present', 'absent')),
    stored_by_run         TEXT    NOT NULL REFERENCES backup_runs (id),
    UNIQUE (folder_id, local_uid)
) STRICT;

CREATE INDEX messages_by_object ON messages (object_hash);
CREATE INDEX messages_by_run ON messages (stored_by_run, folder_id);

CREATE TABLE source_observations (
    folder_id     INTEGER NOT NULL REFERENCES folders (id),
    source_epoch  INTEGER NOT NULL CHECK (source_epoch BETWEEN 0 AND 4294967295),
    source_uid    INTEGER NOT NULL CHECK (source_uid BETWEEN 1 AND 4294967295),
    message_id    INTEGER NOT NULL REFERENCES messages (id),
    observed_at   TEXT    NOT NULL,
    PRIMARY KEY (folder_id, source_epoch, source_uid)
) STRICT;

CREATE INDEX source_observations_by_message ON source_observations (message_id);

CREATE TABLE backup_runs (
    id                  TEXT    PRIMARY KEY,
    sequence            INTEGER NOT NULL UNIQUE CHECK (sequence >= 1),
    account_id          TEXT    NOT NULL REFERENCES archived_accounts (id),
    started_at          TEXT    NOT NULL,
    finished_at         TEXT,
    scope               TEXT    NOT NULL CHECK (scope IN ('all_selectable', 'selected_folders')),
    status              TEXT    NOT NULL CHECK (status IN
                            ('running', 'completed', 'completed_with_warnings', 'failed', 'cancelled', 'interrupted')),
    inventory_complete  INTEGER NOT NULL DEFAULT 0 CHECK (inventory_complete IN (0, 1)),
    messages_stored     INTEGER NOT NULL DEFAULT 0,
    bytes_stored        INTEGER NOT NULL DEFAULT 0,
    messages_present    INTEGER NOT NULL DEFAULT 0,
    messages_absent     INTEGER NOT NULL DEFAULT 0,
    messages_failed     INTEGER NOT NULL DEFAULT 0,
    warnings            TEXT    NOT NULL DEFAULT '[]',
    security_profile    TEXT    NOT NULL
) STRICT;

CREATE TABLE backup_run_folders (
    run_id            TEXT    NOT NULL REFERENCES backup_runs (id),
    folder_id         INTEGER NOT NULL REFERENCES folders (id),
    captured_epoch    INTEGER NOT NULL CHECK (captured_epoch BETWEEN 0 AND 4294967295),
    uid_count         INTEGER NOT NULL DEFAULT 0,
    lowest_uid        INTEGER,
    highest_uid       INTEGER,
    status            TEXT    NOT NULL CHECK (status IN ('scanning', 'completed', 'failed', 'interrupted')),
    messages_stored   INTEGER NOT NULL DEFAULT 0,
    bytes_stored      INTEGER NOT NULL DEFAULT 0,
    messages_present  INTEGER NOT NULL DEFAULT 0,
    messages_absent   INTEGER NOT NULL DEFAULT 0,
    messages_failed   INTEGER NOT NULL DEFAULT 0,
    error             TEXT,
    PRIMARY KEY (run_id, folder_id)
) STRICT;
";

/// Every migration, in order. Entry `i` upgrades version `i` to `i + 1`.
const MIGRATIONS: &[&str] = &[MIGRATION_1];

/// The tables and columns this build reads and writes. Used to check that an
/// opened index really has them before any query trusts it.
const REQUIRED_COLUMNS: &[(&str, &[&str])] = &[
    ("archive_meta", &["id", "archive_id", "schema_version", "created_at"]),
    (
        "archived_accounts",
        &[
            "id",
            "label",
            "source_host",
            "source_port",
            "source_username",
            "created_at",
        ],
    ),
    (
        "folders",
        &[
            "id",
            "account_id",
            "wire_name",
            "display_name",
            "delimiter",
            "attributes",
            "special_use",
            "local_uidvalidity",
            "next_local_uid",
            "created_at",
        ],
    ),
    ("objects", &["hash", "byte_length", "created_at"]),
    (
        "messages",
        &[
            "id",
            "folder_id",
            "object_hash",
            "local_uid",
            "source_epoch",
            "source_uid",
            "internal_date",
            "internal_date_origin",
            "flags",
            "message_id_hint",
            "first_seen_at",
            "last_seen_at",
            "source_presence",
            "stored_by_run",
        ],
    ),
    (
        "source_observations",
        &["folder_id", "source_epoch", "source_uid", "message_id", "observed_at"],
    ),
    (
        "backup_runs",
        &[
            "id",
            "sequence",
            "account_id",
            "started_at",
            "finished_at",
            "scope",
            "status",
            "inventory_complete",
            "messages_stored",
            "bytes_stored",
            "messages_present",
            "messages_absent",
            "messages_failed",
            "warnings",
            "security_profile",
        ],
    ),
    (
        "backup_run_folders",
        &[
            "run_id",
            "folder_id",
            "captured_epoch",
            "uid_count",
            "lowest_uid",
            "highest_uid",
            "status",
            "messages_stored",
            "bytes_stored",
            "messages_present",
            "messages_absent",
            "messages_failed",
            "error",
        ],
    ),
];

/// Reads the schema version (`PRAGMA user_version`).
pub(crate) fn version(conn: &Connection) -> Result<u32, ArchiveError> {
    let raw: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(index_error("report its version"))?;
    u32::try_from(raw).map_err(|_| index_invalid(format!("its schema version is {raw}")))
}

/// Brings the schema up to [`LATEST_SCHEMA_VERSION`].
///
/// Each step runs in one transaction with its version bump. An index that is
/// already at or beyond the latest version is left exactly as it is.
///
/// # Errors
///
/// [`ArchiveError::Index`] if a script fails; the failed step is rolled back.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), ArchiveError> {
    let current = version(conn)?;
    for (step, script) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let target = step + 1;
        let tx = conn.transaction().map_err(index_error("be upgraded"))?;
        tx.execute_batch(script).map_err(index_error("be upgraded"))?;
        // Absent on a brand new index, whose single row is inserted right
        // after the first migration; then this updates nothing.
        tx.execute("UPDATE archive_meta SET schema_version = ?1", [target as i64])
            .map_err(index_error("be upgraded"))?;
        tx.pragma_update(None, "user_version", target as i64)
            .map_err(index_error("be upgraded"))?;
        tx.commit().map_err(index_error("be upgraded"))?;
    }
    Ok(())
}

/// Checks that an opened index has the shape this build relies on.
///
/// An index is untrusted input (AF-9). This refuses one that lacks a required
/// table or column, has a view or other object standing in for a table, or
/// contains triggers or views at all: the format defines none, and they are
/// the classic way to make a harmless-looking query do something else.
///
/// # Errors
///
/// [`ArchiveError::IndexInvalid`] naming the first problem found.
pub(crate) fn validate(conn: &Connection) -> Result<(), ArchiveError> {
    let read = || index_error("be inspected");
    let schema_version = version(conn)?;
    if schema_version == 0 {
        return Err(index_invalid("it has no schema version, so it is not an archive index"));
    }
    let extras: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type IN ('trigger', 'view')",
            [],
            |row| row.get(0),
        )
        .map_err(read())?;
    if extras > 0 {
        return Err(index_invalid(
            "it contains triggers or views, which the format does not allow",
        ));
    }
    for (table, columns) in REQUIRED_COLUMNS {
        let is_table: bool = conn
            .query_row(
                "SELECT count(*) = 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .map_err(read())?;
        if !is_table {
            return Err(index_invalid(format!("the table {table} is missing")));
        }
        let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1)").map_err(read())?;
        let present: Vec<String> = statement
            .query_map([table], |row| row.get(0))
            .and_then(Iterator::collect)
            .map_err(read())?;
        if let Some(missing) = columns
            .iter()
            .find(|column| !present.iter().any(|name| name == *column))
        {
            return Err(index_invalid(format!("the column {table}.{missing} is missing")));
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
        let mut conn = memory();
        assert_eq!(version(&conn).unwrap(), 0);
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
        validate(&conn).unwrap();
        // A second call has nothing to do and must not fail on "table exists".
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
    }

    #[test]
    fn a_newer_additive_schema_is_accepted_and_left_alone() {
        let mut conn = memory();
        migrate(&mut conn).unwrap();
        conn.execute_batch(
            "ALTER TABLE messages ADD COLUMN future_note TEXT;
             CREATE TABLE future_table (x INTEGER) STRICT;
             PRAGMA user_version = 7;",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn).unwrap(), 7);
        validate(&conn).unwrap();
    }

    #[test]
    fn validate_rejects_a_foreign_or_tampered_schema() {
        let conn = memory();
        assert!(validate(&conn).unwrap_err().to_string().contains("no schema version"));

        let mut conn = memory();
        migrate(&mut conn).unwrap();
        conn.execute_batch("CREATE TRIGGER t AFTER INSERT ON objects BEGIN DELETE FROM messages; END;")
            .unwrap();
        assert!(validate(&conn).unwrap_err().to_string().contains("triggers or views"));

        let mut conn = memory();
        migrate(&mut conn).unwrap();
        conn.execute_batch("DROP TABLE source_observations;").unwrap();
        assert!(
            validate(&conn)
                .unwrap_err()
                .to_string()
                .contains("source_observations is missing")
        );

        let mut conn = memory();
        migrate(&mut conn).unwrap();
        conn.execute_batch("ALTER TABLE objects DROP COLUMN created_at;")
            .unwrap();
        assert!(
            validate(&conn)
                .unwrap_err()
                .to_string()
                .contains("objects.created_at is missing")
        );

        // A view with a table's name, standing in for it.
        let mut conn = memory();
        migrate(&mut conn).unwrap();
        conn.execute_batch("DROP TABLE backup_run_folders; CREATE VIEW backup_run_folders AS SELECT 1 AS run_id;")
            .unwrap();
        assert!(validate(&conn).is_err());
    }

    #[test]
    fn constraints_reject_malformed_rows() {
        let mut conn = memory();
        migrate(&mut conn).unwrap();
        let bad_hash = conn.execute(
            "INSERT INTO objects (hash, byte_length, created_at) VALUES ('../../etc/passwd', 1, 'x')",
            [],
        );
        assert!(bad_hash.is_err());
        let upper = "A".repeat(64);
        assert!(
            conn.execute(
                "INSERT INTO objects (hash, byte_length, created_at) VALUES (?1, 1, 'x')",
                [&upper]
            )
            .is_err()
        );
        // STRICT: text is not accepted in an integer column.
        let wrong_type = conn.execute(
            "INSERT INTO objects (hash, byte_length, created_at) VALUES (?1, 'many', 'x')",
            ["a".repeat(64)],
        );
        assert!(wrong_type.is_err());
        assert!(
            conn.execute("INSERT INTO archive_meta VALUES (2, 'x', 1, 'x')", [])
                .is_err()
        );
    }

    #[test]
    fn a_negative_user_version_is_reported() {
        let conn = memory();
        conn.pragma_update(None, "user_version", -5).unwrap();
        assert!(matches!(version(&conn), Err(ArchiveError::IndexInvalid { .. })));
    }
}
