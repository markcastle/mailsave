//! The backup use case: a job from request to report.
//!
//! [`BackupService`] is what the command line and the desktop call. It
//! joins the job record ([`crate::jobs`]), the application lock, the
//! planner and the engine, and adds no rule of its own about mail: those
//! live in the engine and the archive.
//!
//! # The life of a backup job
//!
//! ```text
//! backup()                               job state
//! --------                               ---------
//! create the job                         draft
//! plan (read-only, no lock needed)       planning
//! store the plan                         ready
//! ask for a turn                         queued     <- waits here while another job runs (J-1)
//! take the application lock              running
//!   mark jobs a dead program left behind as interrupted (DB-2)
//!   open or create the archive
//!   run_backup                           running -> verifying
//! close the archive, store the report    completed, completed_with_warnings, failed,
//! release the lock                       paused, cancelled or needs_attention
//! ```
//!
//! `resume()` enters at "ask for a turn" with the stored plan. Nothing
//! ever resumes by itself (J-4).
//!
//! # Who may change a job
//!
//! Only the program that runs a job moves it between states (JB-1). Another
//! program that wants it paused or cancelled writes a request into the job
//! record ([`BackupService::request_stop`]); the runner reads it at its
//! next safe boundary. A job nobody is running (paused, interrupted) is
//! cancelled directly.
//!
//! # Calling it from a front end
//!
//! The command line does exactly this (`crates/mailsave-cli/src/backup.rs`
//! and `app.rs`); the desktop does the same on the dedicated thread its
//! engine commands already use, because the futures here are not `Send`:
//!
//! 1. Build a [`crate::connection::Connector`] whose
//!    `ConnectOptions::session.max_message_bytes` is
//!    [`BackupLimits::effective_max_message_bytes`], and an
//!    [`super::AccountConnector`] over it for the account.
//! 2. Make a [`StopSignal`] and keep a clone where the Pause and Cancel
//!    buttons can reach it. `request_pause` and `request_cancel` take
//!    effect between two messages; `stop_now` does not wait for the
//!    message in flight.
//! 3. Call [`BackupService::plan`] to show the estimate (the dry run), then
//!    [`BackupService::backup_planned`] with that plan once the person has
//!    confirmed it (or [`BackupService::backup`], which plans and runs in
//!    one go, as the command line does), or [`BackupService::resume`] for
//!    a paused or interrupted job, on a current-thread runtime.
//! 4. Implement [`JobEvents`] to forward state changes and progress
//!    snapshots to the window. Snapshots arrive about four times a second
//!    and are already complete: drop late ones by `revision`.
//! 5. For the job list and detail use [`BackupService::jobs`],
//!    [`BackupService::job`] and [`BackupService::report`]; for the
//!    archives screen [`BackupService::archives`] and
//!    [`BackupService::archive`]. The values to send to the window are
//!    [`crate::jobs::JobSummary`], [`crate::jobs::JobFolderSummary`],
//!    [`BackupProgress`], [`BackupReport`],
//!    [`super::inspect::ArchiveSummary`] and
//!    [`super::inspect::VerifySummary`]: all serialise as camelCase JSON
//!    with stable lower-case codes.
//!
//! A job in another program (the command line while the window is open) is
//! paused or cancelled with [`BackupService::request_stop`].
//!
//! # What is committed when
//!
//! Each state change and each finished folder is committed to the
//! application database before the caller's [`JobEvents`] hears of it
//! (DB-1). The archive's own transactions come first and are the
//! authority (DB-3): a job that was cut short is reported from what the
//! archive recorded ([`BackupService::report`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::accounts::Account;
use crate::archive::{
    ArchiveError, ArchiveReader, DIRECTORY_SUFFIX, FsArchiveReader, FsArchiveWriter, RunStatus, ScanStatus,
};
use crate::archive::{LOCK_FILE, MANIFEST_FILE, OBJECTS_DIR};
use crate::clock::{Clock, SystemClock, Timestamp};
use crate::ids::{JobId, RunId};
use crate::jobs::{JobError, JobFolderCounts, JobFolderRecord, JobKind, JobRecord, JobState, NewJob, RequestedAction};
use crate::persistence::{AppDatabase, AppLock, JobStore, PersistenceError};

use super::control::{StopRequest, StopSignal};
use super::engine::{BackupError, BackupOptions, RunEnd, RunObserver, RunParts, RunPhase, run_backup};
use super::inspect::{ArchiveSummary, summarise};
use super::plan::{BackupLimits, BackupPlan, FolderSelection};
use super::planner::{PlanRequest, Planned, plan_backup};
use super::progress::BackupProgress;
use super::report::{
    BackupReport, CommandsUsed, ConnectionStats, FolderCounts, FolderReport, REPORT_VERSION, ReportError,
};
use super::retry::{FailureClass, TimeSource};
use super::source::SourceConnector;

/// How long a planning or queued job may go without a sign of life from
/// its program before it counts as abandoned.
const ALIVE_WINDOW_SECONDS: i64 = 15;
/// How often a planning job says it is alive.
pub(crate) const HEARTBEAT: Duration = Duration::from_secs(2);
/// How long a backup waits for another program to finish creating the
/// archive it is about to read.
const CREATION_GRACE: Duration = Duration::from_secs(5);
/// How often it looks during that wait.
const CREATION_POLL: Duration = Duration::from_millis(25);

/// What to back up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRequest {
    /// The archive directory: an existing archive, or a path ending in
    /// `.mailarc` that does not exist yet.
    pub archive_path: PathBuf,
    /// Which folders.
    pub selection: FolderSelection,
    /// The limits to keep.
    pub limits: BackupLimits,
}

/// The parts of the outside world one call uses.
pub struct Runtime<'r, C, T> {
    /// Opens sessions to the account.
    pub connector: &'r mut C,
    /// Waits and jitter.
    pub time: &'r mut T,
    /// The request to stop, shared with whoever may raise it.
    pub stop: &'r StopSignal,
}

