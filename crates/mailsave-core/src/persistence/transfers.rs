//! The transfer tables: `job_items` and `transfer_mappings`.
//!
//! A backup needs no per-message record of its own, because the archive
//! records every message in the transaction that stores it (ADR 0005). A
//! restore is different: an `APPEND` to a mail server has an outcome that
//! only MailSave can remember. These two tables are that memory
//! (specification 9.5 and section 11).
//!
//! # `job_items`: what one job did with one message
//!
//! A row is written **before** the `APPEND` it describes (the *intent*),
//! and moved on as the answer arrives. So whatever interrupts the program,
//! the database says which messages may have reached the destination
//! without MailSave hearing of it:
//!
//! ```text
//! append_intent ──► acknowledged ──► done            (the server said OK; then verified)
//!       │                │
//!       │                └────────► needs_reconciliation   (OK, but the message could not be found again)
//!       ├─────────────────────────► failed                 (the server said NO: nothing was added)
//!       ├─────────────────────────► needs_reconciliation   (no answer: it may be there or not)
//!       └─────────────────────────► pending                (the command was never sent)
//! matched_existing                                        (a message that was already there; never touched)
//! ```
//!
//! `needs_reconciliation` is never retried blindly (AP-1).
//!
//! # `transfer_mappings`: where each archived message now lives
//!
//! One row per archived occurrence and destination folder: the
//! destination's UIDVALIDITY and UID, how the row came about (`created` by
//! MailSave or `matched` to a message that was already there), the flags
//! MailSave set, and the verification level reached. A later run finds its
//! earlier work here and copies nothing twice. Two unique constraints
//! keep the identities apart (ID-2): an occurrence has one place per
//! destination folder, and one destination message is claimed by one
//! occurrence only.
//!
//! A mapping is only as good as the destination's UIDVALIDITY: the caller
//! checks it against the folder as it is now and treats a row from another
//! epoch as void (MT-6).

use std::collections::{HashMap, HashSet};

use rusqlite::OptionalExtension;

use super::database::AppDatabase;
use super::error::{PersistenceError, sqlite_error};
use crate::ids::{AccountId, ArchiveId, JobId, ObjectHash};

/// The state of one item of a transfer job (specification section 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemState {
    /// No remote write has been made. Safe to try again.
    Pending,
    /// The intent to append is recorded; the outcome is not known yet.
    AppendIntent,
    /// The server accepted the message; verification is pending.
    Acknowledged,
    /// The write may have happened. Never retried blindly.
    NeedsReconciliation,
    /// Assigned to a message that was already at the destination.
    MatchedExisting,
    /// Final: copied, with its verification level recorded.
    Done,
    /// Final: not copied, with the reason recorded.
    Failed,
}

impl ItemState {
    /// The identifier stored in the database and used in reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::AppendIntent => "append_intent",
            Self::Acknowledged => "acknowledged",
            Self::NeedsReconciliation => "needs_reconciliation",
            Self::MatchedExisting => "matched_existing",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    /// Parses the identifier produced by [`ItemState::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Pending,
            Self::AppendIntent,
            Self::Acknowledged,
            Self::NeedsReconciliation,
            Self::MatchedExisting,
            Self::Done,
            Self::Failed,
        ]
        .into_iter()
        .find(|state| state.as_str() == text)
    }
}

/// How a mapping came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MappingOrigin {
    /// MailSave appended the destination message.
    Created,
    /// The destination message was already there and has the same content.
    Matched,
}

impl MappingOrigin {
    /// The identifier stored in the database.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Matched => "matched",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "created" => Some(Self::Created),
            "matched" => Some(Self::Matched),
            _ => None,
        }
    }
}

/// One archived occurrence: where a message sits in an archive. This is
/// the "source occurrence" of a restore (ID-1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArchivedOccurrence {
    /// The archived folder's exact name.
    pub folder: Vec<u8>,
    /// The archive's own UIDVALIDITY for that folder.
    pub uid_validity: u32,
    /// The message's stable UID in the archived folder.
    pub local_uid: u32,
}

/// A place at a destination: folder, UIDVALIDITY, UID (the "destination
/// occurrence", ID-1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DestinationPlace {
    /// The destination folder's exact name.
    pub folder: Vec<u8>,
    /// Its UIDVALIDITY when the message was put or found there.
    pub epoch: u32,
    /// The message's UID under that epoch.
    pub uid: u32,
}

