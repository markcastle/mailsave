//! Reading rows of `index.sqlite` into the types of [`super::model`].
//!
//! Every function here takes a connection and returns validated values. An
//! index is untrusted input, so each column goes through the same
//! constructor that live data does: a hash that is not 64 hex digits, a UID
//! of zero or a timestamp in another format is reported as a damaged index
//! ([`ArchiveError::IndexInvalid`]) and never reaches the rest of the app.
//!
//! All SQL uses bound parameters (specification SE-6).

use rusqlite::{Connection, OptionalExtension, Row};

use super::error::{ArchiveError, index_error, index_invalid};
use super::model::{
    ArchivedAccount, BackupRunRecord, BackupScope, DateOrigin, Flags, FolderRecord, FolderTotals, FolderWireName,
    InternalDate, MessageRecord, RunCounts, RunFolderRecord, RunStatus, ScanStatus, SourceOccurrence, SourcePresence,
    SpecialUse,
};
use crate::clock::Timestamp;
use crate::ids::{
    AccountId, FolderId, LocalUid, LocalUidValidity, MessageId, ObjectHash, RunId, SourceEpoch, SourceUid,
};
use crate::security::SecurityProfileKind;

/// Wraps a SQLite failure while reading.
fn read_error(error: rusqlite::Error) -> ArchiveError {
    index_error("be read")(error)
}

/// Turns a value that failed validation into "the index is damaged".
fn bad<E: std::fmt::Display>(column: &'static str) -> impl FnOnce(E) -> ArchiveError {
    move |error| index_invalid(format!("the value of {column} is not valid ({error})"))
}

fn time(column: &'static str, text: &str) -> Result<Timestamp, ArchiveError> {
    Timestamp::parse_rfc3339(text).map_err(bad(column))
}

fn u32_of(column: &'static str, value: i64) -> Result<u32, ArchiveError> {
    u32::try_from(value).map_err(bad(column))
}

fn u64_of(column: &'static str, value: i64) -> Result<u64, ArchiveError> {
    u64::try_from(value).map_err(bad(column))
}

fn optional_uid(column: &'static str, value: Option<i64>) -> Result<Option<SourceUid>, ArchiveError> {
    value
        .map(|v| u32_of(column, v).and_then(|v| SourceUid::new(v).map_err(bad(column))))
        .transpose()
}

/// Collects the rows of a query, converting each with `convert`.
///
/// The conversion is done in two steps on purpose: `raw` pulls plain values
/// out of SQLite (which can only fail with a SQLite error), and `convert`
/// validates them (which fails with an archive error).
fn collect<Raw, T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    raw: impl Fn(&Row<'_>) -> rusqlite::Result<Raw>,
    convert: impl Fn(Raw) -> Result<T, ArchiveError>,
) -> Result<Vec<T>, ArchiveError> {
    let mut statement = conn.prepare_cached(sql).map_err(read_error)?;
    let rows = statement.query_map(params, |row| raw(row)).map_err(read_error)?;
    rows.map(|row| row.map_err(read_error).and_then(&convert)).collect()
}

type RawAccount = (String, String, String, i64, String);

fn account_from(raw: RawAccount) -> Result<ArchivedAccount, ArchiveError> {
    let (id, label, host, port, username) = raw;
    let id = AccountId::parse(&id).map_err(bad("archived_accounts.id"))?;
    let port = u16::try_from(port).map_err(bad("archived_accounts.source_port"))?;
    ArchivedAccount::new(id, &label, &host, port, &username).map_err(bad("archived_accounts"))
}

/// Every archived account, oldest first.
pub(crate) fn accounts(conn: &Connection) -> Result<Vec<ArchivedAccount>, ArchiveError> {
    collect(
        conn,
        "SELECT id, label, source_host, source_port, source_username FROM archived_accounts ORDER BY created_at, id",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        account_from,
    )
}

const FOLDER_COLUMNS: &str = "id, account_id, wire_name, display_name, delimiter, attributes, special_use, \
                              local_uidvalidity, next_local_uid, created_at";