/// What a front end is told while a job is worked on. Every method has an
/// empty default, so an implementation only writes what it shows.
pub trait JobEvents {
    /// The plan is made and stored.
    fn planned(&mut self, _job: &JobRecord, _plan: &BackupPlan) {}
    /// The job is waiting for its turn behind `ahead` other jobs, or for
    /// the job that is running now when `ahead` is 0.
    fn waiting(&mut self, _job: &JobRecord, _ahead: u64) {}
    /// The job moved to another state. Already committed.
    fn state(&mut self, _job: &JobRecord) {}
    /// A progress snapshot, about four a second (RL-8).
    fn progress(&mut self, _progress: &BackupProgress) {}
}

/// A front end that shows nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoEvents;

impl JobEvents for NoEvents {}

/// How a call to [`BackupService::backup`] or [`BackupService::resume`]
/// ended.
#[derive(Debug, Clone, PartialEq)]
pub struct BackupOutcome {
    /// The job as it now stands, with its error text if it has one.
    pub job: JobRecord,
    /// The plan, if planning got that far.
    pub plan: Option<BackupPlan>,
    /// The report, if the job ran.
    pub report: Option<BackupReport>,
}

/// What became of a request to pause or cancel a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopAnswer {
    /// The request is recorded; the program running the job acts on it at
    /// its next safe boundary.
    Requested(JobRecord),
    /// Nobody was running the job, so it was changed at once.
    Done(JobRecord),
}

/// A job with its plan and folders, for `mailsave jobs show`.
#[derive(Debug, Clone, PartialEq)]
pub struct JobDetail {
    /// The job.
    pub job: JobRecord,
    /// Its plan, if it has one that this version can read.
    pub plan: Option<BackupPlan>,
    /// The folders finished so far.
    pub folders: Vec<JobFolderRecord>,
}

/// An archive MailSave has used, for `mailsave archives list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct KnownArchive {
    /// The archive directory.
    pub path: String,
    /// Its summary, when it can be opened.
    pub summary: Option<ArchiveSummary>,
    /// Why it cannot be opened, when it cannot.
    pub problem: Option<String>,
}

/// Why a service call failed. These are failures of MailSave's own
/// storage or of the request, not of a job: a job that fails is an
/// [`BackupOutcome`].
#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    /// The job store refused or failed.
    #[error(transparent)]
    Job(#[from] JobError),
    /// The application database or lock failed.
    #[error(transparent)]
    Storage(#[from] PersistenceError),
    /// The archive could not be read.
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    /// The job is in a state that does not allow what was asked.
    #[error("job {id} is {state}: {why}")]
    WrongState {
        /// The job.
        id: JobId,
        /// The state it is in, in words.
        state: &'static str,
        /// Why that does not fit, and what to do instead.
        why: &'static str,
    },
    /// The account given is not the one the job was made for.
    #[error("job {id} belongs to another account; resume it with the account it was started with")]
    WrongAccount {
        /// The job.
        id: JobId,
    },
    /// A reviewed plan was handed in with an account it was not made for.
    #[error("this plan was made for another account; review a new plan for this account first")]
    PlanForAnotherAccount,
    /// The job has no report: it never ran.
    #[error("job {id} has no report because it never started running")]
    NoReport {
        /// The job.
        id: JobId,
    },
    /// A stored plan or report cannot be read.
    #[error("the stored {what} of job {id} cannot be read: {reason}")]
    Unreadable {
        /// The job.
        id: JobId,
        /// `plan` or `report`.
        what: &'static str,
        /// What is wrong.
        reason: String,
    },
}

/// The moves that take a job from `from` to the state that matches how its
/// run ended. Every step is one the state machine allows.
#[must_use]
pub fn settle_path(from: JobState, end: RunEnd) -> Vec<JobState> {
    use JobState as S;
    match (from, end) {
        (S::Verifying, RunEnd::Completed) => vec![S::Completed],
        (S::Verifying, RunEnd::CompletedWithWarnings) => vec![S::CompletedWithWarnings],
        (S::Verifying, _) => vec![S::Failed],
        (S::Running, RunEnd::Paused) => vec![S::Pausing, S::Paused],
        (S::Running, RunEnd::Cancelled) => vec![S::Cancelling, S::Cancelled],
        (S::Running, RunEnd::NeedsAttention) => vec![S::NeedsAttention],
        // A run cannot complete without passing through verification; if
        // it claims to, that is a failure to report, not a success.
        (S::Running, _) => vec![S::Failed],
        (S::Pausing, RunEnd::Cancelled) => vec![S::Paused, S::Cancelled],
        (S::Pausing, RunEnd::Failed) => vec![S::Failed],
        (S::Pausing, _) => vec![S::Paused],
        (S::Cancelling, _) => vec![S::Cancelled],
        _ => Vec::new(),
    }
}

/// How waiting for a turn ended.
pub(crate) enum Turn {
    /// The job is running and this program holds the application lock.
    Go(AppLock),
    /// A stop was asked for while the job waited; it is cancelled.
    Cancelled(JobRecord),
}

/// The backup use case. See the module notes.
pub struct BackupService<'a> {
    database: &'a AppDatabase,
    data_dir: PathBuf,
    clock: &'a dyn Clock,
    options: BackupOptions,
    queue_poll: Duration,
    archive_clock: fn() -> Box<dyn Clock>,
}

impl std::fmt::Debug for BackupService<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupService")
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

fn system_clock() -> Box<dyn Clock> {
    Box::new(SystemClock)
}

impl<'a> BackupService<'a> {
    /// A service over the application database in `data_dir`, where the
    /// application lock also lives.
    #[must_use]
    pub fn new(database: &'a AppDatabase, data_dir: &Path, clock: &'a dyn Clock) -> Self {
        Self {
            database,
            data_dir: data_dir.to_path_buf(),
            clock,
            options: BackupOptions::default(),
            queue_poll: Duration::from_millis(500),
            archive_clock: system_clock,
        }
    }

