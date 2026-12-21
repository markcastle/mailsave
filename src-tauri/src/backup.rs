//! The backup, job and archive commands, without Tauri around them.
//!
//! Each function here is what one command of spec section 12 does: it
//! checks what the window sent, calls the engine's backup use case
//! ([`mailsave_core::backup::BackupService`]) on an [`Engine`] thread, and
//! turns the answer into a DTO or an [`AppError`]. The command line calls
//! the same use case (`crates/mailsave-cli/src/backup.rs`), so both get the
//! same answers. [`crate::commands`] wraps these in Tauri commands; the
//! tests in `tests/` call them directly.
//!
//! # A backup from the window
//!
//! ```text
//! plan_backup(form)      the dry run: reads the account, writes nothing (PL-2).
//!                        The plan stays in Rust (crate::runner); the window
//!                        gets a summary and the plan's ID.
//! start_backup(planId)   takes that plan back and runs exactly it on a job
//!                        thread of its own. Returns as soon as the job exists.
//!   job_state_changed    every state the job passes through, and "waiting"
//!                        while another job holds the application lock (J-1)
//!   job_progress         about four snapshots a second (RL-8)
//!   job_finished         once, when the job thread is done
//! get_report(jobId)      the report, from the job record or the archive
//! ```
//!
//! Events are hints; `list_jobs`, `get_job` and `get_report` are the truth
//! (section 12). A window that missed events refetches.
//!
//! # Stopping
//!
//! Pause and cancel go through [`BackupService::request_stop`], which knows
//! which states allow what and works for a job in another program too. For
//! a job this window runs, the request also raises the job's own stop
//! signal, so it is seen without waiting for the next look at the database.
//! "Stop now" exists only for jobs this window runs: it does not wait for
//! the message in flight, and the archive stays consistent because a
//! message is in it completely or not at all.
//!
//! # Nothing secret leaves
//!
//! Passwords come from the account service on the job thread and go only
//! to the server. No response, event or error here has a field for one;
//! the command tests check that with a canary password.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mailsave_core::accounts::Account;
use mailsave_core::archive::{FsArchiveReader, MANIFEST_FILE};
use mailsave_core::backup::inspect::{ArchiveSummary, VerifySummary};
use mailsave_core::backup::{
    AccountConnector, BackupError, BackupLimits, BackupOutcome, BackupProgress, BackupReport, BackupRequest,
    BackupService, FolderSelection, JobEvents, KnownArchive, PlanSummary, Runtime, ServiceError, StopAnswer,
    StopSignal, SystemTime,
};
use mailsave_core::connection::CommandReport;
use mailsave_core::ids::{AccountId, JobId};
use mailsave_core::jobs::{JobError, JobFolderSummary, JobKind, JobRecord, JobSummary, RequestedAction};
use mailsave_core::restore::{RestoreEvents, RestoreOutcome, RestoreProgress};
use serde::{Deserialize, Serialize};

use crate::accounts::{account_id, service_error as account_error};
use crate::engine::{Engine, Worker, check_operation_id};
use crate::error::{AppError, ErrorCode, sentence};
use crate::runner::{Runner, Stop};

/// The event for each state a job passes through.
pub const JOB_STATE_EVENT: &str = "job_state_changed";
/// The event for a job's progress snapshots.
pub const JOB_PROGRESS_EVENT: &str = "job_progress";
/// The event sent once when this window stops working on a job.
pub const JOB_FINISHED_EVENT: &str = "job_finished";
/// The event for a restore job's progress snapshots.
pub const RESTORE_PROGRESS_EVENT: &str = "restore_progress";
/// The event for the progress of an archive verification.
pub const VERIFY_PROGRESS_EVENT: &str = "verify_progress";

/// The longest name for a new archive, before `.mailarc`.
const MAX_ARCHIVE_NAME: usize = 120;
/// The shortest time between two verification progress events (RL-8).
const VERIFY_INTERVAL: Duration = Duration::from_millis(250);

/// Where a backup goes: a new archive, or one that exists.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ArchiveChoice {
    /// A new archive called `name` (`.mailarc` is added) inside the
    /// existing folder `parent`.
    New {
        /// The folder that will hold the archive.
        parent: String,
        /// The archive's name.
        name: String,
    },
    /// The archive folder at `path`, which MailSave made before.
    Existing {
        /// The archive folder.
        path: String,
    },
}

/// The backup form, as the window sends it to `plan_backup`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct BackupForm {
    /// The account to back up.
    pub account_id: String,
    /// Where to.
    pub archive: ArchiveChoice,
    /// The folders by name, or absent for every folder that can be opened
    /// (the default, PL-5).
    pub folders: Option<Vec<String>>,
}

/// Why a plan could not be made, when the account or the server is the
/// reason: a result to show, like a failed connection test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PlanFailure {
    /// The failure class (RL-7): `auth`, `certificate`, `network`...
    pub class: String,
    /// A stable identifier.
    pub code: String,
    /// What happened.
    pub message: String,
    /// What the person can do.
    pub remedy: String,
    /// True when only the person can settle it (a password, a certificate,
    /// a security profile).
    pub needs_you: bool,
}

/// What `plan_backup` found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum PlanOutcome {
    /// The plan, kept in Rust under `plan.planId` for `start_backup`.
    Planned {
        /// What the backup would do.
        plan: Box<PlanSummary>,
        /// The commands the planning session sent: reading commands only.
        commands: CommandReport,
    },
    /// The account could not be planned.
    Failed {
        /// Where and why.
        failure: PlanFailure,
    },
}