type RawFolder = (
    i64,
    String,
    Vec<u8>,
    String,
    Option<String>,
    String,
    Option<String>,
    i64,
    i64,
    String,
);

fn raw_folder(row: &Row<'_>) -> rusqlite::Result<RawFolder> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
    ))
}

fn folder_from(raw: RawFolder) -> Result<FolderRecord, ArchiveError> {
    let (
        id,
        account_id,
        wire_name,
        display_name,
        delimiter,
        attributes,
        special_use,
        uidvalidity,
        next_uid,
        created_at,
    ) = raw;
    let delimiter = match delimiter {
        None => None,
        Some(text) => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => {
                    return Err(index_invalid(
                        "the value of folders.delimiter is not a single character",
                    ));
                }
            }
        }
    };
    // 4294967296 is how the index records "no UID left" (see `schema`).
    let next_local_uid = match u32::try_from(next_uid) {
        Ok(value) => Some(LocalUid::new(value).map_err(bad("folders.next_local_uid"))?),
        Err(_) if next_uid == i64::from(u32::MAX) + 1 => None,
        Err(error) => return Err(bad("folders.next_local_uid")(error)),
    };
    Ok(FolderRecord {
        id: FolderId::new(id).map_err(bad("folders.id"))?,
        account_id: AccountId::parse(&account_id).map_err(bad("folders.account_id"))?,
        wire_name: FolderWireName::new(wire_name).map_err(bad("folders.wire_name"))?,
        display_name,
        delimiter,
        attributes: Flags::parse_text(&attributes).map_err(bad("folders.attributes"))?,
        special_use: special_use
            .map(|s| SpecialUse::parse(&s))
            .transpose()
            .map_err(bad("folders.special_use"))?,
        local_uidvalidity: LocalUidValidity::new(u32_of("folders.local_uidvalidity", uidvalidity)?)
            .map_err(bad("folders.local_uidvalidity"))?,
        next_local_uid,
        created_at: time("folders.created_at", &created_at)?,
    })
}

/// The folders of one archived account, in the order they were first stored.
pub(crate) fn folders(conn: &Connection, account: AccountId) -> Result<Vec<FolderRecord>, ArchiveError> {
    let sql = format!("SELECT {FOLDER_COLUMNS} FROM folders WHERE account_id = ?1 ORDER BY id");
    collect(conn, &sql, [account.to_string()], raw_folder, folder_from)
}

/// One folder by its row ID.
pub(crate) fn folder(conn: &Connection, id: FolderId) -> Result<Option<FolderRecord>, ArchiveError> {
    let sql = format!("SELECT {FOLDER_COLUMNS} FROM folders WHERE id = ?1");
    Ok(collect(conn, &sql, [id.get()], raw_folder, folder_from)?.pop())
}

/// One folder by its account and exact wire name.
pub(crate) fn folder_by_wire_name(
    conn: &Connection,
    account: AccountId,
    wire_name: &FolderWireName,
) -> Result<Option<FolderRecord>, ArchiveError> {
    let sql = format!("SELECT {FOLDER_COLUMNS} FROM folders WHERE account_id = ?1 AND wire_name = ?2");
    Ok(collect(
        conn,
        &sql,
        (account.to_string(), wire_name.as_bytes()),
        raw_folder,
        folder_from,
    )?
    .pop())
}

const MESSAGE_COLUMNS: &str = "m.id, m.folder_id, m.object_hash, o.byte_length, m.local_uid, m.source_epoch, \
                               m.source_uid, m.internal_date, m.internal_date_origin, m.flags, m.message_id_hint, \
                               m.first_seen_at, m.last_seen_at, m.source_presence, m.stored_by_run";
const MESSAGE_FROM: &str = "FROM messages m JOIN objects o ON o.hash = m.object_hash";

type RawMessage = (
    i64,
    i64,
    String,
    i64,
    i64,
    i64,
    i64,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
);

fn raw_message(row: &Row<'_>) -> rusqlite::Result<RawMessage> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get(12)?,
        row.get(13)?,
        row.get(14)?,
    ))
}

