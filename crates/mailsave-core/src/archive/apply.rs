//! Applying journal entries to the index: the only code that changes rows.
//!
//! Every change to an archive's index is first written down as a
//! [`journal::Entry`](super::journal::Entry) and then passed to [`apply`].
//! A normal write applies one entry inside its transaction. A rebuild
//! applies every entry of every journal, in order. Because both go through
//! this one function, an index rebuilt from the journals has the same rows
//! as the index that was lost.
//!
//! # Rules that only matter during a rebuild
//!
//! A journal line is written before its index transaction commits (see
//! [`super::journal`]), so a crash can leave a "void" line for a change the
//! index never made. The interrupted write is retried later, possibly after
//! another write took the same local UID. Replay therefore follows one rule,
//! which is a no-op in normal operation:
//!
//! **The last `message` line for a (folder, local UID) wins.** If it names
//! different bytes than the row already there, that row came from a void
//! line: it is overwritten and its source observations are dropped.
//!
//! This is enough because local UIDs are handed out in order. The UID in a
//! void line is the folder's next UID at the time of the crash, and after a
//! restart it still is, so the very next message stored in that folder gets
//! it and its line supersedes the void one. That next message is either the
//! retry of the interrupted one (the same line again) or a different one
//! (rule above; the retry then follows with a later UID).
//!
//! No message row is ever deleted, in normal operation or in a rebuild. A
//! line that would give one source identity to two different occurrences
//! cannot come from this code; if a damaged journal contains one it is
//! refused like any other line that does not fit.
//!
//! # Errors
//!
//! An entry that does not fit the index (an unknown folder, a scan that was
//! never begun) is reported as [`ArchiveError::InvalidValue`]. A normal
//! write never produces such an entry; a rebuild skips and reports it.

use rusqlite::{Connection, OptionalExtension, params};

use super::error::{ArchiveError, index_error, invalid};
use super::journal::{
    Entry, FlagsEntry, FolderEntry, MessageEntry, OUTCOME_STORED, RunBegin, RunEnd, ScanBegin, ScanEnd,
};
use super::uidset;

/// The run an entry belongs to. In a journal this comes from the file's
/// `run_begin` line; in a normal write, from the open run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunContext {
    pub(crate) run_id: String,
    pub(crate) account_id: String,
}

fn write_error(error: rusqlite::Error) -> ArchiveError {
    index_error("be updated")(error)
}

fn misfit(reason: &str) -> ArchiveError {
    invalid("journal entry", reason)
}

fn to_i64(value: u64) -> Result<i64, ArchiveError> {
    i64::try_from(value).map_err(|_| misfit("a number is out of range"))
}

/// Applies one entry to the index.
///
/// The caller provides the transaction (or savepoint); this function never
/// commits.
///
/// # Errors
///
/// [`ArchiveError::InvalidValue`] if the entry does not fit the index, and
/// [`ArchiveError::Index`] if SQLite rejects a statement.
pub(crate) fn apply(conn: &Connection, ctx: &RunContext, entry: &Entry) -> Result<(), ArchiveError> {
    match entry {
        Entry::RunBegin(e) => run_begin(conn, e),
        Entry::Folder(e) => folder(conn, ctx, e),
        Entry::ScanBegin(e) => scan_begin(conn, ctx, e),
        Entry::Message(e) => message(conn, ctx, e),
        Entry::Flags(e) => flags(conn, ctx, e),
        Entry::ScanEnd(e) => scan_end(conn, ctx, e),
        Entry::RunEnd(e) => run_end(conn, ctx, e),
    }
}

fn run_begin(conn: &Connection, e: &RunBegin) -> Result<(), ArchiveError> {
    // The account row is created by the first run that backs the account up
    // and refreshed by later ones, so the label and endpoint shown are the
    // ones most recently used.
    conn.execute(
        "INSERT INTO archived_accounts (id, label, source_host, source_port, source_username, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (id) DO UPDATE SET label = excluded.label, source_host = excluded.source_host,
             source_port = excluded.source_port, source_username = excluded.source_username",
        params![
            e.account.id,
            e.account.label,
            e.account.host,
            e.account.port,
            e.account.username,
            e.started_at
        ],
    )
    .map_err(write_error)?;
    conn.execute(
        "INSERT INTO backup_runs (id, sequence, account_id, started_at, scope, status, security_profile)
         VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6)",
        params![
            e.run_id,
            to_i64(e.sequence)?,
            e.account.id,
            e.started_at,
            e.scope,
            e.security_profile
        ],
    )
    .map_err(write_error)?;
    Ok(())
}