/// A job with its folders and plan, for the job detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct JobDetailView {
    /// The job.
    pub job: JobSummary,
    /// The folders finished so far, in plan order.
    pub folders: Vec<JobFolderSummary>,
    /// The plan the job runs, if this version can read it.
    pub plan: Option<PlanSummary>,
    /// True if this window is running the job, so "Stop now" can reach it.
    pub running_here: bool,
}

/// What became of a pause or cancel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct StopOutcome {
    /// The job as it now stands.
    pub job: JobSummary,
    /// True if the job changed at once (nobody was running it). False if
    /// the request was recorded and the job acts on it at its next safe
    /// boundary, after the message it is copying.
    pub immediate: bool,
}

/// The payload of [`JOB_STATE_EVENT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct JobStateEvent {
    /// Increases with every event this process sends.
    pub revision: u64,
    /// The job as committed (DB-1).
    pub job: JobSummary,
    /// While the job is queued: how many jobs are ahead of it, 0 meaning
    /// only the one that is running now. Absent otherwise.
    pub waiting_behind: Option<u64>,
}

/// The payload of [`JOB_PROGRESS_EVENT`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct JobProgressEvent {
    /// Increases with every event this process sends.
    pub revision: u64,
    /// The snapshot. It has its own per-job revision too.
    pub progress: BackupProgress,
}

/// The payload of [`JOB_FINISHED_EVENT`]: this window has stopped working
/// on the job, whatever its state (completed, paused, failed...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct JobFinishedEvent {
    /// Increases with every event this process sends.
    pub revision: u64,
    /// The job as it ended.
    pub job: JobSummary,
    /// True if the job has a report to fetch with `get_report`.
    pub has_report: bool,
    /// What went wrong with MailSave's own records, if anything did. The
    /// job's own failures are in the job and the report.
    pub problem: Option<String>,
}

/// The payload of [`RESTORE_PROGRESS_EVENT`]: a snapshot of a running
/// restore. Real counts; the totals come from the plan and say so (UI-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RestoreProgressEvent {
    /// Increasing across every job event of this process.
    pub revision: u64,
    /// The snapshot. It names its job.
    pub progress: RestoreProgress,
}

/// One of the job events.
#[derive(Debug, Clone, PartialEq)]
pub enum JobEvent {
    /// A state change, or "waiting".
    State(JobStateEvent),
    /// A progress snapshot of a backup.
    Progress(Box<JobProgressEvent>),
    /// A progress snapshot of a restore.
    RestoreProgress(Box<RestoreProgressEvent>),
    /// The end of this window's work on the job.
    Finished(JobFinishedEvent),
}

/// Where job events go: in the app, an event to the window.
pub type JobSink = Arc<dyn Fn(JobEvent) + Send + Sync>;

/// The payload of [`VERIFY_PROGRESS_EVENT`]. Real counts (UI-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct VerifyProgressEvent {
    /// The operation ID the window chose when it asked for the check.
    pub operation_id: String,
    /// Increases with every event this process sends.
    pub revision: u64,
    /// Messages read and hashed so far.
    pub messages_checked: u64,
    /// Messages the index refers to.
    pub messages_total: u64,
}

/// Where verification progress goes.
pub type VerifySink = Arc<dyn Fn(VerifyProgressEvent) + Send + Sync>;

/// A report file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ReportFormat {
    /// The report itself, versioned (`reportVersion`).
    Json,
    /// One row per folder, then failures and vanished messages.
    Csv,
}

impl ReportFormat {
    /// The file extension.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Csv => "csv",
        }
    }
}

/// A report that was written to a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ExportedReport {
    /// Where it was written.
    pub path: String,
    /// In which format.
    pub format: ReportFormat,
    /// How many bytes.
    pub bytes: u64,
}

/// The backup use case's error as the window sees it.
pub(crate) fn job_error(error: &ServiceError) -> AppError {
    let (code, message) = match error {
        ServiceError::Job(JobError::NotFound { .. } | JobError::Ambiguous { .. }) => {
            (ErrorCode::JobNotFound, "There is no job with this ID.".to_owned())
        }
        ServiceError::Job(JobError::InvalidTransition { .. })
        | ServiceError::WrongState { .. }
        | ServiceError::WrongAccount { .. } => (ErrorCode::JobStateConflict, sentence(&error.to_string())),
        ServiceError::NoReport { .. } => (
            ErrorCode::ReportUnavailable,
            "This job has no report because it never started copying.".to_owned(),
        ),
        ServiceError::Archive(_) => (ErrorCode::ArchiveFailed, sentence(&error.to_string())),
        ServiceError::PlanForAnotherAccount => (ErrorCode::InvalidRequest, sentence(&error.to_string())),
        ServiceError::Job(_) | ServiceError::Storage(_) | ServiceError::Unreadable { .. } => {
            (ErrorCode::DatabaseFailed, sentence(&error.to_string()))
        }
    };
    AppError::new(code, message)
}

pub(crate) fn job_id(text: &str) -> Result<JobId, AppError> {
    JobId::parse(text.trim()).map_err(|_| AppError::new(ErrorCode::InvalidRequest, "That is not the ID of a job."))
}