fn message_from(raw: RawMessage) -> Result<MessageRecord, ArchiveError> {
    let (
        id,
        folder_id,
        hash,
        byte_length,
        local_uid,
        epoch,
        uid,
        date,
        origin,
        flags,
        hint,
        first,
        last,
        presence,
        run,
    ) = raw;
    Ok(MessageRecord {
        id: MessageId::new(id).map_err(bad("messages.id"))?,
        folder_id: FolderId::new(folder_id).map_err(bad("messages.folder_id"))?,
        object_hash: ObjectHash::parse(&hash).map_err(bad("messages.object_hash"))?,
        byte_length: u64_of("objects.byte_length", byte_length)?,
        local_uid: LocalUid::new(u32_of("messages.local_uid", local_uid)?).map_err(bad("messages.local_uid"))?,
        source: SourceOccurrence {
            epoch: SourceEpoch::new(u32_of("messages.source_epoch", epoch)?),
            uid: SourceUid::new(u32_of("messages.source_uid", uid)?).map_err(bad("messages.source_uid"))?,
        },
        internal_date: InternalDate {
            at: time("messages.internal_date", &date)?,
            origin: DateOrigin::parse(&origin).map_err(bad("messages.internal_date_origin"))?,
        },
        flags: Flags::parse_text(&flags).map_err(bad("messages.flags"))?,
        message_id_hint: hint,
        first_seen_at: time("messages.first_seen_at", &first)?,
        last_seen_at: time("messages.last_seen_at", &last)?,
        source_presence: SourcePresence::parse(&presence).map_err(bad("messages.source_presence"))?,
        stored_by_run: RunId::parse(&run).map_err(bad("messages.stored_by_run"))?,
    })
}

/// A page of a folder's occurrences in local UID order.
///
/// Returns at most `limit` occurrences whose local UID is greater than
/// `after`, or from the start when `after` is `None`.
pub(crate) fn messages(
    conn: &Connection,
    folder: FolderId,
    after: Option<LocalUid>,
    limit: u32,
) -> Result<Vec<MessageRecord>, ArchiveError> {
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} {MESSAGE_FROM} WHERE m.folder_id = ?1 AND m.local_uid > ?2 \
         ORDER BY m.local_uid LIMIT ?3"
    );
    // Starting below every possible number, rather than at 0, means a row
    // with an impossible UID (zero or negative, in a damaged index) is read
    // and reported instead of being silently skipped.
    let after = after.map_or(i64::MIN, |uid| i64::from(uid.get()));
    collect(conn, &sql, (folder.get(), after, limit), raw_message, message_from)
}

/// A page of the occurrences one run stored, in the order of their rows.
///
/// Returns at most `limit` occurrences first stored by `run` whose row ID is
/// greater than `after`, or from the start when `after` is `None`. A backup
/// uses it to check what it has just written without holding a list of it.
pub(crate) fn run_messages(
    conn: &Connection,
    run: RunId,
    after: Option<MessageId>,
    limit: u32,
) -> Result<Vec<MessageRecord>, ArchiveError> {
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} {MESSAGE_FROM} WHERE m.stored_by_run = ?1 AND m.id > ?2 ORDER BY m.id LIMIT ?3"
    );
    let after = after.map_or(i64::MIN, MessageId::get);
    collect(conn, &sql, (run.to_string(), after, limit), raw_message, message_from)
}