/// The source-to-destination relationship a mapping belongs to: which
/// archive and archived account, and which destination account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Relationship {
    /// The archive.
    pub archive: ArchiveId,
    /// The archived account the mail came from.
    pub source_account: AccountId,
    /// The account the mail goes to.
    pub destination_account: AccountId,
}

/// What the engine records before it sends an `APPEND`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIntent<'a> {
    /// The job.
    pub job: JobId,
    /// The folder's position in the job's plan.
    pub folder_ordinal: u32,
    /// The archived occurrence being copied.
    pub source: &'a ArchivedOccurrence,
    /// The hash of its bytes.
    pub object_hash: ObjectHash,
    /// The size of its bytes.
    pub byte_length: u64,
    /// The destination folder.
    pub destination_folder: &'a [u8],
    /// The destination folder's UIDVALIDITY before the attempt.
    pub destination_epoch: u32,
    /// The highest UID the destination folder held before the attempt, or
    /// 0 for an empty folder. A message this `APPEND` creates has a
    /// higher one, which is where a reconciliation looks.
    pub boundary_uid: u32,
}

/// The row of one item, as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRecord {
    /// The row's ID.
    pub id: i64,
    /// The folder's position in the job's plan.
    pub folder_ordinal: u32,
    /// The archived occurrence.
    pub source: ArchivedOccurrence,
    /// The hash of its bytes.
    pub object_hash: String,
    /// The size of its bytes.
    pub byte_length: u64,
    /// Where the item stands.
    pub state: ItemState,
    /// The destination folder.
    pub destination_folder: Vec<u8>,
    /// The destination's UIDVALIDITY, once known.
    pub destination_epoch: Option<u32>,
    /// The destination UID, once known.
    pub destination_uid: Option<u32>,
    /// The highest destination UID before the attempt.
    pub boundary_uid: Option<u32>,
    /// The ID of the one `APPEND` attempt made for this item.
    pub attempt_id: Option<String>,
    /// The verification level reached, 0 to 4.
    pub verification_level: Option<u8>,
    /// A stable code for why it failed or is unresolved.
    pub error_code: Option<String>,
    /// The same in words.
    pub error_message: Option<String>,
}

/// A mapping as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingRecord {
    /// The destination's UIDVALIDITY the mapping holds under.
    pub epoch: u32,
    /// The destination UID.
    pub uid: u32,
    /// The hash of the archived bytes.
    pub object_hash: String,
    /// Created by MailSave, or matched to a message that was there.
    pub origin: MappingOrigin,
    /// The verification level reached, 0 to 4.
    pub verification_level: u8,
    /// The flags MailSave last asked for on a message it created, as text.
    pub flags_set: Option<String>,
    /// The flags the destination showed for it when MailSave last looked.
    /// `None` if it never saw them; then `flags_set` is the best record.
    pub flags_seen: Option<String>,
    /// The job that wrote the mapping, as text.
    pub job: String,
}

/// What is recorded when an item is settled at the destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled<'a> {
    /// The relationship the mapping belongs to.
    pub relationship: Relationship,
    /// The job that settled it.
    pub job: JobId,
    /// The archived occurrence.
    pub source: &'a ArchivedOccurrence,
    /// Where it is at the destination.
    pub place: &'a DestinationPlace,
    /// The hash of the archived bytes.
    pub object_hash: ObjectHash,
    /// Created or matched.
    pub origin: MappingOrigin,
    /// The verification level reached so far, 0 to 4.
    pub verification_level: u8,
    /// The flags MailSave set, for a created message.
    pub flags_set: Option<&'a str>,
    /// The flags the destination showed afterwards, if it was asked.
    pub flags_seen: Option<&'a str>,
}

/// Reads and writes job items and transfer mappings. Get one from
/// [`AppDatabase::transfers`].
///
/// Every method commits before it returns (the database runs with
/// `synchronous = FULL`), so the caller may act on the outside world as
/// soon as a call has succeeded (DB-1).
#[derive(Debug)]
pub struct TransferStore<'db> {
    db: &'db AppDatabase,
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn unsigned32(value: Option<i64>) -> Option<u32> {
    value.and_then(|value| u32::try_from(value).ok())
}

impl<'db> TransferStore<'db> {
    pub(crate) fn new(db: &'db AppDatabase) -> Self {
        Self { db }
    }