/// An absolute path from the window.
fn absolute(text: &str, what: &str) -> Result<PathBuf, AppError> {
    let path = PathBuf::from(text.trim());
    if text.trim().is_empty() || !path.is_absolute() {
        return Err(AppError::new(
            ErrorCode::InvalidRequest,
            format!("Choose {what} with the folder picker, or type its full path."),
        ));
    }
    Ok(path)
}

/// The folder of an archive MailSave made: it exists and has a manifest.
pub(crate) fn existing_archive(text: &str) -> Result<PathBuf, AppError> {
    let path = absolute(text, "the archive")?;
    if !path.join(MANIFEST_FILE).is_file() {
        return Err(AppError::new(
            ErrorCode::ArchiveFailed,
            format!(
                "{} is not a MailSave archive: it has no {MANIFEST_FILE}.",
                path.display()
            ),
        ));
    }
    Ok(path)
}

/// The archive directory the form asks for, checked.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a path that is not absolute, a parent
/// that is not a folder, a name that is empty, too long or has a path
/// separator in it, or a new archive whose folder already exists;
/// [`ErrorCode::ArchiveFailed`] for an "existing" folder that is not an
/// archive.
pub fn archive_path(choice: &ArchiveChoice) -> Result<PathBuf, AppError> {
    match choice {
        ArchiveChoice::Existing { path } => existing_archive(path),
        ArchiveChoice::New { parent, name } => {
            let parent = absolute(parent, "the folder that will hold the archive")?;
            if !parent.is_dir() {
                return Err(AppError::new(
                    ErrorCode::InvalidRequest,
                    format!("{} is not a folder on this computer.", parent.display()),
                ));
            }
            let name = name.trim();
            let stem = name
                .strip_suffix(mailsave_core::archive::DIRECTORY_SUFFIX)
                .unwrap_or(name);
            let plain = !stem.is_empty()
                && stem.chars().count() <= MAX_ARCHIVE_NAME
                && stem != "."
                && stem != ".."
                && !stem.starts_with('.')
                && !stem
                    .chars()
                    .any(|c| c == '/' || c == '\\' || c == ':' || c.is_control());
            if !plain {
                return Err(AppError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "Give the archive a name of 1 to {MAX_ARCHIVE_NAME} characters, without slashes, colons or a \
                         leading dot."
                    ),
                ));
            }
            let path = parent.join(format!("{stem}{}", mailsave_core::archive::DIRECTORY_SUFFIX));
            if path.exists() {
                return Err(AppError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "{} already exists. Choose \"An existing archive\" to add to it, or give the new archive \
                         another name.",
                        path.display()
                    ),
                ));
            }
            Ok(path)
        }
    }
}

pub(crate) fn selection(folders: Option<Vec<String>>) -> Result<FolderSelection, AppError> {
    match folders {
        None => Ok(FolderSelection::AllSelectable),
        Some(names) => {
            let names: Vec<String> = names
                .into_iter()
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .collect();
            if names.is_empty() {
                Err(AppError::new(
                    ErrorCode::InvalidRequest,
                    "Choose at least one folder, or all folders.",
                ))
            } else {
                Ok(FolderSelection::Named(names))
            }
        }
    }
}

/// A planning failure as a result or an error.
/// A server that could not be reached, signed in to or read, as a result
/// the window shows with its remedy.
pub(crate) fn server_failure(failure: mailsave_core::backup::RunFailure) -> PlanFailure {
    use mailsave_core::backup::FailureClass as C;
    PlanFailure {
        class: failure.class.as_str().to_owned(),
        needs_you: matches!(failure.class, C::Auth | C::Certificate | C::TlsVersion)
            || failure.code == "secret_unavailable",
        code: failure.code,
        message: failure.message,
        remedy: failure.remedy,
    }
}

fn plan_failed(error: BackupError) -> Result<PlanOutcome, AppError> {
    Ok(PlanOutcome::Failed {
        failure: plan_failure(error)?,
    })
}

/// A backup plan that could not be made, as a result for the window or,
/// for MailSave's own trouble, an error.
pub(crate) fn plan_failure(error: BackupError) -> Result<PlanFailure, AppError> {
    Ok(match error {
        BackupError::Source(failure) => server_failure(failure),
        BackupError::FoldersNotFound { names } => PlanFailure {
            class: "request".to_owned(),
            code: "folders_not_found".to_owned(),
            message: format!("The account has no folder named {}.", names.join(", ")),
            remedy: "Choose the folders again from the list.".to_owned(),
            needs_you: true,
        },
        BackupError::Archive(error) => {
            return Err(AppError::new(ErrorCode::ArchiveFailed, sentence(&error.to_string())));
        }
        other @ (BackupError::Stopped | BackupError::PlanStale(_) | BackupError::ArchiveThread(_)) => {
            return Err(AppError::new(ErrorCode::Unexpected, sentence(&other.to_string())));
        }
    })
}

pub(crate) fn account_of(worker: &Worker<'_>, id: AccountId) -> Result<Account, AppError> {
    worker.with_accounts(|accounts| accounts.account(id).map_err(|error| account_error(&error)))
}