    /// Replaces the retry, plan-age and keepalive settings.
    #[must_use]
    pub fn with_options(mut self, options: BackupOptions) -> Self {
        self.options = options;
        self
    }

    /// Replaces the clock archives are stamped with, and how often a
    /// queued job looks whether it is its turn. For tests.
    #[must_use]
    pub fn with_test_settings(mut self, archive_clock: fn() -> Box<dyn Clock>, queue_poll: Duration) -> Self {
        self.archive_clock = archive_clock;
        self.queue_poll = queue_poll;
        self
    }

    /// Sets how often a queued job looks whether it is its turn.
    #[must_use]
    pub(crate) fn with_queue_poll(mut self, queue_poll: Duration) -> Self {
        self.queue_poll = queue_poll;
        self
    }

    fn store(&self) -> JobStore<'a> {
        self.database.jobs()
    }

    fn alive_since(&self) -> Timestamp {
        let now = self.clock.now();
        Timestamp::from_unix_seconds(now.unix_seconds() - ALIVE_WINDOW_SECONDS).unwrap_or(now)
    }

    /// If no program is running jobs, marks the jobs a dead one left
    /// behind as interrupted (DB-2). Does nothing while a job is running
    /// somewhere, because then the lock is held.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn recover(&self) -> Result<Vec<JobId>, ServiceError> {
        match AppLock::try_acquire(&self.data_dir) {
            Ok(_lock) => Ok(self.store().mark_interrupted(self.alive_since())?),
            Err(PersistenceError::Locked { .. }) => Ok(Vec::new()),
            Err(error) => Err(error.into()),
        }
    }

    /// A read-only view of the archive at `path`, or `None` if there is no
    /// archive there yet (the path does not exist or is an empty folder).
    fn existing_archive(path: &Path) -> Result<Option<FsArchiveReader>, ArchiveError> {
        if !path.exists() {
            return Ok(None);
        }
        let empty_dir = path.is_dir() && std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none());
        if empty_dir {
            return Ok(None);
        }
        Self::wait_while_being_created(path);
        FsArchiveReader::open(path).map(Some)
    }

    /// Gives another program a moment to finish creating the archive at
    /// `path`.
    ///
    /// An archive's manifest is written last, so for a short time a new
    /// archive is a folder with its first pieces and no manifest. A second
    /// backup into the same new archive, started in that moment, would
    /// otherwise be told the folder is not an archive. A folder that never
    /// gets its manifest is still refused, after the wait.
    fn wait_while_being_created(path: &Path) {
        let manifest = path.join(MANIFEST_FILE);
        let lock = path.join(LOCK_FILE);
        let objects = path.join(OBJECTS_DIR);
        let mut waited = Duration::ZERO;
        while waited < CREATION_GRACE && !manifest.exists() && (lock.exists() || objects.exists()) {
            std::thread::sleep(CREATION_POLL);
            waited += CREATION_POLL;
        }
    }

    /// Makes a plan and stores nothing: the dry run (PL-2). No job is
    /// created, no lock is taken, and the archive is not created.
    ///
    /// # Errors
    ///
    /// See [`plan_backup`].
    pub async fn plan<C, T>(
        &self,
        account: &Account,
        request: &BackupRequest,
        runtime: Runtime<'_, C, T>,
    ) -> Result<Planned, BackupError>
    where
        C: SourceConnector,
        T: TimeSource,
    {
        // The path is kept with the job, which may be continued from
        // another working directory: store it in full.
        let archive_path = std::path::absolute(&request.archive_path).unwrap_or_else(|_| request.archive_path.clone());
        check_archive_name(&archive_path)?;
        let existing = Self::existing_archive(&archive_path)?;
        let view: Option<&dyn ArchiveReader> = existing.as_ref().map(|reader| reader as &dyn ArchiveReader);
        let plan_request = PlanRequest {
            account,
            archive_path: &archive_path,
            selection: request.selection.clone(),
            limits: request.limits,
        };
        plan_backup(
            runtime.connector,
            runtime.time,
            self.clock,
            runtime.stop,
            &self.options,
            &plan_request,
            view,
        )
        .await
    }

    /// Backs an account up: plans, waits for its turn, runs, verifies and
    /// stores the report.
    ///
    /// A job that fails, is paused or needs attention is an `Ok` outcome:
    /// look at [`BackupOutcome::job`].
    ///
    /// # Errors
    ///
    /// Only if MailSave's own job storage fails.
    pub async fn backup<C, T, E>(
        &self,
        account: &Account,
        request: &BackupRequest,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<BackupOutcome, ServiceError>
    where
        C: SourceConnector,
        T: TimeSource,
        E: JobEvents,
    {
        let store = self.store();
        let job = store.create(&NewJob {
            kind: JobKind::Backup,
            account_id: account.id(),
            account_name: account.display_name().to_owned(),
            archive_path: std::path::absolute(&request.archive_path)
                .unwrap_or_else(|_| request.archive_path.clone())
                .to_string_lossy()
                .into_owned(),
        })?;
        let job = store.transition(job.id, JobState::Planning)?;
        events.state(&job);

        let Runtime { connector, time, stop } = runtime;
        // Planning holds no lock, so it says it is alive by itself.
        let planned = {
            let planning = self.plan(
                account,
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
        let (plan, planning_commands) = match planned {
            Ok(planned) => (planned.plan, planned.commands),
            Err(error) => {
                let (to, code) = match &error {
                    BackupError::Stopped => (JobState::Cancelled, "stopped"),
                    BackupError::Source(failure) if needs_person(failure.class) => {
                        (JobState::NeedsAttention, "planning_failed")
                    }
                    _ => (JobState::Failed, "planning_failed"),
                };
                let message = sentence(&error.to_string());
                store.set_error(job.id, Some((code, &message)))?;
                let job = store.transition(job.id, to)?;
                events.state(&job);
                return Ok(BackupOutcome {
                    job,
                    plan: None,
                    report: None,
                });
            }
        };
        self.store_plan_and_run(
            job.id,
            account,
            plan,
            planning_commands,
            Runtime { connector, time, stop },
            events,
        )
        .await
    }

    /// Backs an account up with a plan the person has already reviewed:
    /// the plan of an earlier [`BackupService::plan`] call (the dry run).
    /// Nothing is planned again, so the run fetches exactly the captured
    /// inventory the person saw (RR-1); mail that arrived since belongs to
    /// the next run. The run still checks the plan is fresh and the
    /// account unchanged before it reads anything (PL-4).
    ///
    /// The job passes through `planning` at once, because its plan was
    /// made before the job existed.
    ///
    /// # Errors
    ///
    /// [`ServiceError::PlanForAnotherAccount`] if `planned` was made for
    /// another account, or a storage error. A job that fails, is paused or
    /// needs attention is an `Ok` outcome.
    pub async fn backup_planned<C, T, E>(
        &self,
        account: &Account,
        planned: Planned,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<BackupOutcome, ServiceError>
    where
        C: SourceConnector,
        T: TimeSource,
        E: JobEvents,
    {
        if planned.plan.account.id != account.id().to_string() {
            return Err(ServiceError::PlanForAnotherAccount);
        }
        let store = self.store();
        let job = store.create(&NewJob {
            kind: JobKind::Backup,
            account_id: account.id(),
            account_name: account.display_name().to_owned(),
            archive_path: planned.plan.archive_path.clone(),
        })?;
        let job = store.transition(job.id, JobState::Planning)?;
        events.state(&job);
        self.store_plan_and_run(job.id, account, planned.plan, planned.commands, runtime, events)
            .await
    }

    /// Stores the plan of a job in `planning`, makes it ready, runs it, and
    /// adds the planning session's commands to its report.
    async fn store_plan_and_run<C, T, E>(
        &self,
        id: JobId,
        account: &Account,
        plan: BackupPlan,
        planning_commands: crate::connection::CommandReport,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<BackupOutcome, ServiceError>
    where
        C: SourceConnector,
        T: TimeSource,
        E: JobEvents,
    {
        let store = self.store();
        let json = plan.to_json().map_err(|error| ServiceError::Unreadable {
            id,
            what: "plan",
            reason: error.to_string(),
        })?;
        store.set_plan(id, &json)?;
        let job = store.transition(id, JobState::Ready)?;
        events.planned(&job, &plan);
        events.state(&job);
        let mut outcome = self.queue_and_run(id, account, plan, runtime, events).await?;
        // The report lists every command the job sent, the planning
        // session's included (A22).
        if let Some(report) = &mut outcome.report {
            let mut all = planning_commands;
            super::source::merge_commands(&mut all, commands_of(&report.commands));
            report.commands = CommandsUsed::from(&all);
            let json = report.to_json().map_err(|error| ServiceError::Unreadable {
                id,
                what: "report",
                reason: error.to_string(),
            })?;
            store.set_summary(id, &json)?;
        }
        Ok(outcome)
    }

    /// Continues a paused, interrupted or needs-attention job with its
    /// stored plan. The run fetches only what the archive does not hold.
    ///
    /// # Errors
    ///
    /// [`ServiceError::WrongState`] if the job cannot be resumed,
    /// [`ServiceError::WrongAccount`] if `account` is not the job's, or a
    /// storage error.
    pub async fn resume<C, T, E>(
        &self,
        job: JobId,
        account: &Account,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<BackupOutcome, ServiceError>
    where
        C: SourceConnector,
        T: TimeSource,
        E: JobEvents,
    {
        // A job a dead program left as "running" becomes resumable here.
        self.recover()?;
        let store = self.store();
        let record = store.get(job)?;
        if record.kind != JobKind::Backup {
            // A backup must never run on a restore's row. A restore is
            // continued by `RestoreService::resume`, which writes to the
            // destination under the restore's own rules.
            return Err(ServiceError::WrongState {
                id: job,
                state: record.state.label(),
                why: "it is a restore, and this is where backups are continued. A restore is continued with \
                      `mailsave jobs resume`, or finished by running the restore again; either looks for each \
                      message at the destination first and adds nothing twice",
            });
        }
        if !record.state.is_resumable() {
            return Err(ServiceError::WrongState {
                id: job,
                state: record.state.label(),
                why: if record.state.is_final() {
                    "it is finished and cannot be resumed. Start a new backup; it only fetches what is missing"
                } else {
                    "it is being worked on by another MailSave window or command"
                },
            });
        }
        if record.account_id != account.id() {
            return Err(ServiceError::WrongAccount { id: job });
        }
        let plan = self.stored_plan(job)?.ok_or(ServiceError::WrongState {
            id: job,
            state: record.state.label(),
            why: "it has no plan to continue with. Start a new backup instead",
        })?;
        store.set_error(job, None)?;
        store.clear_folders(job)?;
        self.queue_and_run(job, account, plan, runtime, events).await
    }

    fn stored_plan(&self, job: JobId) -> Result<Option<BackupPlan>, ServiceError> {
        match self.store().plan(job)? {
            None => Ok(None),
            Some(text) => BackupPlan::from_json(&text)
                .map(Some)
                .map_err(|error| ServiceError::Unreadable {
                    id: job,
                    what: "plan",
                    reason: error.to_string(),
                }),
        }
    }

    /// Queues job `id` and waits until it may run (J-1): jobs ahead in
    /// the queue go first, then whoever gets the application lock runs.
    /// Returns with the lock held and the job `running`, or with the job
    /// `cancelled` if a stop was asked for while it waited.
    ///
    /// `told` hears every state change (with `None`) and how many jobs
    /// are ahead (with `Some`), each after it is committed.
    pub(crate) async fn take_turn<T: TimeSource>(
        &self,
        id: JobId,
        time: &mut T,
        stop: &StopSignal,
        told_state: &mut dyn FnMut(&JobRecord, Option<u64>),
    ) -> Result<Turn, ServiceError> {
        let store = self.store();
        let job = store.transition(id, JobState::Queued)?;
        told_state(&job, None);

        // J-1: wait for a turn. Jobs ahead in the queue whose program is
        // still waiting go first; then whoever gets the lock runs.
        let mut told: Option<u64> = None;
        let lock = loop {
            store.heartbeat(id)?;
            let cancel_asked = store.requested(id)? == Some(RequestedAction::Cancel);
            if cancel_asked || stop.requested() != StopRequest::None {
                let job = store.transition(id, JobState::Cancelled)?;
                told_state(&job, None);
                return Ok(Turn::Cancelled(job));
            }
            let ahead = store.queued_ahead(id, self.alive_since())?;
            if ahead == 0 {
                match AppLock::try_acquire(&self.data_dir) {
                    Ok(lock) => break lock,
                    Err(PersistenceError::Locked { .. }) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            if told != Some(ahead) {
                told = Some(ahead);
                told_state(&job, Some(ahead));
            }
            tokio::select! {
                () = time.sleep(self.queue_poll) => {}
                () = stop.stopped_now() => {}
            }
        };

        // Holding the lock proves nothing else is running: whatever still
        // claims to be was cut short (DB-2).
        store.mark_interrupted(self.alive_since())?;
        let job = store.transition(id, JobState::Running)?;
        told_state(&job, None);
        Ok(Turn::Go(lock))
    }

    /// Queues the job, waits for the application lock, and runs it.
    async fn queue_and_run<C, T, E>(
        &self,
        id: JobId,
        account: &Account,
        plan: BackupPlan,
        runtime: Runtime<'_, C, T>,
        events: &mut E,
    ) -> Result<BackupOutcome, ServiceError>
    where
        C: SourceConnector,
        T: TimeSource,
        E: JobEvents,
    {
        let store = self.store();
        let Runtime { connector, time, stop } = runtime;
        let lock = match self
            .take_turn(id, time, stop, &mut |job, ahead| match ahead {
                None => events.state(job),
                Some(ahead) => events.waiting(job, ahead),
            })
            .await?
        {
            Turn::Go(lock) => lock,
            Turn::Cancelled(job) => {
                return Ok(BackupOutcome {
                    job,
                    plan: Some(plan),
                    report: None,
                });
            }
        };

        let archive_path = PathBuf::from(&plan.archive_path);
        let opened = match Self::existing_archive(&archive_path) {
            Ok(Some(reader)) => {
                drop(reader);
                FsArchiveWriter::open(&archive_path, (self.archive_clock)())
            }
            Ok(None) => FsArchiveWriter::create(&archive_path, (self.archive_clock)()),
            Err(error) => Err(error),
        };
        let archive = match opened {
            Ok(archive) => archive,
            Err(error) => {
                let message = sentence(&format!("The archive could not be opened: {error}"));
                store.set_error(id, Some(("archive_unavailable", &message)))?;
                let job = store.transition(id, JobState::Failed)?;
                events.state(&job);
                drop(lock);
                return Ok(BackupOutcome {
                    job,
                    plan: Some(plan),
                    report: None,
                });
            }
        };

        let mut observer = JobObserver {
            tracker: JobTracker::new(self.store(), id, stop),
            events,
        };
        let done = run_backup(
            RunParts {
                connector,
                time,
                clock: self.clock,
                stop,
                observer: &mut observer,
                options: self.options,
            },
            id,
            account,
            &plan,
            archive,
        )
        .await;
        let JobObserver { tracker, events } = observer;
        let (reached, observer_failure) = (tracker.state, tracker.failure);

        // Close the archive so its directory can be copied (AF-8). A close
        // that fails loses nothing that was committed; it is reported.
        let mut report = done.report;
        if let Some(archive) = done.archive
            && let Err(error) = archive.close()
        {
            report
                .warnings
                .push(format!("The archive could not be closed cleanly: {error}"));
        }
        if let Some(failure) = observer_failure {
            report.warnings.push(format!(
                "MailSave could not keep its own record of this job up to date: {failure}"
            ));
        }
        let json = report.to_json().map_err(|error| ServiceError::Unreadable {
            id,
            what: "report",
            reason: error.to_string(),
        })?;
        store.set_summary(id, &json)?;
        match &report.error {
            Some(error) => store.set_error(id, Some((&error.code, &format!("{} {}", error.message, error.remedy))))?,
            None => store.set_error(id, None)?,
        }
        let mut job = store.get(id)?;
        for next in settle_path(reached, done.end) {
            job = store.transition(id, next)?;
            events.state(&job);
        }
        drop(lock);
        Ok(BackupOutcome {
            job,
            plan: Some(plan),
            report: Some(report),
        })
    }

    /// Every job, newest first. Jobs a dead program left behind are marked
    /// as interrupted first.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn jobs(&self) -> Result<Vec<JobRecord>, ServiceError> {
        self.recover()?;
        Ok(self.store().list()?)
    }

    /// One job with its plan and folders, by ID or the start of its ID.
    ///
    /// # Errors
    ///
    /// [`JobError::NotFound`], [`JobError::Ambiguous`] or a storage error.
    pub fn job(&self, reference: &str) -> Result<JobDetail, ServiceError> {
        self.recover()?;
        let store = self.store();
        let job = store.find(reference)?;
        Ok(JobDetail {
            // A plan from another version is not an error of this command.
            plan: self.stored_plan(job.id).ok().flatten(),
            folders: store.folders(job.id)?,
            job,
        })
    }

    /// Asks for a job to be paused or cancelled.
    ///
    /// A job that a program is running gets the request recorded and acts
    /// on it at its next safe boundary. A job nobody is running is
    /// cancelled at once; there is nothing to pause about it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::WrongState`] if the request makes no sense for the
    /// job's state, or a storage error.
    pub fn request_stop(&self, reference: &str, action: RequestedAction) -> Result<StopAnswer, ServiceError> {
        self.recover()?;
        let store = self.store();
        let job = store.find(reference)?;
        let wrong = |why: &'static str| ServiceError::WrongState {
            id: job.id,
            state: job.state.label(),
            why,
        };
        use JobState as S;
        match (job.state, action) {
            (S::Completed | S::CompletedWithWarnings | S::Failed | S::Cancelled, _) => {
                Err(wrong("it is finished; there is nothing to stop"))
            }
            (S::Verifying, _) => Err(wrong(
                "copying is done and the result is being checked, which cannot be stopped. It finishes shortly",
            )),
            (S::Queued, RequestedAction::Pause) => Err(wrong(
                "it has not started, so there is nothing to pause. Cancel it, or let it run",
            )),
            (S::Paused | S::Interrupted | S::NeedsAttention | S::Draft | S::Ready, RequestedAction::Pause) => {
                Err(wrong("it is not running, so there is nothing to pause"))
            }
            (S::Paused | S::Interrupted | S::NeedsAttention | S::Draft | S::Ready, RequestedAction::Cancel) => {
                Ok(StopAnswer::Done(store.transition(job.id, S::Cancelled)?))
            }
            (S::Planning | S::Queued | S::Running | S::Pausing | S::Cancelling, _) => {
                store.request(job.id, action)?;
                Ok(StopAnswer::Requested(store.get(job.id)?))
            }
        }
    }

    /// The report of a job, by ID or the start of its ID.
    ///
    /// For a job whose program ended before it could write a report, one
    /// is put together from what the archive recorded about the run, which
    /// is the authority (DB-3), and it says so.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NoReport`] if the job never started running, and
    /// the errors of [`BackupService::job`].
    pub fn report(&self, reference: &str) -> Result<BackupReport, ServiceError> {
        self.recover()?;
        let store = self.store();
        let job = store.find(reference)?;
        if job.kind != JobKind::Backup {
            // A restore's report has another shape; reading it as a
            // backup's would only say "unreadable".
            return Err(ServiceError::WrongState {
                id: job.id,
                state: job.state.label(),
                why: "it is a restore, and this is where backup reports are read. \
                      Its report is shown by: mailsave report <job>",
            });
        }
        if let Some(text) = store.summary(job.id)?
            // A resumed job that was then cut short has an older report;
            // the archive knows more about the newer run.
            && job.state != JobState::Interrupted
        {
            return BackupReport::from_json(&text).map_err(|reason| ServiceError::Unreadable {
                id: job.id,
                what: "report",
                reason,
            });
        }
        self.report_from_archive(&job)
    }

    fn report_from_archive(&self, job: &JobRecord) -> Result<BackupReport, ServiceError> {
        let store = self.store();
        let (Some(run_text), Some(plan)) = (store.archive_run(job.id)?, self.stored_plan(job.id)?) else {
            return Err(ServiceError::NoReport { id: job.id });
        };
        let run_id = RunId::parse(&run_text).map_err(|error| ServiceError::Unreadable {
            id: job.id,
            what: "report",
            reason: error.to_string(),
        })?;
        let archive = FsArchiveReader::open(Path::new(&job.archive_path))?;
        let run = archive
            .runs()?
            .into_iter()
            .find(|run| run.id == run_id)
            .ok_or(ServiceError::NoReport { id: job.id })?;
        // What the run really stored is counted from the rows it left,
        // because a scan that never ended has no totals of its own.
        let mut stored: std::collections::BTreeMap<crate::ids::FolderId, (u64, u64)> =
            std::collections::BTreeMap::new();
        let mut after = None;
        loop {
            let page = archive.run_messages(run_id, after, 1000)?;
            let Some(last) = page.last() else { break };
            after = Some(last.id);
            for message in &page {
                let entry = stored.entry(message.folder_id).or_default();
                entry.0 += 1;
                entry.1 += message.byte_length;
            }
        }
        let mut folders = Vec::new();
        let mut totals = FolderCounts::default();
        for scan in archive.run_folders(run_id)? {
            let Some(folder) = archive.folder(scan.folder_id)? else {
                continue;
            };
            let (messages, bytes) = stored.get(&scan.folder_id).copied().unwrap_or_default();
            let counts = FolderCounts {
                discovered: scan.uid_count,
                stored: messages,
                bytes_stored: bytes,
                failed: scan.counts.messages_failed,
                ..FolderCounts::default()
            };
            totals.add(&counts);
            folders.push(FolderReport {
                display_name: folder.display_name,
                wire_name_hex: folder.wire_name.to_hex(),
                state: match scan.status {
                    ScanStatus::Completed => "completed",
                    ScanStatus::Failed => "failed",
                    ScanStatus::Scanning | ScanStatus::Interrupted => "stopped",
                }
                .to_owned(),
                epoch: Some(scan.captured_epoch.get()),
                epoch_changed: false,
                counts,
                arrived_after_plan: 0,
                archived_but_gone_from_server: None,
                read_state_check: "not_checked".to_owned(),
                error: scan.error,
            });
        }
        let ended = run.finished_at.unwrap_or(job.updated_at);
        Ok(BackupReport {
            report_version: REPORT_VERSION,
            job_id: job.id.to_string(),
            outcome: "interrupted".to_owned(),
            account: plan.account.clone(),
            archive_path: job.archive_path.clone(),
            archive_id: Some(archive.manifest().archive_id().to_string()),
            archive_run_id: Some(run_text),
            started_at: run.started_at.to_rfc3339(),
            finished_at: ended.to_rfc3339(),
            seconds_elapsed: u64::try_from(ended.unix_seconds().saturating_sub(run.started_at.unix_seconds()))
                .unwrap_or(0),
            security_profile: plan.account.security_profile.clone(),
            security: Some(plan.security.clone()),
            weak_security: plan.uses_weak_security(),
            recommendations: if plan.uses_weak_security() {
                vec![super::report::PASSWORD_ADVICE.to_owned()]
            } else {
                Vec::new()
            },
            totals,
            folders,
            failures: Vec::new(),
            failures_not_listed: 0,
            vanished: Vec::new(),
            vanished_not_listed: 0,
            quirks: Vec::new(),
            commands: CommandsUsed {
                sent: Vec::new(),
                read_only: true,
                violations: Vec::new(),
            },
            connection: ConnectionStats::default(),
            verification: None,
            archive_complete: run.inventory_complete
                && matches!(run.status, RunStatus::Completed | RunStatus::CompletedWithWarnings),
            warnings: vec![
                "MailSave ended while this job was running, so it could not write its own report. These counts \
                 are what the archive recorded for the run. Messages that failed, the commands that were sent \
                 and the server oddities met are not known. Everything the archive recorded as stored is safe; \
                 resume the job or start a new backup to fetch the rest."
                    .to_owned(),
            ],
            error: Some(ReportError {
                class: FailureClass::Storage.as_str().to_owned(),
                code: "interrupted".to_owned(),
                message: "MailSave ended while this job was running.".to_owned(),
                remedy: "Resume the job, or start a new backup. Only what is missing is fetched.".to_owned(),
            }),
        })
    }

    /// The archives MailSave's jobs have written to, each with a summary
    /// or the reason it cannot be opened. The list is taken from the job
    /// records; an archive made elsewhere is opened by its path with
    /// [`BackupService::archive`].
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn archives(&self) -> Result<Vec<KnownArchive>, ServiceError> {
        let mut paths: Vec<String> = Vec::new();
        for job in self.store().list()? {
            if !paths.contains(&job.archive_path) {
                paths.push(job.archive_path);
            }
        }
        Ok(paths
            .into_iter()
            .map(|path| match Self::archive(Path::new(&path)) {
                Ok(summary) => KnownArchive {
                    path,
                    summary: Some(summary),
                    problem: None,
                },
                Err(error) => KnownArchive {
                    path,
                    summary: None,
                    problem: Some(sentence(&error.to_string())),
                },
            })
            .collect())
    }

    /// The summary of the archive at `path`, opened read-only.
    ///
    /// # Errors
    ///
    /// [`ArchiveError`] if it is not an archive this version can read.
    pub fn archive(path: &Path) -> Result<ArchiveSummary, ArchiveError> {
        let reader = FsArchiveReader::open(path)?;
        summarise(&reader, path)
    }
}

/// A report's command list in the form command records are added up in.
fn commands_of(used: &CommandsUsed) -> crate::connection::CommandReport {
    crate::connection::CommandReport {
        sent: used
            .sent
            .iter()
            .map(|entry| crate::connection::CommandCount {
                command: entry.command.clone(),
                count: entry.count,
            })
            .collect(),
        read_only: used.read_only,
        violations: used.violations.clone(),
    }
}

/// True for the failures only a person can settle.
pub(crate) fn needs_person(class: FailureClass) -> bool {
    matches!(
        class,
        FailureClass::Auth | FailureClass::Certificate | FailureClass::TlsVersion
    )
}

/// The text as a sentence: capital first letter, full stop at the end.
pub(crate) fn sentence(text: &str) -> String {
    let mut characters = text.trim().chars();
    let mut out: String = match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// A new archive must be named `<something>.mailarc`; say so before any
/// connection is made rather than after the plan.
fn check_archive_name(path: &Path) -> Result<(), BackupError> {
    let named = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.len() > DIRECTORY_SUFFIX.len() && name.ends_with(DIRECTORY_SUFFIX));
    if named || path.exists() {
        Ok(())
    } else {
        Err(BackupError::Archive(ArchiveError::InvalidArchiveName {
            path: path.to_path_buf(),
        }))
    }
}

/// Keeps a job's record in step with a run, whatever kind of job it is.
///
/// Only the program that runs a job moves it between states (JB-1). A
/// pause or cancel asked for by another program is read from the job
/// record at each safe boundary and passed on to the run's stop signal.
pub(crate) struct JobTracker<'s> {
    pub(crate) store: JobStore<'s>,
    pub(crate) job: JobId,
    pub(crate) stop: &'s StopSignal,
    /// The job's state as this tracker last set it.
    pub(crate) state: JobState,
    /// The first failure of the job store, reported at the end. The
    /// run's own records are the authority, so a run is not stopped for
    /// it.
    pub(crate) failure: Option<String>,
}

impl<'s> JobTracker<'s> {
    pub(crate) fn new(store: JobStore<'s>, job: JobId, stop: &'s StopSignal) -> Self {
        Self {
            store,
            job,
            stop,
            state: JobState::Running,
            failure: None,
        }
    }

    pub(crate) fn keep<V>(&mut self, result: Result<V, JobError>) -> Option<V> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                self.failure.get_or_insert(error.to_string());
                None
            }
        }
    }

    /// Moves the job to `next`. Returns the record if that worked.
    pub(crate) fn move_to(&mut self, next: JobState) -> Option<JobRecord> {
        let moved = self.store.transition(self.job, next);
        let job = self.keep(moved)?;
        self.state = next;
        Some(job)
    }

    /// Reads a stop request another program left in the job record,
    /// passes it to the stop signal and, if the job is running, moves it
    /// to `pausing` or `cancelling`. Returns the record if it moved.
    pub(crate) fn at_boundary(&mut self) -> Option<JobRecord> {
        let asked = self.store.requested(self.job);
        match self.keep(asked).flatten() {
            Some(RequestedAction::Pause) => self.stop.request_pause(),
            Some(RequestedAction::Cancel) => self.stop.request_cancel(),
            None => {}
        }
        if self.state != JobState::Running {
            return None;
        }
        match self.stop.requested() {
            StopRequest::None => None,
            StopRequest::Pause => self.move_to(JobState::Pausing),
            StopRequest::Cancel => self.move_to(JobState::Cancelling),
        }
    }
}

/// Forwards a backup run to the job record and to the caller's events.
struct JobObserver<'s, E> {
    tracker: JobTracker<'s>,
    events: &'s mut E,
}