/// Finds a folder of the run's account by the hex form of its wire name.
fn folder_id(conn: &Connection, ctx: &RunContext, wire_name_hex: &str) -> Result<i64, ArchiveError> {
    let wire_name = crate::hex::decode(wire_name_hex).ok_or_else(|| misfit("the folder name is not hex"))?;
    conn.query_row(
        "SELECT id FROM folders WHERE account_id = ?1 AND wire_name = ?2",
        params![ctx.account_id, wire_name],
        |row| row.get(0),
    )
    .optional()
    .map_err(write_error)?
    .ok_or_else(|| misfit("it refers to a folder that has no folder line before it"))
}

fn folder(conn: &Connection, ctx: &RunContext, e: &FolderEntry) -> Result<(), ArchiveError> {
    let wire_name = crate::hex::decode(&e.wire_name_hex).ok_or_else(|| misfit("the folder name is not hex"))?;
    // On conflict the UIDVALIDITY and the UID counter are left alone: they
    // belong to the folder for life (AF-6).
    conn.execute(
        "INSERT INTO folders (account_id, wire_name, display_name, delimiter, attributes, special_use,
                              local_uidvalidity, next_local_uid, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8)
         ON CONFLICT (account_id, wire_name) DO UPDATE SET display_name = excluded.display_name,
             delimiter = excluded.delimiter, attributes = excluded.attributes, special_use = excluded.special_use",
        params![
            ctx.account_id,
            wire_name,
            e.display_name,
            e.delimiter,
            e.attributes.join(" "),
            e.special_use,
            e.local_uidvalidity,
            e.observed_at
        ],
    )
    .map_err(write_error)?;
    Ok(())
}

fn scan_begin(conn: &Connection, ctx: &RunContext, e: &ScanBegin) -> Result<(), ArchiveError> {
    let folder = folder_id(conn, ctx, &e.wire_name_hex)?;
    conn.execute(
        "INSERT INTO backup_run_folders (run_id, folder_id, captured_epoch, status) VALUES (?1, ?2, ?3, 'scanning')",
        params![ctx.run_id, folder, e.source_epoch],
    )
    .map_err(write_error)?;
    Ok(())
}

fn message(conn: &Connection, ctx: &RunContext, e: &MessageEntry) -> Result<(), ArchiveError> {
    let folder = folder_id(conn, ctx, &e.wire_name_hex)?;
    let flags = e.flags.join(" ");
    // A `stored` line makes this run the one that stored the occurrence. A
    // `rebound` line leaves the original run in place.
    let stored = e.outcome == OUTCOME_STORED;

    // The object row comes first: the message row's foreign key needs it.
    // The file itself was made durable before this entry was ever built.
    conn.execute(
        "INSERT INTO objects (hash, byte_length, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (hash) DO NOTHING",
        params![e.object_hash, to_i64(e.byte_length)?, e.observed_at],
    )
    .map_err(write_error)?;

    // A source identity belongs to exactly one occurrence (ID-2).
    let claimed_by: Option<i64> = conn
        .query_row(
            "SELECT m.local_uid FROM source_observations s JOIN messages m ON m.id = s.message_id
             WHERE s.folder_id = ?1 AND s.source_epoch = ?2 AND s.source_uid = ?3",
            params![folder, e.source_epoch, e.source_uid],
            |row| row.get(0),
        )
        .optional()
        .map_err(write_error)?;
    if claimed_by.is_some_and(|local_uid| local_uid != i64::from(e.local_uid)) {
        return Err(misfit(
            "it gives a source identity that already belongs to another occurrence",
        ));
    }

    let existing: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, object_hash FROM messages WHERE folder_id = ?1 AND local_uid = ?2",
            params![folder, e.local_uid],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(write_error)?;
    let message_id = match existing {
        Some((id, old_hash)) => {
            if old_hash != e.object_hash {
                // The row came from a void line for other bytes (see the
                // module documentation).
                conn.execute("DELETE FROM source_observations WHERE message_id = ?1", [id])
                    .map_err(write_error)?;
            }
            conn.execute(
                "UPDATE messages SET object_hash = ?2, source_epoch = ?3, source_uid = ?4, internal_date = ?5,
                     internal_date_origin = ?6, flags = ?7, message_id_hint = ?8, first_seen_at = ?9,
                     last_seen_at = ?10, source_presence = 'present',
                     stored_by_run = CASE WHEN ?11 THEN ?12 ELSE stored_by_run END
                 WHERE id = ?1",
                params![
                    id,
                    e.object_hash,
                    e.source_epoch,
                    e.source_uid,
                    e.internal_date,
                    e.internal_date_origin,
                    flags,
                    e.message_id_hint,
                    e.first_seen_at,
                    e.observed_at,
                    stored,
                    ctx.run_id
                ],
            )
            .map_err(write_error)?;
            id
        }
        None => {
            conn.execute(
                "INSERT INTO messages (folder_id, object_hash, local_uid, source_epoch, source_uid, internal_date,
                     internal_date_origin, flags, message_id_hint, first_seen_at, last_seen_at, source_presence,
                     stored_by_run)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'present', ?12)",
                params![
                    folder,
                    e.object_hash,
                    e.local_uid,
                    e.source_epoch,
                    e.source_uid,
                    e.internal_date,
                    e.internal_date_origin,
                    flags,
                    e.message_id_hint,
                    e.first_seen_at,
                    e.observed_at,
                    ctx.run_id
                ],
            )
            .map_err(write_error)?;
            conn.last_insert_rowid()
        }
    };

    conn.execute(
        "INSERT INTO source_observations (folder_id, source_epoch, source_uid, message_id, observed_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (folder_id, source_epoch, source_uid)
         DO UPDATE SET message_id = excluded.message_id, observed_at = excluded.observed_at",
        params![folder, e.source_epoch, e.source_uid, message_id, e.observed_at],
    )
    .map_err(write_error)?;

    // The counter only moves forward, so a UID is never handed out twice
    // even if lines are replayed (AF-6). 4294967296 means "none left".
    conn.execute(
        "UPDATE folders SET next_local_uid = max(next_local_uid, ?2 + 1) WHERE id = ?1",
        params![folder, i64::from(e.local_uid)],
    )
    .map_err(write_error)?;
    Ok(())
}