/// `plan_backup`: the dry run. Reads the account and the archive, if it
/// exists, and writes nothing anywhere (PL-2). The plan is kept in
/// `runner` for `start_backup`.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a bad form, an account error, or
/// [`ErrorCode::ArchiveFailed`] if the archive cannot be read. A server
/// that cannot be read is [`PlanOutcome::Failed`].
pub async fn plan(engine: &Engine, runner: &Runner, form: BackupForm) -> Result<PlanOutcome, AppError> {
    let account = account_id(&form.account_id)?;
    let request = BackupRequest {
        archive_path: archive_path(&form.archive)?,
        selection: selection(form.folders)?,
        limits: BackupLimits::default(),
    };
    let planned = engine
        .run(move |worker| {
            let source_account = account_of(worker, account)?;
            worker.with_backup(request.limits, async |service, connector, secrets| {
                let mut source = AccountConnector::new(connector, source_account.clone(), secrets);
                let stop = StopSignal::new();
                service
                    .plan(
                        &source_account,
                        &request,
                        Runtime {
                            connector: &mut source,
                            time: &mut SystemTime::new(),
                            stop: &stop,
                        },
                    )
                    .await
            })
        })
        .await?;
    match planned {
        Ok(planned) => {
            let plan = Box::new(PlanSummary::from(&planned.plan));
            let commands = planned.commands.clone();
            runner.keep_plan(account, planned);
            Ok(PlanOutcome::Planned { plan, commands })
        }
        Err(error) => plan_failed(error),
    }
}

/// Tells the window about the job a thread is working on, keeps the runner
/// up to date, and hands the first job's summary back to the command that
/// started it.
///
/// A migration is several jobs, one after another, on one thread. When a
/// state event names a new job, the one before it is closed here: the
/// runner forgets it and the window hears `job_finished` for it.
pub(crate) struct WindowEvents {
    runner: Runner,
    sink: JobSink,
    /// The signal that stops the work. Every job of the thread shares it.
    pub(crate) stop: StopSignal,
    started: Option<tokio::sync::oneshot::Sender<Result<JobSummary, AppError>>>,
    job: Option<JobId>,
    last: Option<JobSummary>,
}

/// How a job thread's last job ended, for [`WindowEvents::finish`].
pub(crate) struct Ended {
    /// The job in its final state.
    pub(crate) job: JobSummary,
    /// True if the job has a report to read.
    pub(crate) has_report: bool,
}

impl From<&BackupOutcome> for Ended {
    fn from(outcome: &BackupOutcome) -> Self {
        Self {
            job: JobSummary::from(&outcome.job),
            has_report: outcome.report.is_some(),
        }
    }
}

impl From<&RestoreOutcome> for Ended {
    fn from(outcome: &RestoreOutcome) -> Self {
        Self {
            job: JobSummary::from(&outcome.job),
            has_report: outcome.report.is_some(),
        }
    }
}

/// The receiving end of "the job exists": its summary, or why there is no
/// job.
pub(crate) type Started = tokio::sync::oneshot::Receiver<Result<JobSummary, AppError>>;

impl WindowEvents {
    /// Events for a thread whose jobs stop through a new signal, and the
    /// channel that hears of its first job.
    pub(crate) fn new(runner: &Runner, sink: JobSink) -> (Self, Started) {
        let (started, answer) = tokio::sync::oneshot::channel();
        (
            Self {
                runner: runner.clone(),
                sink,
                stop: StopSignal::new(),
                started: Some(started),
                job: None,
                last: None,
            },
            answer,
        )
    }

    fn emit_state(&mut self, job: &JobRecord, waiting_behind: Option<u64>) {
        let summary = JobSummary::from(job);
        self.last = Some(summary.clone());
        (self.sink)(JobEvent::State(JobStateEvent {
            revision: self.runner.next_revision(),
            job: summary,
            waiting_behind,
        }));
    }

    fn emit_finished(&self, job: JobSummary, has_report: bool, problem: Option<String>) {
        (self.sink)(JobEvent::Finished(JobFinishedEvent {
            revision: self.runner.next_revision(),
            has_report,
            problem,
            job,
        }));
    }

    /// Notes which job the thread works on now. The new job is registered
    /// before the old one is forgotten, so the runner never looks idle in
    /// between.
    fn track(&mut self, job: &JobRecord) {
        if self.job != Some(job.id) {
            self.runner.started(job.id, job.state, self.stop.clone());
            if let Some(previous) = self.job.replace(job.id) {
                self.runner.ended(previous);
                if let Some(last) = self.last.take() {
                    // A job that began to run always leaves a report.
                    let has_report = last.started_at.is_some();
                    self.emit_finished(last, has_report, None);
                }
            }
        }
        self.runner.moved(job.id, job.state);
        if let Some(started) = self.started.take() {
            let _ = started.send(Ok(JobSummary::from(job)));
        }
    }

    /// The thread is done: forgets its job, answers the command if it is
    /// still waiting, and tells the window how the last job ended. With
    /// `Ok(None)` the last job the thread reported stands as it was.
    pub(crate) fn finish(mut self, result: Result<Option<Ended>, AppError>) {
        if let Some(job) = self.job {
            self.runner.ended(job);
        }
        let (job, has_report, problem) = match result {
            Ok(Some(ended)) => (Some(ended.job), ended.has_report, None),
            Ok(None) => {
                let last = self.last.take();
                let has_report = last.as_ref().is_some_and(|job| job.started_at.is_some());
                (last, has_report, None)
            }
            Err(error) => (self.last.take(), false, Some(error)),
        };
        if let Some(started) = self.started.take() {
            // The job never existed: the command reports why.
            let _ = started.send(match (&job, problem.clone()) {
                (Some(job), None) => Ok(job.clone()),
                (_, Some(problem)) => Err(problem),
                (None, None) => Err(AppError::new(ErrorCode::Unexpected, "The job ended before it began.")),
            });
        }
        if let Some(job) = job {
            self.emit_finished(job, has_report, problem.map(|problem| problem.message));
        }
    }
}

