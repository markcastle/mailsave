//! The restore use case: a job from request to report.
//!
//! [`RestoreService`] is what the command line calls. It joins the job
//! record, the application lock, the planner and the engine, exactly as
//! [`crate::backup::BackupService`] does for a backup, and shares its
//! queue: one job runs at a time, whatever its kind (J-1, CLI-3).
//!
//! ```text
//! restore()                              job state
//! ---------                              ---------
//! create the job                         draft
//! plan (reads only)                      planning
//!   mapping conflicts?                   needs_attention   (nothing was sent; the plan says what to decide)
//! store the plan                         ready
//! wait for a turn, take the lock         queued -> running
//!   open the archive read-only
//!   run_restore                          running -> verifying
//! store the report                       completed, completed_with_warnings, failed,
//! release the lock                       paused, cancelled or needs_attention
//! ```
//!
//! # Continuing a job that stopped
//!
//! [`RestoreService::resume`] takes a paused, interrupted or
//! needs-attention restore job back into the queue with the plan it was
//! started with (J-2, J-4, JB-2). Nothing is remembered in memory between
//! the two runs; everything the second one knows comes from the database:
//!
//! - a message the first run added and checked is on record and is not
//!   looked at again;
//! - a message it added but could not check before the stop is fetched
//!   back and checked now;
//! - a message whose upload was in flight (the record says "intent", or
//!   "unknown outcome") is looked for at the destination by its content.
//!   If it is there it is adopted; if not, it is sent. It is never sent
//!   on a guess (AP-1);
//! - a message that failed is tried again.
//!
//! The plan is checked again first (PL-4): an edited account or a plan
//! older than a day stops the job as "needs attention" before anything
//! is sent. Starting a new restore instead of resuming is always safe
//! too, and does the same looking.

use std::path::{Path, PathBuf};

use crate::accounts::Account;
use crate::archive::FsArchiveReader;
use crate::backup::service::{HEARTBEAT, JobTracker, Runtime, ServiceError, Turn, needs_person, sentence, settle_path};
use crate::backup::{BackupService, SourceConnector, TimeSource};
use crate::clock::Clock;
use crate::ids::JobId;
use crate::imap::MailboxWriter;
use crate::jobs::{JobFolderCounts, JobFolderRecord, JobKind, JobRecord, JobState, NewJob};
use crate::persistence::{AppDatabase, ItemState};

use super::engine::{RestoreObserver, RestoreOptions, RestoreParts, RestoreProgress, run_restore};
use super::plan::{RestorePlan, RestorePolicies};
use super::planner::{PlanParts, PlannedRestore, RestoreError, RestoreRequest, plan_restore};
use super::report::{RestoreFolderReport, RestoreReport};

/// What to restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreJobRequest {
    /// The archive directory.
    pub archive_path: PathBuf,
    /// Which archived account, for an archive that holds several.
    pub archived_account: Option<String>,
    /// What the person chose.
    pub policies: RestorePolicies,
    /// The largest message MailSave handles in memory.
    pub max_message_bytes: u64,
}

/// Hears about a restore job as it goes. Every call happens after the
/// change it reports is committed.
pub trait RestoreEvents {
    /// The plan is made and stored.
    fn planned(&mut self, _job: &JobRecord, _plan: &RestorePlan) {}
    /// The job is queued behind `ahead` others.
    fn waiting(&mut self, _job: &JobRecord, _ahead: u64) {}
    /// The job changed state.
    fn state(&mut self, _job: &JobRecord) {}
    /// A progress snapshot.
    fn progress(&mut self, _progress: &RestoreProgress) {}
}

/// Events nobody listens to.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRestoreEvents;

impl RestoreEvents for NoRestoreEvents {}

/// How a restore job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOutcome {
    /// The job in its final state.
    pub job: JobRecord,
    /// The plan, if planning got that far.
    pub plan: Option<RestorePlan>,
    /// The report, if the job ran.
    pub report: Option<RestoreReport>,
}

/// The restore use case. See the module notes.
pub struct RestoreService<'a> {
    database: &'a AppDatabase,
    jobs: BackupService<'a>,
    clock: &'a dyn Clock,
    options: RestoreOptions,
}

impl std::fmt::Debug for RestoreService<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestoreService").finish_non_exhaustive()
    }
}