/// Sets the stored-message counts of a run's folder scans from the message
/// rows themselves (specification DB-3: counters are derived from what the
/// archive holds, never the other way round).
///
/// Counting rows, instead of adding one per `message` line, is what keeps a
/// rebuilt index equal to the original when a journal contains a void line:
/// a line whose row was later superseded is simply not there to be counted.
fn count_stored(conn: &Connection, run_filter: &str, params: impl rusqlite::Params) -> Result<(), ArchiveError> {
    conn.execute(
        &format!(
            "UPDATE backup_run_folders SET
                 messages_stored = (SELECT count(*) FROM messages m
                     WHERE m.stored_by_run = backup_run_folders.run_id AND m.folder_id = backup_run_folders.folder_id),
                 bytes_stored = (SELECT coalesce(sum(o.byte_length), 0) FROM messages m
                     JOIN objects o ON o.hash = m.object_hash
                     WHERE m.stored_by_run = backup_run_folders.run_id AND m.folder_id = backup_run_folders.folder_id)
             WHERE {run_filter}"
        ),
        params,
    )
    .map_err(write_error)?;
    Ok(())
}

fn flags(conn: &Connection, ctx: &RunContext, e: &FlagsEntry) -> Result<(), ArchiveError> {
    let folder = folder_id(conn, ctx, &e.wire_name_hex)?;
    let changed = conn
        .execute(
            "UPDATE messages SET flags = ?3 WHERE folder_id = ?1 AND local_uid = ?2",
            params![folder, e.local_uid, e.flags.join(" ")],
        )
        .map_err(write_error)?;
    if changed == 1 {
        Ok(())
    } else {
        Err(misfit("it refers to a message that has no message line before it"))
    }
}

fn scan_end(conn: &Connection, ctx: &RunContext, e: &ScanEnd) -> Result<(), ArchiveError> {
    let folder = folder_id(conn, ctx, &e.wire_name_hex)?;
    let completed = e.status == "completed";
    if completed {
        mark_presence(conn, folder, &e.absent_local_uids, &e.finished_at)?;
    }
    // A failed scan changes nothing about any message: only its own row.
    let changed = conn
        .execute(
            "UPDATE backup_run_folders SET status = ?3, uid_count = ?4, lowest_uid = ?5, highest_uid = ?6,
                 messages_failed = ?7, error = ?8,
                 messages_present = CASE WHEN ?9 THEN
                     (SELECT count(*) FROM messages WHERE folder_id = ?2 AND source_presence = 'present') ELSE 0 END,
                 messages_absent = CASE WHEN ?9 THEN
                     (SELECT count(*) FROM messages WHERE folder_id = ?2 AND source_presence = 'absent') ELSE 0 END
             WHERE run_id = ?1 AND folder_id = ?2 AND status = 'scanning'",
            params![
                ctx.run_id,
                folder,
                e.status,
                to_i64(e.uid_count)?,
                e.lowest_uid,
                e.highest_uid,
                to_i64(e.messages_failed)?,
                e.error,
                completed
            ],
        )
        .map_err(write_error)?;
    if changed != 1 {
        return Err(misfit("it ends a folder scan that is not in progress"));
    }
    count_stored(conn, "run_id = ?1 AND folder_id = ?2", params![ctx.run_id, folder])
}

