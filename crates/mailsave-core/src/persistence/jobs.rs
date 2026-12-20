//! The job tables: `jobs` and `job_folders`.
//!
//! [`JobStore`] is the only code that reads or writes them. Its one
//! important rule is in [`JobStore::transition`]: a job's state changes
//! only through the state machine ([`JobState::can_become`]), checked
//! inside the same write transaction that makes the change, so two
//! programs sharing the database cannot both move a job (JB-1).
//!
//! Every change is committed before the caller hears that it worked
//! (DB-1): the database runs with `synchronous = FULL`.

use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior};

use super::database::AppDatabase;
use super::error::{PersistenceError, sqlite_error};
use crate::accounts::{AccountJobs, JobUsage};
use crate::clock::Timestamp;
use crate::ids::{AccountId, JobId};
use crate::jobs::{JobError, JobFolderCounts, JobFolderRecord, JobKind, JobRecord, JobState, NewJob, RequestedAction};

const COLUMNS: &str = "id, kind, state, account_id, account_name, archive_path, queue_position, requested_action, \
                       created_at, updated_at, started_at, finished_at, error_code, error_message";

/// Reads and writes jobs. Get one from [`AppDatabase::jobs`].
#[derive(Debug)]
pub struct JobStore<'db> {
    db: &'db AppDatabase,
}

type RawJob = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn raw_job(row: &Row<'_>) -> rusqlite::Result<RawJob> {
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
    ))
}