impl<'a> RestoreService<'a> {
    /// A service over the application database in `data_dir`.
    #[must_use]
    pub fn new(database: &'a AppDatabase, data_dir: &Path, clock: &'a dyn Clock) -> Self {
        Self {
            database,
            jobs: BackupService::new(database, data_dir, clock),
            clock,
            options: RestoreOptions::default(),
        }
    }

    /// Replaces the engine's settings.
    #[must_use]
    pub fn with_options(mut self, options: RestoreOptions) -> Self {
        self.options = options;
        self
    }

    /// For tests: how often a queued job looks whether it is its turn.
    #[must_use]
    pub fn with_queue_poll(mut self, queue_poll: std::time::Duration) -> Self {
        self.jobs = self.jobs.with_queue_poll(queue_poll);
        self
    }

    fn unreadable(id: JobId, what: &'static str, reason: impl ToString) -> ServiceError {
        ServiceError::Unreadable {
            id,
            what,
            reason: reason.to_string(),
        }
    }

    /// Makes the plan of a restore without creating a job: the dry run.
    /// Nothing is sent that changes the destination (PL-2).
    ///
    /// # Errors
    ///
    /// [`RestoreError`] if the archive cannot be opened or read, the
    /// request names something it does not hold, or the destination
    /// cannot be listed.
    pub async fn plan<C, T>(
        &self,
        destination: &Account,
        request: &RestoreJobRequest,
        runtime: Runtime<'_, C, T>,
    ) -> Result<PlannedRestore, RestoreError>
    where
        C: SourceConnector,
        T: TimeSource,
    {
        let archive_path = std::path::absolute(&request.archive_path).unwrap_or_else(|_| request.archive_path.clone());
        let archive = FsArchiveReader::open(&archive_path)?;
        let transfers = self.database.transfers();
        plan_restore(
            PlanParts {
                connector: runtime.connector,
                time: runtime.time,
                clock: self.clock,
                stop: runtime.stop,
                retry: self.options.retry,
                keepalive_after: self.options.keepalive_after,
            },
            &RestoreRequest {
                archive_path: &archive_path,
                archived_account: request.archived_account.as_deref(),
                destination,
                policies: request.policies.clone(),
                max_message_bytes: request.max_message_bytes,
            },
            &archive,
            &transfers,
        )
        .await
    }

    fn create_job(&self, destination: &Account, archive_path: &Path) -> Result<JobRecord, ServiceError> {
        let store = self.database.jobs();
        let job = store.create(&NewJob {
            kind: JobKind::Restore,
            account_id: destination.id(),
            account_name: destination.display_name().to_owned(),
            archive_path: std::path::absolute(archive_path)
                .unwrap_or_else(|_| archive_path.to_path_buf())
                .to_string_lossy()
                .into_owned(),
        })?;
        Ok(store.transition(job.id, JobState::Planning)?)
    }