/// Records the result of a completed scan on the folder's messages: those in
/// the absent set become `absent`; all others become `present` and get the
/// scan's time as `last_seen_at`.
///
/// The set is loaded into a temporary table of ranges so that the work is
/// two statements however long the set is. The ranges are ascending and do
/// not overlap (checked when an entry is validated), so "is this UID in the
/// set" is one index lookup: find the last range starting at or below it.
fn mark_presence(conn: &Connection, folder: i64, absent: &str, seen_at: &str) -> Result<(), ArchiveError> {
    let ranges = uidset::parse(absent).ok_or_else(|| misfit("the absent UID set is malformed"))?;
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS absent_range (lo INTEGER PRIMARY KEY, hi INTEGER NOT NULL);
         DELETE FROM temp.absent_range;",
    )
    .map_err(write_error)?;
    {
        let mut insert = conn
            .prepare_cached("INSERT OR REPLACE INTO temp.absent_range (lo, hi) VALUES (?1, ?2)")
            .map_err(write_error)?;
        for (lo, hi) in ranges {
            insert.execute(params![lo, hi]).map_err(write_error)?;
        }
    }
    const IN_SET: &str = "coalesce((SELECT hi FROM temp.absent_range WHERE lo <= messages.local_uid
                                    ORDER BY lo DESC LIMIT 1) >= messages.local_uid, 0)";
    conn.execute(
        &format!("UPDATE messages SET source_presence = 'absent' WHERE folder_id = ?1 AND {IN_SET}"),
        [folder],
    )
    .map_err(write_error)?;
    conn.execute(
        &format!(
            "UPDATE messages SET source_presence = 'present', last_seen_at = ?2 WHERE folder_id = ?1 AND NOT {IN_SET}"
        ),
        params![folder, seen_at],
    )
    .map_err(write_error)?;
    conn.execute_batch("DELETE FROM temp.absent_range;")
        .map_err(write_error)
}

const SUM_RUN_COUNTS: &str = "
    messages_stored  = (SELECT coalesce(sum(messages_stored), 0)  FROM backup_run_folders f WHERE f.run_id = backup_runs.id),
    bytes_stored     = (SELECT coalesce(sum(bytes_stored), 0)     FROM backup_run_folders f WHERE f.run_id = backup_runs.id),
    messages_present = (SELECT coalesce(sum(messages_present), 0) FROM backup_run_folders f WHERE f.run_id = backup_runs.id),
    messages_absent  = (SELECT coalesce(sum(messages_absent), 0)  FROM backup_run_folders f WHERE f.run_id = backup_runs.id),
    messages_failed  = (SELECT coalesce(sum(messages_failed), 0)  FROM backup_run_folders f WHERE f.run_id = backup_runs.id)";

fn run_end(conn: &Connection, ctx: &RunContext, e: &RunEnd) -> Result<(), ArchiveError> {
    // A scan still open when its run ends was cut short.
    conn.execute(
        "UPDATE backup_run_folders SET status = 'interrupted' WHERE run_id = ?1 AND status = 'scanning'",
        [&ctx.run_id],
    )
    .map_err(write_error)?;
    count_stored(conn, "run_id = ?1", [&ctx.run_id])?;
    let warnings = serde_json::to_string(&e.warnings).map_err(|_| misfit("the warnings could not be encoded"))?;
    let changed = conn
        .execute(
            &format!(
                "UPDATE backup_runs SET status = ?2, inventory_complete = ?3, warnings = ?4, finished_at = ?5,
                     {SUM_RUN_COUNTS}
                 WHERE id = ?1 AND status = 'running'"
            ),
            params![ctx.run_id, e.status, e.inventory_complete, warnings, e.finished_at],
        )
        .map_err(write_error)?;
    if changed == 1 {
        Ok(())
    } else {
        Err(misfit("it ends a run that is not open"))
    }
}

/// Marks every run still `running`, and every scan still `scanning`, as
/// `interrupted`, and totals the counts of those runs.
///
/// Called when an archive is opened for writing and at the end of a rebuild.
/// A run can only be `running` at those moments if the process that owned it
/// has gone, because the writer lock guarantees no other writer exists
/// (specification DB-2 states the same rule for jobs). Returns how many runs
/// were marked.
pub(crate) fn mark_interrupted_runs(conn: &Connection) -> Result<u64, ArchiveError> {
    conn.execute(
        "UPDATE backup_run_folders SET status = 'interrupted'
         WHERE status = 'scanning' AND run_id IN (SELECT id FROM backup_runs WHERE status = 'running')",
        [],
    )
    .map_err(write_error)?;
    count_stored(
        conn,
        "run_id IN (SELECT id FROM backup_runs WHERE status = 'running')",
        [],
    )?;
    let marked = conn
        .execute(
            &format!(
                "UPDATE backup_runs SET status = 'interrupted', inventory_complete = 0, {SUM_RUN_COUNTS}
                 WHERE status = 'running'"
            ),
            [],
        )
        .map_err(write_error)?;
    Ok(marked as u64)
}