/// How many occurrences a folder holds, how many of them the source still
/// had at the last completed scan, and the bytes they add up to.
pub(crate) fn folder_totals(conn: &Connection, folder: FolderId) -> Result<FolderTotals, ArchiveError> {
    let (messages, present, bytes): (i64, i64, i64) = conn
        .query_row(
            "SELECT count(*), coalesce(sum(m.source_presence = 'present'), 0), coalesce(sum(o.byte_length), 0) \
             FROM messages m JOIN objects o ON o.hash = m.object_hash WHERE m.folder_id = ?1",
            [folder.get()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(read_error)?;
    let messages = u64_of("message count", messages)?;
    let present = u64_of("present message count", present)?;
    Ok(FolderTotals {
        messages,
        present,
        absent: messages.saturating_sub(present),
        bytes: u64_of("message bytes", bytes)?,
    })
}

/// The number of distinct stored messages and the bytes they take.
pub(crate) fn object_totals(conn: &Connection) -> Result<(u64, u64), ArchiveError> {
    let (count, bytes): (i64, i64) = conn
        .query_row(
            "SELECT count(*), coalesce(sum(byte_length), 0) FROM objects",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(read_error)?;
    Ok((u64_of("object count", count)?, u64_of("object bytes", bytes)?))
}

/// One occurrence by folder and local UID.
pub(crate) fn message(
    conn: &Connection,
    folder: FolderId,
    local_uid: LocalUid,
) -> Result<Option<MessageRecord>, ArchiveError> {
    let sql = format!("SELECT {MESSAGE_COLUMNS} {MESSAGE_FROM} WHERE m.folder_id = ?1 AND m.local_uid = ?2");
    Ok(collect(conn, &sql, (folder.get(), local_uid.get()), raw_message, message_from)?.pop())
}

/// The occurrence that was observed at a source identity, if any.
pub(crate) fn message_by_source(
    conn: &Connection,
    folder: FolderId,
    source: SourceOccurrence,
) -> Result<Option<MessageRecord>, ArchiveError> {
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} {MESSAGE_FROM} JOIN source_observations s ON s.message_id = m.id \
         WHERE s.folder_id = ?1 AND s.source_epoch = ?2 AND s.source_uid = ?3"
    );
    Ok(collect(
        conn,
        &sql,
        (folder.get(), source.epoch.get(), source.uid.get()),
        raw_message,
        message_from,
    )?
    .pop())
}

/// The best occurrence to re-bind after an epoch change: same folder, same
/// bytes, last seen under a different epoch. Among several, one with the same
/// internal date is preferred, then the lowest local UID, so the choice is
/// stable (specification MT-2 uses the same idea for destinations).
pub(crate) fn rebind_candidate(
    conn: &Connection,
    folder: FolderId,
    hash: &ObjectHash,
    epoch: SourceEpoch,
    internal_date: Timestamp,
) -> Result<Option<MessageRecord>, ArchiveError> {
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} {MESSAGE_FROM} WHERE m.folder_id = ?1 AND m.object_hash = ?2 \
         AND m.source_epoch <> ?3 ORDER BY (m.internal_date = ?4) DESC, m.local_uid LIMIT 1"
    );
    let params = (folder.get(), hash.to_hex(), epoch.get(), internal_date.to_rfc3339());
    Ok(collect(conn, &sql, params, raw_message, message_from)?.pop())
}

/// The source UIDs already archived for a folder under one epoch, ascending.
/// A backup uses this to fetch only what is new.
pub(crate) fn known_source_uids(
    conn: &Connection,
    folder: FolderId,
    epoch: SourceEpoch,
) -> Result<Vec<SourceUid>, ArchiveError> {
    collect(
        conn,
        "SELECT source_uid FROM source_observations WHERE folder_id = ?1 AND source_epoch = ?2 ORDER BY source_uid",
        (folder.get(), epoch.get()),
        |row| row.get::<_, i64>(0),
        |uid| {
            SourceUid::new(u32_of("source_observations.source_uid", uid)?)
                .map_err(bad("source_observations.source_uid"))
        },
    )
}

/// Local UID and current source identity of every occurrence in a folder.
pub(crate) fn folder_bindings(
    conn: &Connection,
    folder: FolderId,
) -> Result<Vec<(u32, SourceEpoch, u32)>, ArchiveError> {
    collect(
        conn,
        "SELECT local_uid, source_epoch, source_uid FROM messages WHERE folder_id = ?1 ORDER BY local_uid",
        [folder.get()],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
        |(local_uid, epoch, uid)| {
            Ok((
                u32_of("messages.local_uid", local_uid)?,
                SourceEpoch::new(u32_of("messages.source_epoch", epoch)?),
                u32_of("messages.source_uid", uid)?,
            ))
        },
    )
}

const RUN_COLUMNS: &str = "id, sequence, account_id, started_at, finished_at, scope, status, inventory_complete, \
                           messages_stored, bytes_stored, messages_present, messages_absent, messages_failed, \
                           warnings, security_profile";