fn job_from(raw: RawJob) -> Result<JobRecord, JobError> {
    let (
        id,
        kind,
        state,
        account,
        account_name,
        archive_path,
        position,
        requested,
        created,
        updated,
        started,
        finished,
        error_code,
        error_message,
    ) = raw;
    let corrupt = |reason: String| JobError::Corrupt { id: id.clone(), reason };
    let time = |column: &str, text: &str| {
        Timestamp::parse_rfc3339(text).map_err(|error| corrupt(format!("{column} is not a time ({error})")))
    };
    Ok(JobRecord {
        id: JobId::parse(&id).map_err(|error| corrupt(format!("its ID is not valid ({error})")))?,
        kind: JobKind::parse(&kind)
            .ok_or_else(|| corrupt(format!("\"{kind}\" is not a kind of job this version knows")))?,
        state: JobState::parse(&state)
            .ok_or_else(|| corrupt(format!("\"{state}\" is not a state this version knows")))?,
        account_id: AccountId::parse(&account)
            .map_err(|error| corrupt(format!("its account ID is not valid ({error})")))?,
        account_name,
        archive_path,
        queue_position: position
            .map(|position| u64::try_from(position).map_err(|_| corrupt("its queue position is negative".into())))
            .transpose()?,
        requested: requested
            .map(|text| {
                RequestedAction::parse(&text)
                    .ok_or_else(|| corrupt(format!("\"{text}\" is not a request this version knows")))
            })
            .transpose()?,
        created_at: time("created_at", &created)?,
        updated_at: time("updated_at", &updated)?,
        started_at: started.as_deref().map(|text| time("started_at", text)).transpose()?,
        finished_at: finished.as_deref().map(|text| time("finished_at", text)).transpose()?,
        error_code,
        error_message,
    })
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl<'db> JobStore<'db> {
    pub(crate) fn new(db: &'db AppDatabase) -> Self {
        Self { db }
    }

    fn transaction(&self) -> Result<Transaction<'db>, PersistenceError> {
        Transaction::new_unchecked(self.db.conn(), TransactionBehavior::Immediate)
            .map_err(sqlite_error("start a change"))
    }

    /// Stores a new job in the `draft` state.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn create(&self, new: &NewJob) -> Result<JobRecord, JobError> {
        let id = JobId::new_random();
        let now = self.db.now().to_rfc3339();
        self.db
            .conn()
            .execute(
                "INSERT INTO jobs (id, kind, state, account_id, account_name, archive_path, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                rusqlite::params![
                    id.to_string(),
                    new.kind.as_str(),
                    JobState::Draft.as_str(),
                    new.account_id.to_string(),
                    new.account_name,
                    new.archive_path,
                    now
                ],
            )
            .map_err(sqlite_error("save the job"))?;
        self.get(id)
    }

    /// One job by ID.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`], [`JobError::Corrupt`] or a storage error.
    pub fn get(&self, id: JobId) -> Result<JobRecord, JobError> {
        load(self.db.conn(), id)?.ok_or_else(|| JobError::NotFound {
            reference: id.to_string(),
        })
    }

    /// One job by its ID or by the first characters of its ID, as a person
    /// types it.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] if nothing matches, [`JobError::Ambiguous`] if
    /// several do.
    pub fn find(&self, reference: &str) -> Result<JobRecord, JobError> {
        let wanted = reference.trim().to_ascii_lowercase();
        let usable = !wanted.is_empty() && wanted.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        let mut matches = if usable {
            self.list()?
                .into_iter()
                .filter(|job| job.id.to_string().starts_with(&wanted))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let shown: String = reference.chars().take(40).collect();
        match matches.len() {
            0 => Err(JobError::NotFound { reference: shown }),
            1 => Ok(matches.remove(0)),
            _ => Err(JobError::Ambiguous { reference: shown }),
        }
    }

    /// Every job, newest first.
    ///
    /// # Errors
    ///
    /// [`JobError::Corrupt`] or a storage error.
    pub fn list(&self) -> Result<Vec<JobRecord>, JobError> {
        let read = || sqlite_error("list the jobs");
        let sql = format!("SELECT {COLUMNS} FROM jobs ORDER BY created_at DESC, rowid DESC");
        let mut statement = self.db.conn().prepare(&sql).map_err(read())?;
        let rows: Vec<RawJob> = statement
            .query_map([], raw_job)
            .and_then(Iterator::collect)
            .map_err(read())?;
        rows.into_iter().map(job_from).collect()
    }

    /// Moves a job to `to` if the state machine allows it from the state
    /// the job is in now, and returns the job as it then is.
    ///
    /// Entering `queued` gives the job the next place in the queue; leaving
    /// it gives the place up. The first move to `running` stamps the start
    /// time; a final state stamps the finish time. A request to pause or
    /// cancel is cleared once the job is no longer running.
    ///
    /// # Errors
    ///
    /// [`JobError::InvalidTransition`] if the move is not allowed, in which
    /// case nothing changed; [`JobError::NotFound`]; or a storage error.
    pub fn transition(&self, id: JobId, to: JobState) -> Result<JobRecord, JobError> {
        let write = || sqlite_error("save the job");
        let tx = self.transaction()?;
        let job = load(&tx, id)?.ok_or_else(|| JobError::NotFound {
            reference: id.to_string(),
        })?;
        if !job.state.can_become(to) {
            return Err(JobError::InvalidTransition {
                id,
                from: job.state,
                to,
            });
        }
        let now = self.db.now().to_rfc3339();
        let position: Option<i64> = if to == JobState::Queued {
            let highest: Option<i64> = tx
                .query_row("SELECT max(queue_position) FROM jobs", [], |row| row.get(0))
                .map_err(write())?;
            Some(highest.unwrap_or(0) + 1)
        } else {
            None
        };
        let keeps_request = matches!(to, JobState::Running | JobState::Pausing | JobState::Cancelling);
        tx.execute(
            "UPDATE jobs SET state = ?2, updated_at = ?3, queue_position = ?4,
                 heartbeat_at = CASE WHEN ?2 IN ('queued', 'planning') THEN ?3 ELSE NULL END,
                 requested_action = CASE WHEN ?5 THEN requested_action ELSE NULL END,
                 started_at = CASE WHEN ?2 = 'running' THEN coalesce(started_at, ?3) ELSE started_at END,
                 finished_at = CASE WHEN ?6 THEN ?3 ELSE NULL END
             WHERE id = ?1",
            rusqlite::params![id.to_string(), to.as_str(), now, position, keeps_request, to.is_final()],
        )
        .map_err(write())?;
        tx.commit().map_err(write())?;
        self.get(id)
    }

    /// Records that someone asked a job to pause or stop. The job's runner
    /// acts on it at its next safe boundary. A cancel is never weakened
    /// into a pause.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn request(&self, id: JobId, action: RequestedAction) -> Result<(), JobError> {
        let changed = self
            .db
            .conn()
            .execute(
                "UPDATE jobs SET requested_action = ?2, updated_at = ?3
                 WHERE id = ?1 AND (requested_action IS NULL OR requested_action <> 'cancel')",
                rusqlite::params![id.to_string(), action.as_str(), self.db.now().to_rfc3339()],
            )
            .map_err(sqlite_error("save the request"))?;
        if changed == 0 {
            // Either the job does not exist or a cancel is already recorded.
            self.get(id)?;
        }
        Ok(())
    }

    /// The pause or cancel that was asked for, if any.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn requested(&self, id: JobId) -> Result<Option<RequestedAction>, JobError> {
        Ok(self.get(id)?.requested)
    }

    /// Says that the program planning a job, or waiting to run a queued
    /// one, is still there. Neither holds the application lock, so this is
    /// how an abandoned one is told from a live one.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn heartbeat(&self, id: JobId) -> Result<(), JobError> {
        self.db
            .conn()
            .execute(
                "UPDATE jobs SET heartbeat_at = ?2 WHERE id = ?1 AND state IN ('queued', 'planning')",
                rusqlite::params![id.to_string(), self.db.now().to_rfc3339()],
            )
            .map_err(sqlite_error("save the job"))?;
        Ok(())
    }

    /// How many queued jobs are ahead of `id` in the queue and still have a
    /// program waiting to run them (a heartbeat at or after `alive_since`).
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn queued_ahead(&self, id: JobId, alive_since: Timestamp) -> Result<u64, JobError> {
        let job = self.get(id)?;
        let Some(position) = job.queue_position else {
            return Ok(0);
        };
        let ahead: i64 = self
            .db
            .conn()
            .query_row(
                "SELECT count(*) FROM jobs WHERE state = 'queued' AND queue_position < ?1 AND heartbeat_at >= ?2",
                rusqlite::params![signed(position), alive_since.to_rfc3339()],
                |row| row.get(0),
            )
            .map_err(sqlite_error("read the queue"))?;
        Ok(count(ahead))
    }

    /// Stores the job's plan as JSON text.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn set_plan(&self, id: JobId, plan_json: &str) -> Result<(), JobError> {
        self.set_text(id, "plan", Some(plan_json))
    }

    /// The job's plan as JSON text, if one was stored.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn plan(&self, id: JobId) -> Result<Option<String>, JobError> {
        self.text(id, "plan")
    }

    /// Stores the job's report as JSON text.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn set_summary(&self, id: JobId, report_json: &str) -> Result<(), JobError> {
        self.set_text(id, "summary", Some(report_json))
    }

    /// The job's report as JSON text, if one was stored.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn summary(&self, id: JobId) -> Result<Option<String>, JobError> {
        self.text(id, "summary")
    }

    /// Records the archive's ID for the run this job started, so that the
    /// archive's own record of the run can be found again after a crash.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn set_archive_run(&self, id: JobId, run_id: &str) -> Result<(), JobError> {
        self.set_text(id, "archive_run_id", Some(run_id))
    }

    /// The archive's ID for the job's most recent run, if it started one.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn archive_run(&self, id: JobId) -> Result<Option<String>, JobError> {
        self.text(id, "archive_run_id")
    }

    /// Records why the job failed or needs attention, or clears it.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`] or a storage error.
    pub fn set_error(&self, id: JobId, error: Option<(&str, &str)>) -> Result<(), JobError> {
        self.set_text(id, "error_code", error.map(|(code, _)| code))?;
        self.set_text(id, "error_message", error.map(|(_, message)| message))
    }

    fn set_text(&self, id: JobId, column: &'static str, value: Option<&str>) -> Result<(), JobError> {
        // `column` is one of this file's own constants, never outside text.
        let sql = format!("UPDATE jobs SET {column} = ?2, updated_at = ?3 WHERE id = ?1");
        let changed = self
            .db
            .conn()
            .execute(
                &sql,
                rusqlite::params![id.to_string(), value, self.db.now().to_rfc3339()],
            )
            .map_err(sqlite_error("save the job"))?;
        if changed == 0 {
            return Err(JobError::NotFound {
                reference: id.to_string(),
            });
        }
        Ok(())
    }

    fn text(&self, id: JobId, column: &'static str) -> Result<Option<String>, JobError> {
        let sql = format!("SELECT {column} FROM jobs WHERE id = ?1");
        let found: Option<Option<String>> = self
            .db
            .conn()
            .query_row(&sql, [id.to_string()], |row| row.get(0))
            .optional()
            .map_err(sqlite_error("read the job"))?;
        found.ok_or_else(|| JobError::NotFound {
            reference: id.to_string(),
        })
    }

    /// Stores or replaces the outcome of one folder of a job.
    ///
    /// # Errors
    ///
    /// A storage error, including a job that does not exist.
    pub fn save_folder(&self, folder: &JobFolderRecord) -> Result<(), JobError> {
        let counts = &folder.counts;
        self.db
            .conn()
            .execute(
                "INSERT INTO job_folders (job_id, ordinal, wire_name, display_name, state, source_epoch, discovered,
                     stored, already_present, rebound, flags_updated, vanished, failed, skipped, bytes_stored, error,
                     updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT (job_id, ordinal) DO UPDATE SET wire_name = excluded.wire_name,
                     display_name = excluded.display_name, state = excluded.state,
                     source_epoch = excluded.source_epoch, discovered = excluded.discovered,
                     stored = excluded.stored, already_present = excluded.already_present,
                     rebound = excluded.rebound, flags_updated = excluded.flags_updated,
                     vanished = excluded.vanished, failed = excluded.failed, skipped = excluded.skipped,
                     bytes_stored = excluded.bytes_stored, error = excluded.error, updated_at = excluded.updated_at",
                rusqlite::params![
                    folder.job_id.to_string(),
                    folder.ordinal,
                    folder.wire_name,
                    folder.display_name,
                    folder.state,
                    folder.source_epoch,
                    signed(counts.discovered),
                    signed(counts.stored),
                    signed(counts.already_present),
                    signed(counts.rebound),
                    signed(counts.flags_updated),
                    signed(counts.vanished),
                    signed(counts.failed),
                    signed(counts.skipped),
                    signed(counts.bytes_stored),
                    folder.error,
                    self.db.now().to_rfc3339(),
                ],
            )
            .map_err(sqlite_error("save the folder's outcome"))?;
        Ok(())
    }

    /// The stored folder outcomes of a job, in plan order.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn folders(&self, id: JobId) -> Result<Vec<JobFolderRecord>, JobError> {
        let read = || sqlite_error("read the job's folders");
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT ordinal, wire_name, display_name, state, source_epoch, discovered, stored, already_present,
                     rebound, flags_updated, vanished, failed, skipped, bytes_stored, error
                 FROM job_folders WHERE job_id = ?1 ORDER BY ordinal",
            )
            .map_err(read())?;
        let rows = statement
            .query_map([id.to_string()], |row| {
                Ok(JobFolderRecord {
                    job_id: id,
                    ordinal: row.get(0)?,
                    wire_name: row.get(1)?,
                    display_name: row.get(2)?,
                    state: row.get(3)?,
                    source_epoch: row.get(4)?,
                    counts: JobFolderCounts {
                        discovered: count(row.get(5)?),
                        stored: count(row.get(6)?),
                        already_present: count(row.get(7)?),
                        rebound: count(row.get(8)?),
                        flags_updated: count(row.get(9)?),
                        vanished: count(row.get(10)?),
                        failed: count(row.get(11)?),
                        skipped: count(row.get(12)?),
                        bytes_stored: count(row.get(13)?),
                    },
                    error: row.get(14)?,
                })
            })
            .and_then(Iterator::collect)
            .map_err(read())?;
        Ok(rows)
    }

    /// Removes the stored folder outcomes of a job, before it runs again.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn clear_folders(&self, id: JobId) -> Result<(), JobError> {
        self.db
            .conn()
            .execute("DELETE FROM job_folders WHERE job_id = ?1", [id.to_string()])
            .map_err(sqlite_error("clear the job's folders"))?;
        Ok(())
    }

    /// Marks every job that was cut short as `interrupted` and returns
    /// their IDs: jobs that were running, verifying, pausing or cancelling,
    /// and planning or queued jobs whose program has not been heard from
    /// since `queue_alive_since`.
    ///
    /// **Call this only while holding the application lock.** The lock is
    /// what proves no other program is running those jobs (DB-2, DB-4).
    /// Nothing is ever resumed here (J-4).
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn mark_interrupted(&self, queue_alive_since: Timestamp) -> Result<Vec<JobId>, JobError> {
        let write = || sqlite_error("mark interrupted jobs");
        let tx = self.transaction()?;
        let mut found: Vec<JobId> = Vec::new();
        {
            let mut statement = tx
                .prepare("SELECT id, state, heartbeat_at FROM jobs WHERE state NOT IN ('completed', 'completed_with_warnings', 'failed', 'cancelled')")
                .map_err(write())?;
            let rows: Vec<(String, String, Option<String>)> = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .and_then(Iterator::collect)
                .map_err(write())?;
            let alive = queue_alive_since.to_rfc3339();
            for (id, state, heartbeat) in rows {
                let (Ok(id), Some(state)) = (JobId::parse(&id), JobState::parse(&state)) else {
                    // A row this version cannot read is left exactly as it is.
                    continue;
                };
                // Planning and waiting in the queue happen without the lock,
                // so only a missing heartbeat shows they were abandoned.
                let outside_lock = matches!(state, JobState::Queued | JobState::Planning);
                let abandoned = outside_lock && heartbeat.is_none_or(|at| at < alive);
                if (state.is_active() && !outside_lock) || abandoned {
                    found.push(id);
                }
            }
        }
        let now = self.db.now().to_rfc3339();
        for id in &found {
            tx.execute(
                "UPDATE jobs SET state = 'interrupted', updated_at = ?2, queue_position = NULL, heartbeat_at = NULL,
                     requested_action = NULL WHERE id = ?1",
                rusqlite::params![id.to_string(), now],
            )
            .map_err(write())?;
            // An APPEND whose answer the dead program never heard may or
            // may not have added its message. It is never sent again
            // blindly (DB-2, AP-1).
            tx.execute(
                "UPDATE job_items SET state = 'needs_reconciliation', error_code = 'interrupted',
                     error_message = 'MailSave ended before the mail server answered. The message may or may not \
                     have been added.', updated_at = ?2
                 WHERE job_id = ?1 AND state = 'append_intent'",
                rusqlite::params![id.to_string(), now],
            )
            .map_err(write())?;
        }
        tx.commit().map_err(write())?;
        Ok(found)
    }
}

fn load(conn: &rusqlite::Connection, id: JobId) -> Result<Option<JobRecord>, JobError> {
    let sql = format!("SELECT {COLUMNS} FROM jobs WHERE id = ?1");
    conn.query_row(&sql, [id.to_string()], raw_job)
        .optional()
        .map_err(sqlite_error("read the job"))?
        .map(job_from)
        .transpose()
}

impl AccountJobs for JobStore<'_> {
    /// Jobs that would be cut off if the account were removed (AC-6).
    fn usage(&self, account: AccountId) -> Result<JobUsage, PersistenceError> {
        let mut statement = self
            .db
            .conn()
            .prepare("SELECT state FROM jobs WHERE account_id = ?1")
            .map_err(sqlite_error("read the jobs"))?;
        let states: Vec<String> = statement
            .query_map([account.to_string()], |row| row.get(0))
            .and_then(Iterator::collect)
            .map_err(sqlite_error("read the jobs"))?;
        let mut usage = JobUsage::default();
        for state in states.iter().filter_map(|state| JobState::parse(state)) {
            if state.is_active() || state == JobState::Queued {
                usage.running += 1;
            } else if state.is_resumable() {
                usage.paused += 1;
            }
        }
        Ok(usage)
    }
}