impl JobEvents for WindowEvents {
    fn waiting(&mut self, job: &JobRecord, ahead: u64) {
        self.emit_state(job, Some(ahead));
    }

    fn state(&mut self, job: &JobRecord) {
        self.track(job);
        self.emit_state(job, None);
    }

    fn progress(&mut self, progress: &BackupProgress) {
        (self.sink)(JobEvent::Progress(Box::new(JobProgressEvent {
            revision: self.runner.next_revision(),
            progress: progress.clone(),
        })));
    }
}

impl RestoreEvents for WindowEvents {
    fn waiting(&mut self, job: &JobRecord, ahead: u64) {
        self.emit_state(job, Some(ahead));
    }

    fn state(&mut self, job: &JobRecord) {
        self.track(job);
        self.emit_state(job, None);
    }

    fn progress(&mut self, progress: &RestoreProgress) {
        (self.sink)(JobEvent::RestoreProgress(Box::new(RestoreProgressEvent {
            revision: self.runner.next_revision(),
            progress: progress.clone(),
        })));
    }
}

/// What a job thread does: a new job from a reviewed plan, or a resume.
enum Work {
    Start(Box<mailsave_core::backup::Planned>),
    Resume(JobId),
}

/// Runs `work` for `account` on a job thread of its own and returns once
/// the job exists (or could not be made).
async fn run_job(
    engine: &Engine,
    runner: &Runner,
    account: AccountId,
    work: Work,
    sink: JobSink,
) -> Result<JobSummary, AppError> {
    let (mut events, answer) = WindowEvents::new(runner, sink);
    engine.detach(move |worker| {
        let result = worker.and_then(|worker| {
            let source_account = account_of(worker, account)?;
            let limits = match &work {
                Work::Start(planned) => planned.plan.limits,
                // The plan carries the limits the job was started with.
                Work::Resume(id) => worker
                    .with_jobs(|service| service.job(&id.to_string()))
                    .ok()
                    .and_then(|detail| detail.plan)
                    .map_or_else(BackupLimits::default, |plan| plan.limits),
            };
            let stop = events.stop.clone();
            let events = &mut events;
            worker.with_backup(limits, async move |service, connector, secrets| {
                let mut source = AccountConnector::new(connector, source_account.clone(), secrets);
                let mut time = SystemTime::new();
                let runtime = Runtime {
                    connector: &mut source,
                    time: &mut time,
                    stop: &stop,
                };
                match work {
                    Work::Start(planned) => service.backup_planned(&source_account, *planned, runtime, events).await,
                    Work::Resume(id) => service.resume(id, &source_account, runtime, events).await,
                }
            })
        });
        events.finish(ended(result));
    })?;
    job_started(answer).await
}

/// Flattens what a job thread came back with into how its job ended.
pub(crate) fn ended<O>(result: Result<Result<O, ServiceError>, AppError>) -> Result<Option<Ended>, AppError>
where
    for<'o> Ended: From<&'o O>,
{
    match result {
        Ok(Ok(outcome)) => Ok(Some(Ended::from(&outcome))),
        Ok(Err(error)) => Err(job_error(&error)),
        Err(error) => Err(error),
    }
}

/// Waits until the job thread says its job exists.
pub(crate) async fn job_started(answer: Started) -> Result<JobSummary, AppError> {
    answer.await.unwrap_or_else(|_| {
        Err(AppError::new(
            ErrorCode::Unexpected,
            "MailSave stopped the job because of an internal error. Everything stored so far is kept.",
        ))
    })
}

/// `start_backup`: runs the reviewed plan `plan_id` as a new job. Returns
/// as soon as the job exists; the rest arrives as events through `sink`.
/// If another job is running, this one waits for its turn (J-1) and says
/// so with a "waiting" state event.
///
/// # Errors
///
/// [`ErrorCode::PlanExpired`] if the plan was used, dropped or is too old;
/// an account error; or a storage error.
pub async fn start(engine: &Engine, runner: &Runner, plan_id: &str, sink: JobSink) -> Result<JobSummary, AppError> {
    let (account, planned) = runner.take_plan(plan_id.trim())?;
    run_job(engine, runner, account, Work::Start(Box::new(planned)), sink).await
}

/// `resume_job`: continues a paused, interrupted or needs-attention job
/// with its stored plan (J-4: only when asked). Only what the archive does
/// not hold is fetched.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`], [`ErrorCode::JobNotFound`],
/// [`ErrorCode::JobStateConflict`] if the job cannot be resumed, or
/// [`ErrorCode::AccountNotFound`] if its account was removed.
pub async fn resume(engine: &Engine, runner: &Runner, id: &str, sink: JobSink) -> Result<JobSummary, AppError> {
    let id = job_id(id)?;
    let job = engine
        .run(move |worker| worker.with_jobs(|service| service.job(&id.to_string()).map_err(|error| job_error(&error))))
        .await?
        .job;
    let restore = job.kind == JobKind::Restore;
    if !job.state.is_resumable() {
        return Err(AppError::new(
            ErrorCode::JobStateConflict,
            format!(
                "This job is {} and cannot be resumed. Start a new {} instead; it {}.",
                job.state.label(),
                if restore { "restore" } else { "backup" },
                if restore {
                    "looks for each message at the destination first and adds nothing twice"
                } else {
                    "only fetches what is missing"
                }
            ),
        ));
    }
    if restore {
        return crate::transfer::resume_restore(engine, runner, job.account_id, id, sink).await;
    }
    run_job(engine, runner, job.account_id, Work::Resume(id), sink).await
}