    fn now(&self) -> String {
        self.db.now().to_rfc3339()
    }

    /// Records the intent to append one message, before the `APPEND` is
    /// sent (specification 9.5, step 1). Returns the item's ID.
    ///
    /// If this job already has a row for the occurrence (a job continued
    /// after a stop), that row is reused: it gets the new boundary and a
    /// new attempt ID, and its attempt count goes up.
    ///
    /// # Errors
    ///
    /// A storage error. The caller must then **not** send the `APPEND`.
    pub fn record_intent(&self, intent: &NewIntent<'_>) -> Result<i64, PersistenceError> {
        let now = self.now();
        let attempt = uuid::Uuid::new_v4().to_string();
        self.db
            .conn()
            .query_row(
                "INSERT INTO job_items (job_id, folder_ordinal, source_folder, source_uid_validity, source_local_uid,
                     object_hash, byte_length, state, destination_folder, destination_epoch, boundary_uid,
                     attempt_id, attempts, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'append_intent', ?8, ?9, ?10, ?11, 1, ?12, ?12)
                 ON CONFLICT (job_id, source_folder, source_uid_validity, source_local_uid) DO UPDATE SET
                     state = 'append_intent', destination_folder = excluded.destination_folder,
                     destination_epoch = excluded.destination_epoch, destination_uid = NULL,
                     boundary_uid = excluded.boundary_uid, attempt_id = excluded.attempt_id,
                     attempts = job_items.attempts + 1, verification_level = NULL, error_code = NULL,
                     error_message = NULL, updated_at = excluded.updated_at
                 RETURNING id",
                rusqlite::params![
                    intent.job.to_string(),
                    intent.folder_ordinal,
                    intent.source.folder,
                    intent.source.uid_validity,
                    intent.source.local_uid,
                    intent.object_hash.to_hex(),
                    signed(intent.byte_length),
                    intent.destination_folder,
                    intent.destination_epoch,
                    intent.boundary_uid,
                    attempt,
                    now,
                ],
                |row| row.get(0),
            )
            .map_err(sqlite_error("record the intent to copy a message"))
    }

    fn set_state(
        &self,
        item: i64,
        state: ItemState,
        error: Option<(&str, &str)>,
        action: &'static str,
    ) -> Result<(), PersistenceError> {
        self.db
            .conn()
            .execute(
                "UPDATE job_items SET state = ?2, error_code = ?3, error_message = ?4, updated_at = ?5 WHERE id = ?1",
                rusqlite::params![
                    item,
                    state.as_str(),
                    error.map(|(code, _)| code),
                    error.map(|(_, message)| message),
                    self.now()
                ],
            )
            .map_err(sqlite_error(action))?;
        Ok(())
    }

    /// The `APPEND` was never sent: the item is as if nothing had been
    /// tried.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn intent_not_sent(&self, item: i64) -> Result<(), PersistenceError> {
        self.set_state(item, ItemState::Pending, None, "take back an intent")
    }

    /// The server refused the message: nothing was added.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn failed(&self, item: i64, code: &str, message: &str) -> Result<(), PersistenceError> {
        self.set_state(
            item,
            ItemState::Failed,
            Some((code, message)),
            "record a failed message",
        )
    }

    /// The outcome of the `APPEND` is not known, or the message it added
    /// could not be told apart. Nothing sends this item again by itself.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn needs_reconciliation(&self, item: i64, code: &str, message: &str) -> Result<(), PersistenceError> {
        self.set_state(
            item,
            ItemState::NeedsReconciliation,
            Some((code, message)),
            "record an uncertain message",
        )
    }

    /// Records a message that failed before any write was attempted (its
    /// archived bytes are damaged, it is over a limit): a final `failed`
    /// row without an intent.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn failed_before_append(
        &self,
        intent: &NewIntent<'_>,
        code: &str,
        message: &str,
    ) -> Result<(), PersistenceError> {
        let now = self.now();
        self.db
            .conn()
            .execute(
                "INSERT INTO job_items (job_id, folder_ordinal, source_folder, source_uid_validity, source_local_uid,
                     object_hash, byte_length, state, destination_folder, destination_epoch, attempts, error_code,
                     error_message, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'failed', ?8, ?9, 0, ?10, ?11, ?12, ?12)
                 ON CONFLICT (job_id, source_folder, source_uid_validity, source_local_uid) DO UPDATE SET
                     state = 'failed', error_code = excluded.error_code, error_message = excluded.error_message,
                     updated_at = excluded.updated_at",
                rusqlite::params![
                    intent.job.to_string(),
                    intent.folder_ordinal,
                    intent.source.folder,
                    intent.source.uid_validity,
                    intent.source.local_uid,
                    intent.object_hash.to_hex(),
                    signed(intent.byte_length),
                    intent.destination_folder,
                    intent.destination_epoch,
                    code,
                    message,
                    now,
                ],
            )
            .map_err(sqlite_error("record a failed message"))?;
        Ok(())
    }

    /// Writes or replaces the mapping of one occurrence, inside `tx`.
    fn put_mapping(tx: &rusqlite::Transaction<'_>, settled: &Settled<'_>, now: &str) -> rusqlite::Result<()> {
        let relationship = &settled.relationship;
        tx.execute(
            "INSERT INTO transfer_mappings (archive_id, source_account_id, source_folder, source_uid_validity,
                 source_local_uid, destination_account_id, destination_folder, destination_epoch, destination_uid,
                 object_hash, origin, flags_set, verification_level, verified_at, job_id, created_at, updated_at,
                 flags_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16, ?17)
             ON CONFLICT (archive_id, source_account_id, source_folder, source_uid_validity, source_local_uid,
                 destination_account_id, destination_folder) DO UPDATE SET
                 destination_epoch = excluded.destination_epoch, destination_uid = excluded.destination_uid,
                 object_hash = excluded.object_hash, origin = excluded.origin, flags_set = excluded.flags_set,
                 verification_level = excluded.verification_level, verified_at = excluded.verified_at,
                 job_id = excluded.job_id, updated_at = excluded.updated_at, flags_seen = excluded.flags_seen",
            rusqlite::params![
                relationship.archive.to_string(),
                relationship.source_account.to_string(),
                settled.source.folder,
                settled.source.uid_validity,
                settled.source.local_uid,
                relationship.destination_account.to_string(),
                settled.place.folder,
                settled.place.epoch,
                settled.place.uid,
                settled.object_hash.to_hex(),
                settled.origin.as_str(),
                settled.flags_set,
                settled.verification_level,
                (settled.verification_level > 1).then_some(now),
                settled.job.to_string(),
                now,
                settled.flags_seen,
            ],
        )?;
        Ok(())
    }

    /// The server accepted the message and it is known where it is: the
    /// item becomes `acknowledged` and the mapping is written, in one
    /// transaction (specification 9.5, steps 3 and 6).
    ///
    /// # Errors
    ///
    /// A storage error, which includes the destination message already
    /// being claimed by another occurrence.
    pub fn acknowledged(&self, item: i64, settled: &Settled<'_>) -> Result<(), PersistenceError> {
        let write = || sqlite_error("record an accepted message");
        let now = self.now();
        let tx = self.db.conn().unchecked_transaction().map_err(write())?;
        tx.execute(
            "UPDATE job_items SET state = 'acknowledged', destination_epoch = ?2, destination_uid = ?3,
                 verification_level = ?4, error_code = NULL, error_message = NULL, updated_at = ?5
             WHERE id = ?1",
            rusqlite::params![
                item,
                settled.place.epoch,
                settled.place.uid,
                settled.verification_level,
                now
            ],
        )
        .map_err(write())?;
        Self::put_mapping(&tx, settled, &now).map_err(write())?;
        tx.commit().map_err(write())
    }

    /// The item is finished at this verification level; the mapping gets
    /// the same level. `metadata_kept` is false if the destination showed
    /// other flags or another date than were sent; the row remembers it.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn done(&self, item: i64, settled: &Settled<'_>, metadata_kept: bool) -> Result<(), PersistenceError> {
        let write = || sqlite_error("record a verified message");
        let now = self.now();
        let tx = self.db.conn().unchecked_transaction().map_err(write())?;
        tx.execute(
            "UPDATE job_items SET state = 'done', verification_level = ?2, updated_at = ?3, error_code = ?4
             WHERE id = ?1",
            rusqlite::params![
                item,
                settled.verification_level,
                now,
                (!metadata_kept).then_some("metadata_not_preserved")
            ],
        )
        .map_err(write())?;
        Self::put_mapping(&tx, settled, &now).map_err(write())?;
        tx.commit().map_err(write())
    }

    /// Records an occurrence that was assigned to a message already at
    /// the destination: a `matched_existing` item and its mapping, in one
    /// transaction. Nothing was or will be written to that message (MT-5).
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn matched_existing(
        &self,
        folder_ordinal: u32,
        byte_length: u64,
        settled: &Settled<'_>,
    ) -> Result<(), PersistenceError> {
        let write = || sqlite_error("record a message that was already there");
        let now = self.now();
        let tx = self.db.conn().unchecked_transaction().map_err(write())?;
        tx.execute(
            "INSERT INTO job_items (job_id, folder_ordinal, source_folder, source_uid_validity, source_local_uid,
                 object_hash, byte_length, state, destination_folder, destination_epoch, destination_uid, attempts,
                 verification_level, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'matched_existing', ?8, ?9, ?10, 0, ?11, ?12, ?12)
             ON CONFLICT (job_id, source_folder, source_uid_validity, source_local_uid) DO UPDATE SET
                 state = 'matched_existing', destination_folder = excluded.destination_folder,
                 destination_epoch = excluded.destination_epoch, destination_uid = excluded.destination_uid,
                 verification_level = excluded.verification_level, error_code = NULL, error_message = NULL,
                 updated_at = excluded.updated_at",
            rusqlite::params![
                settled.job.to_string(),
                folder_ordinal,
                settled.source.folder,
                settled.source.uid_validity,
                settled.source.local_uid,
                settled.object_hash.to_hex(),
                signed(byte_length),
                settled.place.folder,
                settled.place.epoch,
                settled.place.uid,
                settled.verification_level,
                now,
            ],
        )
        .map_err(write())?;
        Self::put_mapping(&tx, settled, &now).map_err(write())?;
        tx.commit().map_err(write())
    }

    /// Every mapping from one archived folder to one destination folder,
    /// by the occurrence's (UIDVALIDITY, UID).
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn mappings(
        &self,
        relationship: &Relationship,
        source_folder: &[u8],
        destination_folder: &[u8],
    ) -> Result<HashMap<(u32, u32), MappingRecord>, PersistenceError> {
        let read = || sqlite_error("read where messages were copied to");
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT source_uid_validity, source_local_uid, destination_epoch, destination_uid, object_hash,
                     origin, verification_level, flags_set, flags_seen, job_id
                 FROM transfer_mappings
                 WHERE archive_id = ?1 AND source_account_id = ?2 AND source_folder = ?3
                   AND destination_account_id = ?4 AND destination_folder = ?5",
            )
            .map_err(read())?;
        let rows = statement
            .query_map(
                rusqlite::params![
                    relationship.archive.to_string(),
                    relationship.source_account.to_string(),
                    source_folder,
                    relationship.destination_account.to_string(),
                    destination_folder,
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, String>(9)?,
                    ))
                },
            )
            .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
            .map_err(read())?;
        let mut found = HashMap::with_capacity(rows.len());
        for (validity, local_uid, epoch, uid, object_hash, origin, level, flags_set, flags_seen, job) in rows {
            // A row this version cannot read is skipped: the message is
            // then looked for by its content, which is always safe.
            let (Some(validity), Some(local_uid), Some(epoch), Some(uid), Some(origin)) = (
                unsigned32(Some(validity)),
                unsigned32(Some(local_uid)),
                unsigned32(Some(epoch)),
                unsigned32(Some(uid)),
                MappingOrigin::parse(&origin),
            ) else {
                continue;
            };
            found.insert(
                (validity, local_uid),
                MappingRecord {
                    epoch,
                    uid,
                    object_hash,
                    origin,
                    verification_level: u8::try_from(level).unwrap_or(0),
                    flags_set,
                    flags_seen,
                    job,
                },
            );
        }
        Ok(found)
    }

    /// A message that was accepted earlier has now been fetched back and
    /// compared: the mapping gets the level reached, and the job's own row
    /// for the occurrence, if it has one that still waits for this,
    /// becomes `done`. This is how a continued job finishes a check that a
    /// stop cut short.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn verified_later(&self, settled: &Settled<'_>) -> Result<(), PersistenceError> {
        let write = || sqlite_error("record a verified message");
        let now = self.now();
        let tx = self.db.conn().unchecked_transaction().map_err(write())?;
        tx.execute(
            "UPDATE job_items SET state = 'done', verification_level = ?5, updated_at = ?6
             WHERE job_id = ?1 AND source_folder = ?2 AND source_uid_validity = ?3 AND source_local_uid = ?4
               AND state = 'acknowledged'",
            rusqlite::params![
                settled.job.to_string(),
                settled.source.folder,
                settled.source.uid_validity,
                settled.source.local_uid,
                settled.verification_level,
                now
            ],
        )
        .map_err(write())?;
        Self::put_mapping(&tx, settled, &now).map_err(write())?;
        tx.commit().map_err(write())
    }

    /// Records the flags MailSave has just set on a message it created
    /// (`flags_set`) and what the destination shows for it now
    /// (`flags_seen`), after a flag sync (FS-2).
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn flags_synced(
        &self,
        relationship: &Relationship,
        source: &ArchivedOccurrence,
        destination_folder: &[u8],
        flags_set: &str,
        flags_seen: &str,
    ) -> Result<(), PersistenceError> {
        self.db
            .conn()
            .execute(
                "UPDATE transfer_mappings SET flags_set = ?7, flags_seen = ?8, updated_at = ?9
                 WHERE archive_id = ?1 AND source_account_id = ?2 AND source_folder = ?3
                   AND source_uid_validity = ?4 AND source_local_uid = ?5 AND destination_account_id = ?6
                   AND destination_folder = ?10 AND origin = 'created'",
                rusqlite::params![
                    relationship.archive.to_string(),
                    relationship.source_account.to_string(),
                    source.folder,
                    source.uid_validity,
                    source.local_uid,
                    relationship.destination_account.to_string(),
                    flags_set,
                    flags_seen,
                    self.now(),
                    destination_folder,
                ],
            )
            .map_err(sqlite_error("record the flags that were set"))?;
        Ok(())
    }

    /// The occurrences of one archived folder whose `APPEND` to
    /// `destination_folder` (under `epoch`) has an unknown outcome on
    /// record, from any job into that account, each with the lowest UID
    /// the message can have if it did arrive.
    ///
    /// A later run that finds such a message at or above that UID has
    /// most likely found its own upload, and says so in its report
    /// instead of calling it "already there".
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn unknown_outcomes(
        &self,
        destination_account: AccountId,
        source_folder: &[u8],
        destination_folder: &[u8],
        epoch: u32,
    ) -> Result<HashMap<(u32, u32), u32>, PersistenceError> {
        let read = || sqlite_error("read the messages with an unknown outcome");
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT i.source_uid_validity, i.source_local_uid, MIN(i.boundary_uid)
                 FROM job_items i JOIN jobs j ON j.id = i.job_id
                 WHERE j.account_id = ?1 AND i.state IN ('needs_reconciliation', 'append_intent')
                   AND i.source_folder = ?2
                   AND i.destination_folder = ?3 AND i.destination_epoch = ?4 AND i.boundary_uid IS NOT NULL
                 GROUP BY i.source_uid_validity, i.source_local_uid",
            )
            .map_err(read())?;
        let rows: Vec<(i64, i64, i64)> = statement
            .query_map(
                rusqlite::params![
                    destination_account.to_string(),
                    source_folder,
                    destination_folder,
                    epoch
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .and_then(Iterator::collect)
            .map_err(read())?;
        Ok(rows
            .into_iter()
            .filter_map(|(validity, local_uid, boundary)| {
                Some((
                    (u32::try_from(validity).ok()?, u32::try_from(local_uid).ok()?),
                    u32::try_from(boundary).ok()?,
                ))
            })
            .collect())
    }

    /// The occurrences of one archived folder that `job` added with their
    /// flags or date not kept by the destination. A continued job reads
    /// this so that its report does not forget what its first part saw.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn metadata_not_kept(&self, job: JobId, source_folder: &[u8]) -> Result<HashSet<(u32, u32)>, PersistenceError> {
        let read = || sqlite_error("read the job's messages");
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT source_uid_validity, source_local_uid FROM job_items
                 WHERE job_id = ?1 AND source_folder = ?2 AND error_code = 'metadata_not_preserved'",
            )
            .map_err(read())?;
        let rows: Vec<(i64, i64)> = statement
            .query_map(rusqlite::params![job.to_string(), source_folder], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .and_then(Iterator::collect)
            .map_err(read())?;
        Ok(rows
            .into_iter()
            .filter_map(|(validity, local_uid)| Some((u32::try_from(validity).ok()?, u32::try_from(local_uid).ok()?)))
            .collect())
    }

    /// The UIDs in one destination folder and epoch that this relationship
    /// has already claimed, from whichever archived folder. A claimed
    /// message is never offered to a second occurrence (ID-2).
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn claimed_uids(
        &self,
        relationship: &Relationship,
        destination_folder: &[u8],
        epoch: u32,
    ) -> Result<HashSet<u32>, PersistenceError> {
        let read = || sqlite_error("read which destination messages are accounted for");
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT destination_uid FROM transfer_mappings
                 WHERE archive_id = ?1 AND source_account_id = ?2 AND destination_account_id = ?3
                   AND destination_folder = ?4 AND destination_epoch = ?5",
            )
            .map_err(read())?;
        let rows: Vec<i64> = statement
            .query_map(
                rusqlite::params![
                    relationship.archive.to_string(),
                    relationship.source_account.to_string(),
                    relationship.destination_account.to_string(),
                    destination_folder,
                    epoch,
                ],
                |row| row.get(0),
            )
            .and_then(Iterator::collect)
            .map_err(read())?;
        Ok(rows.into_iter().filter_map(|uid| u32::try_from(uid).ok()).collect())
    }

    /// The items of a job in `state`, oldest first, at most `limit`.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn items_in_state(
        &self,
        job: JobId,
        state: ItemState,
        limit: u32,
    ) -> Result<Vec<ItemRecord>, PersistenceError> {
        let read = || sqlite_error("read the job's messages");
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT id, folder_ordinal, source_folder, source_uid_validity, source_local_uid, object_hash,
                     byte_length, state, destination_folder, destination_epoch, destination_uid, boundary_uid,
                     attempt_id, verification_level, error_code, error_message
                 FROM job_items WHERE job_id = ?1 AND state = ?2 ORDER BY id LIMIT ?3",
            )
            .map_err(read())?;
        let rows = statement
            .query_map(rusqlite::params![job.to_string(), state.as_str(), limit], |row| {
                Ok(ItemRecord {
                    id: row.get(0)?,
                    folder_ordinal: row.get(1)?,
                    source: ArchivedOccurrence {
                        folder: row.get(2)?,
                        uid_validity: row.get(3)?,
                        local_uid: row.get(4)?,
                    },
                    object_hash: row.get(5)?,
                    byte_length: u64::try_from(row.get::<_, i64>(6)?).unwrap_or(0),
                    state,
                    destination_folder: row.get(8)?,
                    destination_epoch: unsigned32(row.get(9)?),
                    destination_uid: unsigned32(row.get(10)?),
                    boundary_uid: unsigned32(row.get(11)?),
                    attempt_id: row.get(12)?,
                    verification_level: row
                        .get::<_, Option<i64>>(13)?
                        .and_then(|level| u8::try_from(level).ok()),
                    error_code: row.get(14)?,
                    error_message: row.get(15)?,
                })
            })
            .and_then(Iterator::collect)
            .map_err(read())?;
        Ok(rows)
    }

    /// How many items of a job are in each state.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn state_counts(&self, job: JobId) -> Result<HashMap<ItemState, u64>, PersistenceError> {
        let read = || sqlite_error("count the job's messages");
        let mut statement = self
            .db
            .conn()
            .prepare("SELECT state, COUNT(*) FROM job_items WHERE job_id = ?1 GROUP BY state")
            .map_err(read())?;
        let rows: Vec<(String, i64)> = statement
            .query_map([job.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))
            .and_then(Iterator::collect)
            .map_err(read())?;
        Ok(rows
            .into_iter()
            .filter_map(|(state, count)| Some((ItemState::parse(&state)?, u64::try_from(count).unwrap_or(0))))
            .collect())
    }

    /// How many mappings one relationship has, over all folders.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn mapping_count(&self, relationship: &Relationship) -> Result<u64, PersistenceError> {
        let count: Option<i64> = self
            .db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM transfer_mappings
                 WHERE archive_id = ?1 AND source_account_id = ?2 AND destination_account_id = ?3",
                rusqlite::params![
                    relationship.archive.to_string(),
                    relationship.source_account.to_string(),
                    relationship.destination_account.to_string(),
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_error("count the mappings"))?;
        Ok(u64::try_from(count.unwrap_or(0)).unwrap_or(0))
    }
}