type RawCounts = (i64, i64, i64, i64, i64);
type RawRun = (
    String,
    i64,
    String,
    String,
    Option<String>,
    String,
    String,
    i64,
    RawCounts,
    String,
    String,
);

fn counts_from(raw: RawCounts) -> Result<RunCounts, ArchiveError> {
    Ok(RunCounts {
        messages_stored: u64_of("messages_stored", raw.0)?,
        bytes_stored: u64_of("bytes_stored", raw.1)?,
        messages_present: u64_of("messages_present", raw.2)?,
        messages_absent: u64_of("messages_absent", raw.3)?,
        messages_failed: u64_of("messages_failed", raw.4)?,
    })
}

fn run_from(raw: RawRun) -> Result<BackupRunRecord, ArchiveError> {
    let (id, sequence, account_id, started, finished, scope, status, complete, counts, warnings, profile) = raw;
    Ok(BackupRunRecord {
        id: RunId::parse(&id).map_err(bad("backup_runs.id"))?,
        sequence: u64_of("backup_runs.sequence", sequence)?,
        account_id: AccountId::parse(&account_id).map_err(bad("backup_runs.account_id"))?,
        started_at: time("backup_runs.started_at", &started)?,
        finished_at: finished
            .map(|text| time("backup_runs.finished_at", &text))
            .transpose()?,
        scope: BackupScope::parse(&scope).map_err(bad("backup_runs.scope"))?,
        status: RunStatus::parse(&status).map_err(bad("backup_runs.status"))?,
        inventory_complete: complete != 0,
        counts: counts_from(counts)?,
        warnings: serde_json::from_str(&warnings).map_err(bad("backup_runs.warnings"))?,
        security_profile: SecurityProfileKind::parse(&profile).map_err(bad("backup_runs.security_profile"))?,
    })
}

fn raw_run(row: &Row<'_>) -> rusqlite::Result<RawRun> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        (row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?, row.get(12)?),
        row.get(13)?,
        row.get(14)?,
    ))
}

/// Every backup run, in the order they happened.
pub(crate) fn runs(conn: &Connection) -> Result<Vec<BackupRunRecord>, ArchiveError> {
    let sql = format!("SELECT {RUN_COLUMNS} FROM backup_runs ORDER BY sequence");
    collect(conn, &sql, [], raw_run, run_from)
}

/// One backup run by ID.
pub(crate) fn run(conn: &Connection, id: RunId) -> Result<Option<BackupRunRecord>, ArchiveError> {
    let sql = format!("SELECT {RUN_COLUMNS} FROM backup_runs WHERE id = ?1");
    Ok(collect(conn, &sql, [id.to_string()], raw_run, run_from)?.pop())
}

/// The sequence number the next run should take.
pub(crate) fn next_run_sequence(conn: &Connection) -> Result<u64, ArchiveError> {
    let next: i64 = conn
        .query_row("SELECT coalesce(max(sequence), 0) + 1 FROM backup_runs", [], |row| {
            row.get(0)
        })
        .map_err(read_error)?;
    u64_of("backup_runs.sequence", next)
}

type RawRunFolder = (
    String,
    i64,
    i64,
    i64,
    Option<i64>,
    Option<i64>,
    String,
    RawCounts,
    Option<String>,
);

fn run_folder_from(raw: RawRunFolder) -> Result<RunFolderRecord, ArchiveError> {
    let (run_id, folder_id, epoch, uid_count, lowest, highest, status, counts, error) = raw;
    Ok(RunFolderRecord {
        run_id: RunId::parse(&run_id).map_err(bad("backup_run_folders.run_id"))?,
        folder_id: FolderId::new(folder_id).map_err(bad("backup_run_folders.folder_id"))?,
        captured_epoch: SourceEpoch::new(u32_of("backup_run_folders.captured_epoch", epoch)?),
        uid_count: u64_of("backup_run_folders.uid_count", uid_count)?,
        lowest_uid: optional_uid("backup_run_folders.lowest_uid", lowest)?,
        highest_uid: optional_uid("backup_run_folders.highest_uid", highest)?,
        status: ScanStatus::parse(&status).map_err(bad("backup_run_folders.status"))?,
        counts: counts_from(counts)?,
        error,
    })
}