/// `pause_job` and `cancel_job`: asks a job to stop at its next safe
/// boundary, or changes a job nobody is running at once.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`], [`ErrorCode::JobNotFound`] or
/// [`ErrorCode::JobStateConflict`] when the request does not fit the job's
/// state (pausing a queued job, anything on a finished one).
pub async fn request_stop(
    engine: &Engine,
    runner: &Runner,
    id: &str,
    action: RequestedAction,
) -> Result<StopOutcome, AppError> {
    let id = job_id(id)?;
    let answer = engine
        .run(move |worker| {
            worker.with_jobs(|service| {
                service
                    .request_stop(&id.to_string(), action)
                    .map_err(|error| job_error(&error))
            })
        })
        .await?;
    Ok(match answer {
        StopAnswer::Requested(job) => {
            runner.signal(
                id,
                match action {
                    RequestedAction::Pause => Stop::Pause,
                    RequestedAction::Cancel => Stop::Cancel,
                },
            );
            StopOutcome {
                job: JobSummary::from(&job),
                immediate: false,
            }
        }
        StopAnswer::Done(job) => StopOutcome {
            job: JobSummary::from(&job),
            immediate: true,
        },
    })
}

/// `stop_job_now`: stops a job this window runs without waiting for the
/// message in flight. Whatever was committed stays committed, so the
/// archive is as consistent as after a pause; the job ends paused, or
/// cancelled if a cancel was asked for before.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a bad ID, or
/// [`ErrorCode::JobStateConflict`] if this window is not running the job.
pub fn stop_now(runner: &Runner, id: &str) -> Result<(), AppError> {
    let id = job_id(id)?;
    if runner.signal(id, Stop::Now) {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::JobStateConflict,
            "This window is not running that job, so it cannot stop it at once. Pause or cancel it instead.",
        ))
    }
}

/// `list_jobs`: every job, newest first. Jobs a program left behind when
/// it ended are shown as interrupted (DB-2, J-4).
///
/// # Errors
///
/// [`ErrorCode::DatabaseFailed`].
pub async fn list_jobs(engine: &Engine) -> Result<Vec<JobSummary>, AppError> {
    engine
        .run(|worker| {
            worker.with_jobs(|service| {
                service
                    .jobs()
                    .map(|jobs| jobs.iter().map(JobSummary::from).collect())
                    .map_err(|error| job_error(&error))
            })
        })
        .await
}

/// `get_job`: one job with its folders and plan.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`], [`ErrorCode::JobNotFound`] or
/// [`ErrorCode::DatabaseFailed`].
pub async fn get_job(engine: &Engine, runner: &Runner, id: &str) -> Result<JobDetailView, AppError> {
    let id = job_id(id)?;
    let running_here = runner.runs(id);
    engine
        .run(move |worker| {
            worker.with_jobs(|service| {
                let detail = service.job(&id.to_string()).map_err(|error| job_error(&error))?;
                Ok(JobDetailView {
                    job: JobSummary::from(&detail.job),
                    folders: detail.folders.iter().map(JobFolderSummary::from).collect(),
                    plan: detail.plan.as_ref().map(PlanSummary::from),
                    running_here,
                })
            })
        })
        .await
}

/// `get_report`: a job's report. For a job whose program ended before it
/// could write one, it is put together from the archive and says so.
///
/// # Errors
///
/// [`ErrorCode::ReportUnavailable`] if the job never ran, and the errors
/// of [`get_job`].
pub async fn get_report(engine: &Engine, id: &str) -> Result<BackupReport, AppError> {
    let id = job_id(id)?;
    engine
        .run(move |worker| {
            worker.with_jobs(|service| service.report(&id.to_string()).map_err(|error| job_error(&error)))
        })
        .await
}

/// `export_report`: writes a job's report to `destination`, a file the
/// person chose. Never replaces an existing file.
///
/// # Errors
///
/// [`ErrorCode::FileExists`] if the file exists, [`ErrorCode::ExportFailed`]
/// if it cannot be written, and the errors of [`get_report`].
pub async fn export_report(
    engine: &Engine,
    id: &str,
    format: ReportFormat,
    destination: &Path,
) -> Result<ExportedReport, AppError> {
    let unexpected = |error: serde_json::Error| AppError::new(ErrorCode::Unexpected, sentence(&error.to_string()));
    let reference = job_id(id)?;
    let kind = engine
        .run(move |worker| {
            worker.with_jobs(|service| {
                service
                    .job(&reference.to_string())
                    .map(|detail| detail.job.kind)
                    .map_err(|error| job_error(&error))
            })
        })
        .await?;
    let text = if kind == JobKind::Restore {
        let report = crate::transfer::get_restore_report(engine, id).await?;
        match format {
            ReportFormat::Json => report.to_json().map_err(unexpected)?,
            ReportFormat::Csv => report.to_csv(),
        }
    } else {
        let report = get_report(engine, id).await?;
        match format {
            ReportFormat::Json => report.to_json().map_err(unexpected)?,
            ReportFormat::Csv => report.to_csv(),
        }
    };
    write_new(destination, text.as_bytes())?;
    Ok(ExportedReport {
        path: destination.display().to_string(),
        format,
        bytes: text.len() as u64,
    })
}