    /// Plans and runs a restore as one job.
    ///
    /// A restore that could not be planned, or whose folder mapping needs
    /// decisions, is not an error of this call: the job records it and is
    /// returned without a report.
    ///
    /// # Errors
    ///
    /// [`ServiceError`] only if MailSave's own job record cannot be
    /// written.
    pub async fn restore<C, T, E>(
        &self,
        destination: &Account,
        request: &RestoreJobRequest,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<RestoreOutcome, ServiceError>
    where
        C: SourceConnector,
        C::Session: MailboxWriter,
        T: TimeSource,
        E: RestoreEvents,
    {
        let store = self.database.jobs();
        let job = self.create_job(destination, &request.archive_path)?;
        events.state(&job);
        let Runtime { connector, time, stop } = runtime;
        let planned = {
            let planning = self.plan(
                destination,
                request,
                Runtime {
                    connector: &mut *connector,
                    time: &mut *time,
                    stop,
                },
            );
            tokio::pin!(planning);
            let mut beat = tokio::time::interval(HEARTBEAT);
            loop {
                tokio::select! {
                    planned = &mut planning => break planned,
                    _ = beat.tick() => store.heartbeat(job.id)?,
                }
            }
        };
        match planned {
            Ok(planned) => {
                self.run_planned(
                    job.id,
                    destination,
                    planned.plan,
                    Runtime { connector, time, stop },
                    events,
                )
                .await
            }
            Err(error) => {
                let (to, code) = match &error {
                    RestoreError::Stopped => (JobState::Cancelled, "stopped"),
                    RestoreError::Destination(failure) if needs_person(failure.class) => {
                        (JobState::NeedsAttention, "planning_failed")
                    }
                    _ => (JobState::Failed, "planning_failed"),
                };
                store.set_error(job.id, Some((code, &sentence(&error.to_string()))))?;
                let job = store.transition(job.id, to)?;
                events.state(&job);
                Ok(RestoreOutcome {
                    job,
                    plan: None,
                    report: None,
                })
            }
        }
    }

    /// Runs a plan that [`RestoreService::plan`] made and the person has
    /// seen, as a new job.
    ///
    /// # Errors
    ///
    /// [`ServiceError::PlanForAnotherAccount`] if the plan's destination
    /// is not `destination`, or if the job record cannot be written.
    pub async fn restore_planned<C, T, E>(
        &self,
        destination: &Account,
        planned: PlannedRestore,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<RestoreOutcome, ServiceError>
    where
        C: SourceConnector,
        C::Session: MailboxWriter,
        T: TimeSource,
        E: RestoreEvents,
    {
        if planned.plan.destination.id != destination.id().to_string() {
            return Err(ServiceError::PlanForAnotherAccount);
        }
        let job = self.create_job(destination, Path::new(&planned.plan.archive_path))?;
        events.state(&job);
        self.run_planned(job.id, destination, planned.plan, runtime, events)
            .await
    }

    async fn run_planned<C, T, E>(
        &self,
        id: JobId,
        destination: &Account,
        plan: RestorePlan,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<RestoreOutcome, ServiceError>
    where
        C: SourceConnector,
        C::Session: MailboxWriter,
        T: TimeSource,
        E: RestoreEvents,
    {
        let store = self.database.jobs();
        let json = plan.to_json().map_err(|error| Self::unreadable(id, "plan", error))?;
        store.set_plan(id, &json)?;
        if !plan.conflicts.is_empty() {
            // A24: nothing runs until each conflict has an explicit rule.
            let message = format!(
                "{} folder mapping(s) need a decision before anything is restored. {}",
                plan.conflicts.len(),
                plan.conflicts
                    .iter()
                    .map(|conflict| conflict.message.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            store.set_error(id, Some(("mapping_needs_decisions", &message)))?;
            let job = store.transition(id, JobState::NeedsAttention)?;
            events.planned(&job, &plan);
            events.state(&job);
            return Ok(RestoreOutcome {
                job,
                plan: Some(plan),
                report: None,
            });
        }
        let job = store.transition(id, JobState::Ready)?;
        events.planned(&job, &plan);
        events.state(&job);
        self.queue_and_run(id, destination, plan, runtime, events).await
    }

    /// Continues a paused, interrupted or needs-attention restore job
    /// with its stored plan, under the same job ID. See the module notes
    /// for what the continued run knows and does.
    ///
    /// # Errors
    ///
    /// [`ServiceError::WrongState`] if the job is not a restore, cannot
    /// be resumed from its state, or has no plan that can run;
    /// [`ServiceError::WrongAccount`] if `destination` is not the job's
    /// account; or a storage error.
    pub async fn resume<C, T, E>(
        &self,
        job: JobId,
        destination: &Account,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<RestoreOutcome, ServiceError>
    where
        C: SourceConnector,
        C::Session: MailboxWriter,
        T: TimeSource,
        E: RestoreEvents,
    {
        // A job a dead program left as "running" becomes resumable here,
        // and its open intents become "unknown outcome" (DB-2).
        self.jobs.recover()?;
        let store = self.database.jobs();
        let record = store.get(job)?;
        let wrong = |why: &'static str| ServiceError::WrongState {
            id: job,
            state: record.state.label(),
            why,
        };
        if record.kind != JobKind::Restore {
            return Err(wrong("it is not a restore"));
        }
        if !record.state.is_resumable() {
            return Err(wrong(if record.state.is_final() {
                "it is finished and cannot be resumed. Run the restore again; it does not repeat what is already \
                 there"
            } else {
                "it is being worked on by another MailSave window or command"
            }));
        }
        if record.account_id != destination.id() {
            return Err(ServiceError::WrongAccount { id: job });
        }
        let plan = match store.plan(job)? {
            None => None,
            Some(text) => Some(RestorePlan::from_json(&text).map_err(|error| Self::unreadable(job, "plan", error))?),
        };
        let Some(plan) = plan else {
            return Err(wrong("it stopped before it had a plan. Run the restore again instead"));
        };
        if !plan.conflicts.is_empty() {
            return Err(wrong(
                "its folder mapping still needs decisions. Run the restore again with a --map rule for each of \
                 them",
            ));
        }
        store.set_error(job, None)?;
        store.clear_folders(job)?;
        self.queue_and_run(job, destination, plan, runtime, events).await
    }

    /// Queues the job, waits for the application lock, and runs the plan.
    async fn queue_and_run<C, T, E>(
        &self,
        id: JobId,
        destination: &Account,
        plan: RestorePlan,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<RestoreOutcome, ServiceError>
    where
        C: SourceConnector,
        C::Session: MailboxWriter,
        T: TimeSource,
        E: RestoreEvents,
    {
        let store = self.database.jobs();
        let Runtime { connector, time, stop } = runtime;
        let lock = match self
            .jobs
            .take_turn(id, time, stop, &mut |job, ahead| match ahead {
                None => events.state(job),
                Some(ahead) => events.waiting(job, ahead),
            })
            .await?
        {
            Turn::Go(lock) => lock,
            Turn::Cancelled(job) => {
                return Ok(RestoreOutcome {
                    job,
                    plan: Some(plan),
                    report: None,
                });
            }
        };

        let archive = match FsArchiveReader::open(Path::new(&plan.archive_path)) {
            Ok(archive) => archive,
            Err(error) => {
                let message = sentence(&format!("The archive could not be opened: {error}"));
                store.set_error(id, Some(("archive_unavailable", &message)))?;
                let job = store.transition(id, JobState::Failed)?;
                events.state(&job);
                drop(lock);
                return Ok(RestoreOutcome {
                    job,
                    plan: Some(plan),
                    report: None,
                });
            }
        };
        let transfers = self.database.transfers();
        let mut observer = JobObserver {
            tracker: JobTracker::new(self.database.jobs(), id, stop),
            events,
        };
        let done = run_restore(
            RestoreParts {
                connector,
                time,
                clock: self.clock,
                stop,
                observer: &mut observer,
                options: self.options,
            },
            id,
            destination,
            &plan,
            &archive,
            &transfers,
        )
        .await;
        let JobObserver { tracker, events } = observer;
        let mut report = done.report;
        if let Some(failure) = &tracker.failure {
            report.warnings.push(format!(
                "MailSave could not keep its own record of this job up to date: {failure}"
            ));
        }
        let json = report
            .to_json()
            .map_err(|error| Self::unreadable(id, "report", error))?;
        store.set_summary(id, &json)?;
        match &report.error {
            Some(error) => store.set_error(id, Some((&error.code, &format!("{} {}", error.message, error.remedy))))?,
            None => store.set_error(id, None)?,
        }
        let mut job = store.get(id)?;
        for next in settle_path(tracker.state, done.end) {
            job = store.transition(id, next)?;
            events.state(&job);
        }
        drop(lock);
        Ok(RestoreOutcome {
            job,
            plan: Some(plan),
            report: Some(report),
        })
    }

    /// The stored plan of a restore job.
    ///
    /// # Errors
    ///
    /// [`ServiceError`] if the job is unknown or its plan cannot be read.
    pub fn plan_of(&self, reference: &str) -> Result<Option<RestorePlan>, ServiceError> {
        let store = self.database.jobs();
        let job = store.find(reference)?;
        match store.plan(job.id)? {
            None => Ok(None),
            Some(text) => RestorePlan::from_json(&text)
                .map(Some)
                .map_err(|error| Self::unreadable(job.id, "plan", error)),
        }
    }

    /// The report of a restore job.
    ///
    /// For a job that MailSave could not finish (the program ended while
    /// it ran), the report is drawn up from the per-message records, which
    /// are written before and after every `APPEND` and are therefore the
    /// truth about what was sent.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NoReport`] if the job never ran;
    /// [`ServiceError::Unreadable`] if the stored report cannot be read.
    pub fn report(&self, reference: &str) -> Result<RestoreReport, ServiceError> {
        self.jobs.recover()?;
        let store = self.database.jobs();
        let job = store.find(reference)?;
        if let Some(text) = store.summary(job.id)? {
            return RestoreReport::from_json(&text).map_err(|reason| Self::unreadable(job.id, "report", reason));
        }
        if job.started_at.is_none() {
            return Err(ServiceError::NoReport { id: job.id });
        }
        let plan = self.plan_of(reference)?.ok_or(ServiceError::NoReport { id: job.id })?;
        let states = self.database.transfers().state_counts(job.id)?;
        let count = |state: ItemState| states.get(&state).copied().unwrap_or(0);
        let totals = super::report::RestoreCounts {
            added: count(ItemState::Acknowledged) + count(ItemState::Done),
            acknowledged_only: count(ItemState::Acknowledged),
            matched_existing: count(ItemState::MatchedExisting),
            failed: count(ItemState::Failed),
            unresolved: count(ItemState::NeedsReconciliation) + count(ItemState::AppendIntent),
            ..super::report::RestoreCounts::default()
        };
        let ended = job.updated_at.to_rfc3339();
        Ok(RestoreReport {
            report_version: super::report::RESTORE_REPORT_VERSION,
            kind: "restore".to_owned(),
            job_id: job.id.to_string(),
            outcome: "interrupted".to_owned(),
            archive_path: plan.archive_path.clone(),
            archive_id: plan.archive_id.clone(),
            source: plan.source.clone(),
            destination: plan.destination.clone(),
            started_at: job.started_at.map_or_else(|| ended.clone(), |at| at.to_rfc3339()),
            finished_at: ended,
            seconds_elapsed: 0,
            security: Some(plan.security.clone()),
            weak_security: plan.uses_weak_security(),
            totals,
            folders: Vec::new(),
            failures: Vec::new(),
            failures_not_listed: 0,
            unresolved: Vec::new(),
            unresolved_not_listed: 0,
            quirks: Vec::new(),
            commands: super::report::DestinationCommands {
                sent: Vec::new(),
                within_destination_rule: true,
                violations: Vec::new(),
            },
            connection: crate::backup::report::ConnectionStats::default(),
            verification: super::report::RestoreVerification::of(&totals, false),
            warnings: vec![
                "MailSave ended while this job was running, so it could not write its own report. These counts \
                 come from the record it keeps of every message before and after sending it. A message counted \
                 as unresolved was being sent at that moment: it may or may not have arrived. Continue the job \
                 with `mailsave jobs resume`, or start the restore again: either looks for each message by \
                 content first and adds nothing twice."
                    .to_owned(),
            ],
            error: Some(crate::backup::report::ReportError {
                class: crate::backup::FailureClass::Storage.as_str().to_owned(),
                code: "interrupted".to_owned(),
                message: "MailSave ended while this job was running.".to_owned(),
                remedy: "Continue the job, or start the restore again. Neither repeats what is already there."
                    .to_owned(),
            }),
        })
    }
}

/// Forwards a restore run to the job record and to the caller's events.
struct JobObserver<'s, E> {
    tracker: JobTracker<'s>,
    events: &'s mut E,
}

impl<E: RestoreEvents> RestoreObserver for JobObserver<'_, E> {
    fn progress(&mut self, progress: &RestoreProgress) {
        self.events.progress(progress);
    }

    fn folder_finished(&mut self, ordinal: usize, folder: &RestoreFolderReport) {
        let counts = &folder.counts;
        let record = JobFolderRecord {
            job_id: self.tracker.job,
            ordinal: u32::try_from(ordinal).unwrap_or(u32::MAX),
            wire_name: crate::hex::decode(&folder.destination_wire_name_hex).unwrap_or_default(),
            display_name: folder.destination_display_name.clone(),
            state: folder.state.clone(),
            source_epoch: folder.destination_epoch,
            // The job list shares its columns between job kinds: for a
            // restore, "stored" is what was added to the destination.
            counts: JobFolderCounts {
                discovered: counts.in_scope,
                stored: counts.added,
                already_present: counts.already_restored + counts.matched_existing + counts.adopted,
                flags_updated: counts.flags_updated,
                failed: counts.failed + counts.unresolved,
                skipped: counts.skipped_deleted + counts.skipped_not_present,
                bytes_stored: counts.bytes_added,
                ..JobFolderCounts::default()
            },
            error: folder.error.clone(),
        };
        let saved = self.tracker.store.save_folder(&record);
        self.tracker.keep(saved);
    }

    fn finishing(&mut self) {
        if self.tracker.state == JobState::Running
            && let Some(job) = self.tracker.move_to(JobState::Verifying)
        {
            self.events.state(&job);
        }
    }

    fn at_boundary(&mut self) {
        if let Some(job) = self.tracker.at_boundary() {
            self.events.state(&job);
        }
    }
}