fn raw_run_folder(row: &Row<'_>) -> rusqlite::Result<RawRunFolder> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        (row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?),
        row.get(12)?,
    ))
}

const RUN_FOLDER_COLUMNS: &str = "run_id, folder_id, captured_epoch, uid_count, lowest_uid, highest_uid, status, \
                                  messages_stored, bytes_stored, messages_present, messages_absent, \
                                  messages_failed, error";

/// The folder scans of one run, in folder order.
pub(crate) fn run_folders(conn: &Connection, run: RunId) -> Result<Vec<RunFolderRecord>, ArchiveError> {
    let sql = format!("SELECT {RUN_FOLDER_COLUMNS} FROM backup_run_folders WHERE run_id = ?1 ORDER BY folder_id");
    collect(conn, &sql, [run.to_string()], raw_run_folder, run_folder_from)
}

/// One folder's scan within a run.
pub(crate) fn run_folder(
    conn: &Connection,
    run: RunId,
    folder: FolderId,
) -> Result<Option<RunFolderRecord>, ArchiveError> {
    let sql = format!("SELECT {RUN_FOLDER_COLUMNS} FROM backup_run_folders WHERE run_id = ?1 AND folder_id = ?2");
    Ok(collect(
        conn,
        &sql,
        (run.to_string(), folder.get()),
        raw_run_folder,
        run_folder_from,
    )?
    .pop())
}

/// Whether the index has a row for an object.
pub(crate) fn object_is_indexed(conn: &Connection, hash: &ObjectHash) -> Result<bool, ArchiveError> {
    conn.query_row("SELECT 1 FROM objects WHERE hash = ?1", [hash.to_hex()], |_| Ok(()))
        .optional()
        .map(|found| found.is_some())
        .map_err(read_error)
}

/// A page of the objects table in hash order: hash, recorded length, and how
/// many occurrences refer to the object. Pass the last hash of the previous
/// page as `after`.
pub(crate) fn objects_page(
    conn: &Connection,
    after: Option<&ObjectHash>,
    limit: u32,
) -> Result<Vec<(ObjectHash, u64, u64)>, ArchiveError> {
    collect(
        conn,
        "SELECT o.hash, o.byte_length, (SELECT count(*) FROM messages m WHERE m.object_hash = o.hash) \
         FROM objects o WHERE ?1 IS NULL OR o.hash > ?1 ORDER BY o.hash LIMIT ?2",
        (after.map(ObjectHash::to_hex), limit),
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
        |(hash, byte_length, references)| {
            Ok((
                ObjectHash::parse(&hash).map_err(bad("objects.hash"))?,
                u64_of("objects.byte_length", byte_length)?,
                u64_of("message count", references)?,
            ))
        },
    )
}

/// The number of rows in the objects table.
pub(crate) fn object_count(conn: &Connection) -> Result<u64, ArchiveError> {
    let count: i64 = conn
        .query_row("SELECT count(*) FROM objects", [], |row| row.get(0))
        .map_err(read_error)?;
    u64_of("object count", count)
}

/// Runs SQLite's own consistency checks and returns what they complain
/// about. An empty list means the file is structurally sound and every
/// foreign key points at an existing row.
pub(crate) fn integrity_problems(conn: &Connection) -> Result<Vec<String>, ArchiveError> {
    let mut problems: Vec<String> = collect(
        conn,
        "PRAGMA integrity_check(100)",
        [],
        |row| row.get::<_, String>(0),
        Ok,
    )?;
    problems.retain(|line| line != "ok");
    let broken_keys: Vec<String> = collect(
        conn,
        "PRAGMA foreign_key_check",
        [],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
        |(table, row_id, parent)| {
            Ok(format!(
                "row {} of {table} refers to a missing row of {parent}",
                row_id.unwrap_or_default()
            ))
        },
    )?;
    problems.extend(broken_keys);
    Ok(problems)
}