impl<E: JobEvents> RunObserver for JobObserver<'_, E> {
    fn progress(&mut self, progress: &BackupProgress) {
        self.events.progress(progress);
    }

    fn folder_finished(&mut self, ordinal: usize, folder: &FolderReport) {
        let counts = &folder.counts;
        let record = JobFolderRecord {
            job_id: self.tracker.job,
            ordinal: u32::try_from(ordinal).unwrap_or(u32::MAX),
            wire_name: crate::hex::decode(&folder.wire_name_hex).unwrap_or_default(),
            display_name: folder.display_name.clone(),
            state: folder.state.clone(),
            source_epoch: folder.epoch,
            counts: JobFolderCounts {
                discovered: counts.discovered,
                stored: counts.stored,
                already_present: counts.already_present,
                rebound: counts.rebound,
                flags_updated: counts.flags_updated,
                vanished: counts.vanished,
                failed: counts.failed,
                skipped: counts.skipped,
                bytes_stored: counts.bytes_stored,
            },
            error: folder.error.clone(),
        };
        let saved = self.tracker.store.save_folder(&record);
        self.tracker.keep(saved);
    }

    fn archive_run(&mut self, run: RunId) {
        let saved = self.tracker.store.set_archive_run(self.tracker.job, &run.to_string());
        self.tracker.keep(saved);
    }

    fn phase(&mut self, phase: RunPhase) {
        if phase == RunPhase::Verifying
            && self.tracker.state == JobState::Running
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_another_program_is_still_creating_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let finished = dir.path().join("Done.mailarc");
        drop(FsArchiveWriter::create(&finished, Box::new(SystemClock)).unwrap());

        // Half made: the first pieces are there, the manifest is not.
        let half = dir.path().join("Half.mailarc");
        std::fs::create_dir(&half).unwrap();
        std::fs::create_dir(half.join(OBJECTS_DIR)).unwrap();
        std::fs::create_dir(half.join("journal")).unwrap();
        let rest = {
            let (from, to) = (finished.clone(), half.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                std::fs::copy(from.join("index.sqlite"), to.join("index.sqlite")).unwrap();
                // As the writer does: the manifest appears whole, in one step.
                let part = to.join("journal").join("manifest.part");
                std::fs::copy(from.join(MANIFEST_FILE), &part).unwrap();
                std::fs::rename(&part, to.join(MANIFEST_FILE)).unwrap();
            })
        };
        let opened = BackupService::existing_archive(&half);
        rest.join().unwrap();
        assert!(matches!(opened, Ok(Some(_))), "{:?}", opened.err());

        // A folder that is not an archive in the making is refused at once.
        let other = dir.path().join("Other.mailarc");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("notes.txt"), "x").unwrap();
        let started = std::time::Instant::now();
        assert!(BackupService::existing_archive(&other).is_err());
        assert!(started.elapsed() < CREATION_GRACE);
    }

    #[test]
    fn every_settling_path_is_made_of_allowed_moves_and_ends_where_it_should() {
        use JobState as S;
        let ends = [
            RunEnd::Completed,
            RunEnd::CompletedWithWarnings,
            RunEnd::Paused,
            RunEnd::Cancelled,
            RunEnd::Failed,
            RunEnd::NeedsAttention,
        ];
        for from in [S::Running, S::Verifying, S::Pausing, S::Cancelling] {
            for end in ends {
                let path = settle_path(from, end);
                assert!(!path.is_empty(), "{from} {end:?}");
                let mut at = from;
                for next in &path {
                    assert!(at.can_become(*next), "{at} -> {next} for {from} {end:?}");
                    at = *next;
                }
                assert!(!at.is_active(), "{from} {end:?} ends in {at}");
            }
        }
        assert_eq!(settle_path(S::Verifying, RunEnd::Completed), [S::Completed]);
        assert_eq!(
            settle_path(S::Verifying, RunEnd::CompletedWithWarnings),
            [S::CompletedWithWarnings]
        );
        assert_eq!(settle_path(S::Running, RunEnd::Paused), [S::Pausing, S::Paused]);
        assert_eq!(
            settle_path(S::Running, RunEnd::Cancelled),
            [S::Cancelling, S::Cancelled]
        );
        assert_eq!(settle_path(S::Running, RunEnd::NeedsAttention), [S::NeedsAttention]);
        assert_eq!(settle_path(S::Running, RunEnd::Failed), [S::Failed]);
        // Completing without verification is never recorded as success.
        assert_eq!(settle_path(S::Running, RunEnd::Completed), [S::Failed]);
        assert_eq!(settle_path(S::Pausing, RunEnd::Cancelled), [S::Paused, S::Cancelled]);
        assert_eq!(settle_path(S::Completed, RunEnd::Completed), []);
    }

    #[test]
    fn sentences_and_archive_names() {
        assert_eq!(sentence("the disk is full"), "The disk is full.");
        assert_eq!(sentence("Done."), "Done.");
        assert_eq!(sentence(""), ".");
        assert!(check_archive_name(Path::new("/nowhere/Family.mailarc")).is_ok());
        assert!(check_archive_name(Path::new("/nowhere/Family")).is_err());
        assert!(check_archive_name(Path::new("/nowhere/.mailarc")).is_err());
        // An existing directory is checked when it is opened, not by name.
        assert!(check_archive_name(&std::env::temp_dir()).is_ok());
        assert!(needs_person(FailureClass::Auth));
        assert!(!needs_person(FailureClass::Network));
    }
}