/// Writes `bytes` to a file that must not exist yet, and syncs it.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    use std::io::Write;
    let failed = |error: std::io::Error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            AppError::new(
                ErrorCode::FileExists,
                format!("{} already exists, so the report was not written.", path.display()),
            )
        } else {
            AppError::new(
                ErrorCode::ExportFailed,
                format!("The report could not be written to {}: {error}.", path.display()),
            )
        }
    };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(failed)?;
    file.write_all(bytes).and_then(|()| file.sync_all()).map_err(failed)
}

/// `list_archives`: the archives this computer's jobs wrote to, each with
/// its summary or the reason it cannot be opened.
///
/// # Errors
///
/// [`ErrorCode::DatabaseFailed`].
pub async fn list_archives(engine: &Engine) -> Result<Vec<KnownArchive>, AppError> {
    engine
        .run(|worker| worker.with_jobs(|service| service.archives().map_err(|error| job_error(&error))))
        .await
}

/// `inspect_archive`: what the archive at `path` holds, read-only.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a path that is not absolute, or
/// [`ErrorCode::ArchiveFailed`] if it is not an archive this version can
/// read.
pub async fn inspect_archive(engine: &Engine, path: &str) -> Result<ArchiveSummary, AppError> {
    let path = existing_archive(path)?;
    engine
        .run(move |_| {
            BackupService::archive(&path)
                .map_err(|error| AppError::new(ErrorCode::ArchiveFailed, sentence(&error.to_string())))
        })
        .await
}

/// `verify_archive`: reads every stored message of the archive at `path`
/// and checks it against its SHA-256 (VF-1: level V4, exact). Changes
/// nothing and repairs nothing. Progress goes to `progress`, about four
/// times a second, with the last one always sent.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a bad path or operation ID, or
/// [`ErrorCode::ArchiveFailed`] if the archive cannot be opened. Damaged
/// or missing messages are not an error: they are in the summary.
pub async fn verify_archive(
    engine: &Engine,
    runner: &Runner,
    path: &str,
    operation_id: String,
    progress: VerifySink,
) -> Result<VerifySummary, AppError> {
    check_operation_id(&operation_id)?;
    let path = existing_archive(path)?;
    let runner = runner.clone();
    engine
        .run(move |_| {
            let failed = |error: mailsave_core::archive::ArchiveError| {
                AppError::new(ErrorCode::ArchiveFailed, sentence(&error.to_string()))
            };
            let reader = FsArchiveReader::open(&path).map_err(failed)?;
            let mut last: Option<Instant> = None;
            let report = reader
                .verify(&mut |step| {
                    let due = last.is_none_or(|at| at.elapsed() >= VERIFY_INTERVAL);
                    if due || step.objects_checked == step.objects_total {
                        last = Some(Instant::now());
                        progress(VerifyProgressEvent {
                            operation_id: operation_id.clone(),
                            revision: runner.next_revision(),
                            messages_checked: step.objects_checked,
                            messages_total: step.objects_total,
                        });
                    }
                })
                .map_err(failed)?;
            Ok(VerifySummary::from(&report))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailsave_core::archive::ArchiveError;
    use mailsave_core::persistence::PersistenceError;

    #[test]
    fn a_new_archive_needs_a_real_folder_and_a_plain_name() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().display().to_string();
        let new = |name: &str| ArchiveChoice::New {
            parent: parent.clone(),
            name: name.into(),
        };
        assert_eq!(archive_path(&new("Family")).unwrap(), dir.path().join("Family.mailarc"));
        assert_eq!(
            archive_path(&new(" Family.mailarc ")).unwrap(),
            dir.path().join("Family.mailarc")
        );
        for bad in [
            "",
            "  ",
            ".",
            "..",
            ".hidden",
            "a/b",
            "a\\b",
            "c:d",
            "tab\there",
            &"x".repeat(121),
        ] {
            assert_eq!(
                archive_path(&new(bad)).unwrap_err().code,
                ErrorCode::InvalidRequest,
                "{bad:?}"
            );
        }
        std::fs::create_dir(dir.path().join("Taken.mailarc")).unwrap();
        let taken = archive_path(&new("Taken")).unwrap_err();
        assert!(taken.message.contains("already exists"), "{}", taken.message);
        let relative = ArchiveChoice::New {
            parent: "relative/folder".into(),
            name: "A".into(),
        };
        assert_eq!(archive_path(&relative).unwrap_err().code, ErrorCode::InvalidRequest);
        let missing = ArchiveChoice::New {
            parent: dir.path().join("nowhere").display().to_string(),
            name: "A".into(),
        };
        assert!(archive_path(&missing).unwrap_err().message.contains("not a folder"));
    }

    #[test]
    fn an_existing_archive_must_have_a_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let existing = |path: &Path| ArchiveChoice::Existing {
            path: path.display().to_string(),
        };
        let error = archive_path(&existing(dir.path())).unwrap_err();
        assert_eq!(error.code, ErrorCode::ArchiveFailed);
        assert!(error.message.contains("manifest.json"), "{}", error.message);
        std::fs::write(dir.path().join(MANIFEST_FILE), "{}").unwrap();
        assert_eq!(archive_path(&existing(dir.path())).unwrap(), dir.path());
        let blank = ArchiveChoice::Existing { path: " ".into() };
        assert_eq!(archive_path(&blank).unwrap_err().code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn the_folder_choice_is_all_or_at_least_one_name() {
        assert_eq!(selection(None).unwrap(), FolderSelection::AllSelectable);
        assert_eq!(
            selection(Some(vec![" INBOX ".into(), String::new()])).unwrap(),
            FolderSelection::Named(vec!["INBOX".into()])
        );
        assert_eq!(
            selection(Some(vec![" ".into()])).unwrap_err().code,
            ErrorCode::InvalidRequest
        );
    }

    #[test]
    fn the_form_refuses_unknown_fields_such_as_a_password() {
        let json = r#"{"accountId":"x","archive":{"kind":"existing","path":"/a"},"folders":null,"password":"p"}"#;
        let error = serde_json::from_str::<BackupForm>(json).unwrap_err();
        assert!(error.to_string().contains("unknown field `password`"), "{error}");
        let new: BackupForm = serde_json::from_str(
            r#"{"accountId":"x","archive":{"kind":"new","parent":"/a","name":"B"},"folders":["INBOX"]}"#,
        )
        .unwrap();
        assert_eq!(
            new.archive,
            ArchiveChoice::New {
                parent: "/a".into(),
                name: "B".into()
            }
        );
    }

    #[test]
    fn service_errors_get_codes_the_window_can_act_on() {
        let id = JobId::new_random();
        let cases = [
            (
                ServiceError::Job(JobError::NotFound { reference: "x".into() }),
                ErrorCode::JobNotFound,
            ),
            (
                ServiceError::WrongState {
                    id,
                    state: "completed",
                    why: "it is finished",
                },
                ErrorCode::JobStateConflict,
            ),
            (ServiceError::WrongAccount { id }, ErrorCode::JobStateConflict),
            (ServiceError::NoReport { id }, ErrorCode::ReportUnavailable),
            (
                ServiceError::Archive(ArchiveError::InvalidArchiveName { path: "/x".into() }),
                ErrorCode::ArchiveFailed,
            ),
            (ServiceError::PlanForAnotherAccount, ErrorCode::InvalidRequest),
            (
                ServiceError::Storage(PersistenceError::NoDataDirectory),
                ErrorCode::DatabaseFailed,
            ),
            (
                ServiceError::Unreadable {
                    id,
                    what: "plan",
                    reason: "x".into(),
                },
                ErrorCode::DatabaseFailed,
            ),
        ];
        for (error, code) in cases {
            let mapped = job_error(&error);
            assert_eq!(mapped.code, code, "{error}");
            assert!(mapped.message.ends_with('.'), "{}", mapped.message);
            assert!(
                !mapped.message.contains("mailsave jobs"),
                "no command-line advice: {}",
                mapped.message
            );
        }
        assert_eq!(job_id("nope").unwrap_err().code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn planning_failures_are_results_when_the_server_is_the_reason() {
        use mailsave_core::backup::{FailureClass, RunFailure};
        let source = |class: FailureClass, code: &str| {
            BackupError::Source(RunFailure {
                class,
                code: code.into(),
                message: "m".into(),
                remedy: "r".into(),
            })
        };
        let Ok(PlanOutcome::Failed { failure }) = plan_failed(source(FailureClass::Auth, "auth_failed")) else {
            panic!("a failed sign-in is a result")
        };
        assert!(failure.needs_you);
        assert_eq!(failure.class, "auth");
        let Ok(PlanOutcome::Failed { failure }) = plan_failed(source(FailureClass::Network, "secret_unavailable"))
        else {
            panic!()
        };
        assert!(failure.needs_you, "a missing password needs the person");
        let Ok(PlanOutcome::Failed { failure }) = plan_failed(source(FailureClass::Network, "refused")) else {
            panic!()
        };
        assert!(!failure.needs_you);
        let Ok(PlanOutcome::Failed { failure }) = plan_failed(BackupError::FoldersNotFound {
            names: vec!["Old".into()],
        }) else {
            panic!()
        };
        assert!(failure.message.contains("Old"));
        let archive = plan_failed(BackupError::Archive(ArchiveError::InvalidArchiveName {
            path: "/x".into(),
        }));
        assert_eq!(archive.unwrap_err().code, ErrorCode::ArchiveFailed);
        assert_eq!(
            plan_failed(BackupError::Stopped).unwrap_err().code,
            ErrorCode::Unexpected
        );
    }

    #[test]
    fn a_report_is_never_written_over_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        write_new(&path, b"first").unwrap();
        let error = write_new(&path, b"second").unwrap_err();
        assert_eq!(error.code, ErrorCode::FileExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        let nowhere = write_new(&dir.path().join("missing/report.json"), b"x").unwrap_err();
        assert_eq!(nowhere.code, ErrorCode::ExportFailed);
        assert_eq!(
            (ReportFormat::Json.extension(), ReportFormat::Csv.extension()),
            ("json", "csv")
        );
    }

    #[test]
    fn stop_now_reaches_only_jobs_this_window_runs() {
        let runner = Runner::new();
        let id = JobId::new_random();
        assert_eq!(
            stop_now(&runner, &id.to_string()).unwrap_err().code,
            ErrorCode::JobStateConflict
        );
        runner.started(id, mailsave_core::jobs::JobState::Running, StopSignal::new());
        stop_now(&runner, &id.to_string()).unwrap();
        assert_eq!(stop_now(&runner, "x").unwrap_err().code, ErrorCode::InvalidRequest);
    }
}
