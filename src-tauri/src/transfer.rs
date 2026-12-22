//! The restore and migration commands, without Tauri around them.
//!
//! These are the desktop's side of spec sections 4.3 and 4.4. Like
//! [`crate::backup`], each function checks what the window sent, calls the
//! engine's use case on an [`Engine`] thread and turns the answer into a
//! DTO or an [`AppError`]. The command line calls the same use cases
//! (`crates/mailsave-cli/src/restore.rs` and `direct.rs`).
//!
//! # A restore from the window
//!
//! ```text
//! plan_restore(form)       the dry run: reads the archive and lists the
//!                          destination's folders. Nothing is created or
//!                          added (PL-2). The plan stays in Rust.
//! start_restore(planId)    runs exactly that plan as a job. A plan whose
//!                          folder mapping still needs decisions is refused
//!                          here, before a job exists (A24).
//!   job_state_changed, restore_progress, job_finished
//! get_restore_report(id)   the report
//! ```
//!
//! Pause, cancel, "stop now", resume and report export are the job
//! commands of [`crate::backup`]; they work for both kinds of job.
//!
//! # A migration from the window
//!
//! A migration is not a job of its own. It is the ordinary backup job and
//! the ordinary restore job, one after the other (via an archive), or in
//! rounds through a small spool (direct, ADR 0009). So every part of it is
//! in the Jobs list with its own report, and is stopped like any job.
//!
//! ```text
//! plan_migration(form)     reads the source (and, when the archive exists
//!                          already, the destination). Changes nothing.
//! run_migration(form, id)  runs to the end and returns how it ended.
//!   migration_step         which part is in hand, by operation ID
//!   job_state_changed ...  for each job, as for any job
//! ```
//!
//! `run_migration` plans again when it starts, as `mailsave migrate` does:
//! a direct migration makes a fresh plan for every round anyway. Running a
//! migration again is always safe and is how one continues: nothing is
//! fetched or added twice.

use std::path::PathBuf;
use std::sync::Arc;

use mailsave_core::accounts::Account;
use mailsave_core::archive::MANIFEST_FILE;
use mailsave_core::backup::{
    AccountConnector, BackupLimits, BackupProgress, BackupRequest, DestinationAccountConnector, FolderSelection,
    JobEvents, PlanSummary, Runtime, StopSignal, SystemTime,
};
use mailsave_core::connection::CommandReport;
use mailsave_core::ids::{AccountId, JobId};
use mailsave_core::jobs::{JobRecord, JobState, JobSummary};
use mailsave_core::restore::migration::{backup_is_fit_to_restore, check_accounts};
use mailsave_core::restore::{
    DEFAULT_SPOOL_BYTES, DirectEnd, DirectError, DirectEvents, DirectOutcome, DirectParts, DirectRequest,
    DirectServices, DirectStep, ExplicitMap, PlannedRestore, RestoreCounts, RestoreError, RestoreEvents,
    RestoreJobRequest, RestorePlan, RestorePolicies, RestoreProgress, RestoreReport, RestoreService, migrate_direct,
    remove_spool, spool_path,
};
use serde::{Deserialize, Serialize};

use crate::accounts::account_id;
use crate::backup::{
    ArchiveChoice, Ended, JobSink, PlanFailure, WindowEvents, account_of, archive_path, ended, existing_archive,
    job_error, job_id, job_started, selection, server_failure,
};
use crate::engine::{Engine, Worker, check_operation_id};
use crate::error::{AppError, ErrorCode, sentence};
use crate::runner::Runner;

/// The event that says which part of a migration is in hand.
pub const MIGRATION_STEP_EVENT: &str = "migration_step";

/// Where restored folders go and which mail is left out. The choices of
/// spec 4.3 steps 3 and 5; the engine's defaults are all `false`, no root,
/// no rules, and `useRoles` on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MappingForm {
    /// A new folder to put everything under, such as "Restored Mail".
    /// Empty or absent keeps the original names.
    pub root: Option<String>,
    /// "This archived folder goes to that destination folder". A rule
    /// settles a mapping conflict and overrides everything else.
    pub rules: Vec<ExplicitMap>,
    /// Sent, Drafts, Trash and the like go to the destination's own folder
    /// of that role, whatever it is called there (IM-12).
    pub use_roles: bool,
    /// Restore the Trash folder too.
    pub include_trash: bool,
    /// Restore the Junk folder too.
    pub include_junk: bool,
    /// Restore messages that were marked as deleted too.
    pub include_deleted: bool,
    /// Only mail that was still on the source at the last backup.
    pub only_present: bool,
    /// Bring the flags of mail restored earlier up to date (FS-1).
    pub sync_flags: bool,
}

/// What `plan_restore` takes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RestoreForm {
    /// The archive folder, as a full path.
    pub archive_path: String,
    /// Which archived account, by its ID in the archive. Needed only when
    /// the archive holds several.
    pub archived_account: Option<String>,
    /// The saved account to restore into.
    pub destination_account_id: String,
    /// The archived folders to restore, by name; `null` for all.
    pub folders: Option<Vec<String>>,
    /// Where they go.
    pub mapping: MappingForm,
}

/// What `plan_restore` returns. A destination that cannot be reached is a
/// result, not an error, as for a backup's plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum RestorePlanOutcome {
    /// The plan was made. Nothing was created or added.
    Planned {
        /// The plan: every folder's destination, the counts, the conflicts
        /// that need a decision and the warnings.
        plan: Box<RestorePlan>,
        /// What planning sent to the destination: reading commands only.
        commands: CommandReport,
    },
    /// The plan could not be made.
    Failed {
        /// What went wrong and what to do.
        failure: PlanFailure,
    },
}

/// How the mail travels in a migration (spec 4.4 step 2).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", tag = "mode")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum MigrationRoute {
    /// Back up into an archive, then restore from it. The archive is kept.
    ViaArchive {
        /// The archive: a new one, or one from an earlier pass.
        archive: ArchiveChoice,
    },
    /// Through a small temporary store on this computer. No archive is
    /// kept, so no backup results.
    #[serde(rename_all = "camelCase")]
    Direct {
        /// Forget what earlier direct migrations between these two accounts
        /// fetched, and look at every message again.
        start_over: bool,
    },
}

/// What `plan_migration` and `run_migration` take.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MigrationForm {
    /// The saved account to copy from.
    pub source_account_id: String,
    /// The saved account to copy into.
    pub destination_account_id: String,
    /// How the mail travels.
    pub route: MigrationRoute,
    /// The source folders to migrate, by name; `null` for all.
    pub folders: Option<Vec<String>>,
    /// Where they go.
    pub mapping: MappingForm,
}

/// Which of the two servers a result is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Side {
    /// The account the mail comes from.
    Source,
    /// The account the mail goes to.
    Destination,
}

/// What `plan_migration` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum MigrationPlanOutcome {
    /// Both servers were read as far as they can be before the first pass.
    #[serde(rename_all = "camelCase")]
    Planned {
        /// What would be fetched from the source.
        source: Box<PlanSummary>,
        /// What planning sent to the source: reading commands only.
        commands: CommandReport,
        /// Where each folder would go, when it can be known already: the
        /// migration goes through an archive that exists and holds this
        /// source. Otherwise `null`: the mapping is worked out from the
        /// mail once it is fetched, and a conflict stops the migration
        /// before anything is added.
        destination: Option<Box<RestorePlan>>,
        /// For a direct migration, the most that is kept on this computer
        /// at a time.
        spool_bytes: Option<u64>,
    },
    /// One of the two could not be read.
    Failed {
        /// Which one.
        side: Side,
        /// What went wrong and what to do.
        failure: PlanFailure,
    },
}

/// The part of a migration that is in hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "step")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum MigrationStep {
    /// Via archive, step 1 of 2: the backup of the source.
    BackingUp,
    /// Via archive, step 2 of 2: the restore into the destination.
    Restoring,
    /// Direct: delivering what an earlier run fetched and did not deliver.
    DeliveringLeftover,
    /// Direct: fetching a round from the source.
    Fetching {
        /// The round, from 1.
        round: u32,
        /// The most this round stores on this computer.
        budget_bytes: u64,
    },
    /// Direct: delivering a round to the destination.
    Delivering {
        /// The round, from 1.
        round: u32,
    },
    /// Direct: delivered messages were removed from this computer.
    Removed {
        /// Message files removed.
        messages: u64,
        /// Their size.
        bytes: u64,
        /// Message files kept because they are not safely delivered yet.
        kept_messages: u64,
    },
}

impl From<&DirectStep> for MigrationStep {
    fn from(step: &DirectStep) -> Self {
        match *step {
            DirectStep::DeliveringLeftover => Self::DeliveringLeftover,
            DirectStep::Fetching { round, budget_bytes } => Self::Fetching { round, budget_bytes },
            DirectStep::Delivering { round } => Self::Delivering { round },
            DirectStep::Removed {
                messages,
                bytes,
                kept_messages,
            } => Self::Removed {
                messages,
                bytes,
                kept_messages,
            },
        }
    }
}

/// The payload of [`MIGRATION_STEP_EVENT`]. A hint: the jobs and what
/// `run_migration` returns are the truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MigrationStepEvent {
    /// The ID the window gave `run_migration`.
    pub operation_id: String,
    /// Increasing across every event of this process.
    pub revision: u64,
    /// The part in hand.
    pub step: MigrationStep,
    /// The job doing this part, once it exists: the event is sent again
    /// with it. Open that job to follow, pause or cancel the migration.
    pub job_id: Option<String>,
}

/// Where migration steps go: in the app, an event to the window.
pub type StepSink = Arc<dyn Fn(MigrationStepEvent) + Send + Sync>;

/// How a migration ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum MigrationEnd {
    /// Everything in scope is at the destination.
    Completed,
    /// It ran to the end, and a job has warnings to read.
    CompletedWithWarnings,
    /// It stopped while reading the source. `backup_job` says how.
    StoppedAtSource,
    /// It stopped while writing to the destination. `restore_job` says how.
    StoppedAtDestination,
    /// A direct migration found too little free disk space for a round.
    NoRoom,
}

/// The figures of a direct migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DirectSummary {
    /// Rounds of fetch and deliver.
    pub rounds: u32,
    /// Messages fetched from the source by this run.
    pub fetched_messages: u64,
    /// Their size.
    pub fetched_bytes: u64,
    /// What happened at the destination, over all rounds.
    pub delivered: RestoreCounts,
    /// Message files removed from this computer after safe delivery.
    pub removed_messages: u64,
    /// Message files still on this computer, because they are not safely
    /// delivered. The next run delivers them first.
    pub kept_messages: u64,
    /// Their size.
    pub kept_bytes: u64,
    /// Free disk space when a round had no room, else `null`.
    pub free_bytes: Option<u64>,
    /// What a round needed when it had no room, else `null`.
    pub needed_bytes: Option<u64>,
    /// Anything sent to the destination that the destination rule does not
    /// allow. Always empty; listed so that it would be seen.
    pub violations: Vec<String>,
}

/// What `run_migration` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MigrationOutcome {
    /// How it ended.
    pub end: MigrationEnd,
    /// Why it stopped, in the engine's words, if it did not complete.
    pub reason: Option<String>,
    /// The (last) job that read the source.
    pub backup_job: Option<JobSummary>,
    /// The (last) job that wrote to the destination.
    pub restore_job: Option<JobSummary>,
    /// The archive that is kept, for a migration via an archive.
    pub archive_path: Option<String>,
    /// The figures of a direct migration.
    pub direct: Option<DirectSummary>,
}

fn trimmed(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The engine's policies for what the window chose.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for an empty folder list or a rule with
/// an empty side.
fn policies(folders: Option<&[String]>, mapping: MappingForm) -> Result<RestorePolicies, AppError> {
    let folders = match folders {
        None => Vec::new(),
        Some(names) => {
            let names: Vec<String> = names.iter().filter_map(|name| trimmed(name)).collect();
            if names.is_empty() {
                return Err(AppError::new(
                    ErrorCode::InvalidRequest,
                    "Choose at least one folder, or all folders.",
                ));
            }
            names
        }
    };
    let mut map = Vec::with_capacity(mapping.rules.len());
    for rule in mapping.rules {
        match (trimmed(&rule.source), trimmed(&rule.destination)) {
            (Some(source), Some(destination)) => map.push(ExplicitMap { source, destination }),
            _ => {
                return Err(AppError::new(
                    ErrorCode::InvalidRequest,
                    "Each folder rule needs both the archived folder and the folder it goes to.",
                ));
            }
        }
    }
    Ok(RestorePolicies {
        folders,
        include_trash: mapping.include_trash,
        include_junk: mapping.include_junk,
        include_deleted: mapping.include_deleted,
        only_present: mapping.only_present,
        root: mapping.root.as_deref().and_then(trimmed),
        map,
        use_roles: mapping.use_roles,
        sync_flags: mapping.sync_flags,
    })
}

fn request_failure(code: &str, message: String, remedy: &str) -> PlanFailure {
    PlanFailure {
        class: "request".to_owned(),
        code: code.to_owned(),
        message,
        remedy: remedy.to_owned(),
        needs_you: true,
    }
}

/// A restore plan that could not be made, as a result for the window or,
/// for MailSave's own trouble, an error.
fn restore_plan_failed(error: RestoreError) -> Result<PlanFailure, AppError> {
    Ok(match error {
        RestoreError::Destination(failure) => server_failure(failure),
        RestoreError::EmptyArchive => request_failure(
            "empty_archive",
            "This archive holds no mail yet.".to_owned(),
            "Back up an account into it first.",
        ),
        RestoreError::AccountNotChosen { names } => request_failure(
            "account_not_chosen",
            format!("This archive holds {} accounts: {}.", names.len(), names.join(", ")),
            "Choose which one to restore.",
        ),
        RestoreError::AccountNotInArchive { name, known } => request_failure(
            "account_not_in_archive",
            format!(
                "This archive has no account \"{name}\". It holds: {}.",
                known.join(", ")
            ),
            "Choose one of the accounts the archive holds.",
        ),
        RestoreError::FoldersNotFound { names } => request_failure(
            "folders_not_found",
            format!("The archive has no folder named {}.", names.join(", ")),
            "Choose the folders again from the list.",
        ),
        RestoreError::Archive(error) => {
            return Err(AppError::new(ErrorCode::ArchiveFailed, sentence(&error.to_string())));
        }
        RestoreError::Storage(error) => {
            return Err(AppError::new(ErrorCode::DatabaseFailed, sentence(&error.to_string())));
        }
        other @ (RestoreError::Stopped | RestoreError::PlanStale(_)) => {
            return Err(AppError::new(ErrorCode::Unexpected, sentence(&other.to_string())));
        }
    })
}

/// The limits a restore runs with when its plan allows messages of up to
/// `max_message_bytes`.
fn limits_for(max_message_bytes: Option<u64>) -> BackupLimits {
    let mut limits = BackupLimits::default();
    if let Some(bytes) = max_message_bytes {
        limits.max_message_bytes = bytes;
        limits.in_flight_budget_bytes = bytes.saturating_mul(2);
    }
    limits
}

/// `plan_restore`: the dry run of a restore. Opens the archive read-only
/// and lists the destination's folders; creates and adds nothing (PL-2).
/// The plan is kept for `start_restore`.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a form that cannot be meant,
/// [`ErrorCode::ArchiveFailed`] if the archive cannot be opened, or an
/// account or storage error. A destination that cannot be reached is a
/// [`RestorePlanOutcome::Failed`].
pub async fn plan_restore(engine: &Engine, runner: &Runner, form: RestoreForm) -> Result<RestorePlanOutcome, AppError> {
    let destination = account_id(&form.destination_account_id)?;
    let limits = BackupLimits::default();
    let request = RestoreJobRequest {
        archive_path: existing_archive(&form.archive_path)?,
        archived_account: form.archived_account.as_deref().and_then(trimmed),
        policies: policies(form.folders.as_deref(), form.mapping)?,
        max_message_bytes: limits.effective_max_message_bytes(),
    };
    let planned = engine
        .run(move |worker| {
            let account = account_of(worker, destination)?;
            let clock = worker.clock();
            worker.with_backup(limits, async |_, connector, secrets| {
                let service = RestoreService::new(worker.database(), worker.data_dir(), clock.as_ref());
                let mut target = DestinationAccountConnector::new(connector, account.clone(), secrets);
                let stop = StopSignal::new();
                service
                    .plan(
                        &account,
                        &request,
                        Runtime {
                            connector: &mut target,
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
            let plan = Box::new(planned.plan.clone());
            let commands = planned.commands.clone();
            runner.keep_restore_plan(destination, planned);
            Ok(RestorePlanOutcome::Planned { plan, commands })
        }
        Err(error) => Ok(RestorePlanOutcome::Failed {
            failure: restore_plan_failed(error)?,
        }),
    }
}

/// What a restore job thread is asked to do.
enum Work {
    Start(Box<PlannedRestore>),
    Resume(JobId),
}

/// Runs `work` into `account` on a job thread of its own and returns once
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
            let destination = account_of(worker, account)?;
            let clock = worker.clock();
            // The plan carries the size limit the job was started with.
            let limits = limits_for(match &work {
                Work::Start(planned) => Some(planned.plan.max_message_bytes),
                Work::Resume(id) => RestoreService::new(worker.database(), worker.data_dir(), clock.as_ref())
                    .plan_of(&id.to_string())
                    .ok()
                    .flatten()
                    .map(|plan| plan.max_message_bytes),
            });
            let stop = events.stop.clone();
            let events = &mut events;
            let clock = clock.as_ref();
            worker.with_backup(limits, async move |_, connector, secrets| {
                let service = RestoreService::new(worker.database(), worker.data_dir(), clock);
                let mut target = DestinationAccountConnector::new(connector, destination.clone(), secrets);
                let mut time = SystemTime::new();
                let runtime = Runtime {
                    connector: &mut target,
                    time: &mut time,
                    stop: &stop,
                };
                match work {
                    Work::Start(planned) => service.restore_planned(&destination, *planned, runtime, events).await,
                    Work::Resume(id) => service.resume(id, &destination, runtime, events).await,
                }
            })
        });
        events.finish(ended(result));
    })?;
    job_started(answer).await
}

/// `start_restore`: runs the reviewed plan `plan_id` as a new job. Returns
/// as soon as the job exists; the rest arrives as events through `sink`.
///
/// # Errors
///
/// [`ErrorCode::PlanExpired`] if the plan was used, dropped or is too old;
/// [`ErrorCode::InvalidRequest`] if its folder mapping still needs
/// decisions (the plan is kept, nothing ran); an account or storage error.
pub async fn start_restore(
    engine: &Engine,
    runner: &Runner,
    plan_id: &str,
    sink: JobSink,
) -> Result<JobSummary, AppError> {
    let (account, planned) = runner.take_restore_plan(plan_id.trim())?;
    if !planned.plan.conflicts.is_empty() {
        let count = planned.plan.conflicts.len();
        runner.keep_restore_plan(account, planned);
        return Err(AppError::new(
            ErrorCode::InvalidRequest,
            format!(
                "{count} folder mapping(s) need a decision before anything is restored. Add a rule for each, then \
                 make the plan again."
            ),
        ));
    }
    run_job(engine, runner, account, Work::Start(Box::new(planned)), sink).await
}

/// Continues the paused, interrupted or needs-attention restore job `id`
/// into `account`. [`crate::backup::resume`] calls this for a restore job.
///
/// # Errors
///
/// [`ErrorCode::JobStateConflict`] if the job cannot be resumed; an
/// account or storage error.
pub(crate) async fn resume_restore(
    engine: &Engine,
    runner: &Runner,
    account: AccountId,
    id: JobId,
    sink: JobSink,
) -> Result<JobSummary, AppError> {
    run_job(engine, runner, account, Work::Resume(id), sink).await
}

/// `get_restore_report`: the report of a restore job.
///
/// # Errors
///
/// [`ErrorCode::JobNotFound`], or [`ErrorCode::ReportUnavailable`] if the
/// job never ran.
pub async fn get_restore_report(engine: &Engine, id: &str) -> Result<RestoreReport, AppError> {
    let id = job_id(id)?;
    engine
        .run(move |worker| {
            let clock = worker.clock();
            RestoreService::new(worker.database(), worker.data_dir(), clock.as_ref())
                .report(&id.to_string())
                .map_err(|error| job_error(&error))
        })
        .await
}

/// Where a migration's mail travels, checked.
enum Route {
    ViaArchive(PathBuf),
    Direct { start_over: bool },
}

/// A migration form, checked.
struct Migration {
    source: AccountId,
    destination: AccountId,
    route: Route,
    selection: FolderSelection,
    policies: RestorePolicies,
    limits: BackupLimits,
}

fn migration(form: MigrationForm) -> Result<Migration, AppError> {
    Ok(Migration {
        source: account_id(&form.source_account_id)?,
        destination: account_id(&form.destination_account_id)?,
        route: match &form.route {
            MigrationRoute::ViaArchive { archive } => Route::ViaArchive(archive_path(archive)?),
            MigrationRoute::Direct { start_over } => Route::Direct {
                start_over: *start_over,
            },
        },
        policies: policies(form.folders.as_deref(), form.mapping)?,
        selection: selection(form.folders)?,
        limits: BackupLimits::default(),
    })
}

/// The two accounts of a migration, refused if they are the same mailbox
/// (AC-7).
fn both_accounts(worker: &Worker<'_>, migration: &Migration) -> Result<(Account, Account), AppError> {
    let source = account_of(worker, migration.source)?;
    let destination = account_of(worker, migration.destination)?;
    check_accounts(&source, &destination)
        .map_err(|refused| AppError::new(ErrorCode::InvalidRequest, sentence(&refused.to_string())))?;
    Ok((source, destination))
}

/// `plan_migration`: reads the source as a backup's plan would, and the
/// destination too when the archive of an earlier pass is there to plan
/// the restore from. Changes nothing on either server or on disk.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a form that cannot be meant,
/// including the same mailbox on both sides; an archive, account or
/// storage error. A server that cannot be reached is a
/// [`MigrationPlanOutcome::Failed`].
pub async fn plan_migration(engine: &Engine, form: MigrationForm) -> Result<MigrationPlanOutcome, AppError> {
    let migration = migration(form)?;
    engine
        .run(move |worker| {
            let (source, destination) = both_accounts(worker, &migration)?;
            let clock = worker.clock();
            let (fetch_into, spool_bytes) = match &migration.route {
                Route::ViaArchive(archive) => (archive.clone(), None),
                Route::Direct { .. } => (
                    spool_path(worker.data_dir(), source.id(), destination.id()),
                    Some(DEFAULT_SPOOL_BYTES),
                ),
            };
            worker.with_backup(migration.limits, async |jobs, connector, secrets| {
                let stop = StopSignal::new();
                let mut time = SystemTime::new();
                let mut from = AccountConnector::new(connector, source.clone(), secrets);
                let request = BackupRequest {
                    archive_path: fetch_into.clone(),
                    selection: migration.selection.clone(),
                    limits: migration.limits,
                };
                let runtime = Runtime {
                    connector: &mut from,
                    time: &mut time,
                    stop: &stop,
                };
                let planned = match jobs.plan(&source, &request, runtime).await {
                    Ok(planned) => planned,
                    Err(error) => {
                        return match crate::backup::plan_failure(error) {
                            Ok(failure) => Ok(MigrationPlanOutcome::Failed {
                                side: Side::Source,
                                failure,
                            }),
                            Err(error) => Err(error),
                        };
                    }
                };
                let mut destination_plan = None;
                if spool_bytes.is_none() && fetch_into.join(MANIFEST_FILE).is_file() {
                    let restores = RestoreService::new(worker.database(), worker.data_dir(), clock.as_ref());
                    let mut to = DestinationAccountConnector::new(connector, destination.clone(), secrets);
                    let request = RestoreJobRequest {
                        archive_path: fetch_into.clone(),
                        archived_account: Some(source.id().to_string()),
                        policies: migration.policies.clone(),
                        max_message_bytes: migration.limits.effective_max_message_bytes(),
                    };
                    let runtime = Runtime {
                        connector: &mut to,
                        time: &mut time,
                        stop: &stop,
                    };
                    match restores.plan(&destination, &request, runtime).await {
                        Ok(planned) => destination_plan = Some(Box::new(planned.plan)),
                        // The archive is there but this source has not
                        // been backed up into it yet.
                        Err(
                            RestoreError::EmptyArchive
                            | RestoreError::AccountNotInArchive { .. }
                            | RestoreError::FoldersNotFound { .. },
                        ) => {}
                        Err(error) => {
                            return Ok(MigrationPlanOutcome::Failed {
                                side: Side::Destination,
                                failure: restore_plan_failed(error)?,
                            });
                        }
                    }
                }
                Ok(MigrationPlanOutcome::Planned {
                    source: Box::new(PlanSummary::from(&planned.plan)),
                    commands: planned.commands,
                    destination: destination_plan,
                    spool_bytes,
                })
            })?
        })
        .await
}

/// Passes a migration's job events on to the window and says which step
/// is in hand.
struct Steps {
    window: WindowEvents,
    runner: Runner,
    sink: StepSink,
    operation_id: String,
    step: Option<MigrationStep>,
    job: Option<JobId>,
}

impl Steps {
    fn emit(&self, step: MigrationStep, job: Option<JobId>) {
        (self.sink)(MigrationStepEvent {
            operation_id: self.operation_id.clone(),
            revision: self.runner.next_revision(),
            step,
            job_id: job.map(|job| job.to_string()),
        });
    }

    /// A new part begins. Its job does not exist yet.
    fn say(&mut self, step: MigrationStep) {
        self.step = Some(step);
        self.emit(step, None);
    }

    /// A job reported a state: if it is a new job, it is the one doing the
    /// part in hand, and the window is told which.
    fn job_seen(&mut self, job: &JobRecord) {
        if self.job != Some(job.id) {
            self.job = Some(job.id);
            if let Some(step) = self.step {
                self.emit(step, Some(job.id));
            }
        }
    }
}

impl JobEvents for Steps {
    fn waiting(&mut self, job: &JobRecord, ahead: u64) {
        JobEvents::waiting(&mut self.window, job, ahead);
    }

    fn state(&mut self, job: &JobRecord) {
        JobEvents::state(&mut self.window, job);
        self.job_seen(job);
    }

    fn progress(&mut self, progress: &BackupProgress) {
        JobEvents::progress(&mut self.window, progress);
    }
}

impl RestoreEvents for Steps {
    fn waiting(&mut self, job: &JobRecord, ahead: u64) {
        RestoreEvents::waiting(&mut self.window, job, ahead);
    }

    fn state(&mut self, job: &JobRecord) {
        RestoreEvents::state(&mut self.window, job);
        self.job_seen(job);
    }

    fn progress(&mut self, progress: &RestoreProgress) {
        RestoreEvents::progress(&mut self.window, progress);
    }
}

impl DirectEvents for Steps {
    fn step(&mut self, step: &DirectStep) {
        self.say(MigrationStep::from(step));
    }
}

/// A migration's result and the last job it ran.
type Migrated = (MigrationOutcome, Option<Ended>);

/// How a migration that ran both halves ended, from the states of its
/// last jobs.
fn completed_end(states: impl IntoIterator<Item = JobState>) -> MigrationEnd {
    if states.into_iter().all(|state| state == JobState::Completed) {
        MigrationEnd::Completed
    } else {
        MigrationEnd::CompletedWithWarnings
    }
}

/// The outcome of a direct migration, for the window.
fn direct_outcome(outcome: &DirectOutcome) -> Migrated {
    let fetch = outcome.last_fetch.as_ref().map(|fetch| &fetch.job);
    let delivery = outcome.last_delivery.as_ref().map(|delivery| &delivery.job);
    let (end, reason, room) = match outcome.end {
        DirectEnd::Finished => (
            completed_end(fetch.into_iter().chain(delivery).map(|job| job.state)),
            None,
            None,
        ),
        DirectEnd::SourceStopped => (
            MigrationEnd::StoppedAtSource,
            fetch.and_then(|job| job.error_message.clone()),
            None,
        ),
        DirectEnd::DestinationStopped => (
            MigrationEnd::StoppedAtDestination,
            delivery.and_then(|job| job.error_message.clone()),
            None,
        ),
        DirectEnd::NoRoom {
            free_bytes,
            needed_bytes,
        } => (MigrationEnd::NoRoom, None, Some((free_bytes, needed_bytes))),
    };
    // The job the thread worked on last is the one the window still shows
    // as running.
    let last = match outcome.end {
        DirectEnd::SourceStopped => outcome.last_fetch.as_ref().map(Ended::from),
        _ => outcome
            .last_delivery
            .as_ref()
            .map(Ended::from)
            .or_else(|| outcome.last_fetch.as_ref().map(Ended::from)),
    };
    (
        MigrationOutcome {
            end,
            reason,
            backup_job: fetch.map(JobSummary::from),
            restore_job: delivery.map(JobSummary::from),
            archive_path: None,
            direct: Some(DirectSummary {
                rounds: outcome.rounds,
                fetched_messages: outcome.fetched.messages,
                fetched_bytes: outcome.fetched.bytes,
                delivered: outcome.delivered,
                removed_messages: outcome.removed.messages,
                kept_messages: outcome.kept.messages,
                kept_bytes: outcome.kept.bytes,
                free_bytes: room.map(|(free, _)| free),
                needed_bytes: room.map(|(_, needed)| needed),
                violations: outcome.violations.clone(),
            }),
        },
        last,
    )
}

/// `run_migration`: migrates the source account into the destination and
/// returns when it has ended, however it ended. Each job it runs reports
/// through `sink` like any job; `steps` hears which part is in hand, under
/// `operation_id`.
///
/// Stopping is stopping the job in hand (`pause_job`, `cancel_job`,
/// `stop_job_now`): the migration then ends as stopped. Running it again
/// continues it; nothing is fetched or added twice.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a form or operation ID that cannot be
/// meant, including the same mailbox on both sides; an account, archive or
/// storage error. A migration that stopped part way is a result, not an
/// error.
pub async fn run_migration(
    engine: &Engine,
    runner: &Runner,
    form: MigrationForm,
    operation_id: &str,
    sink: JobSink,
    steps: StepSink,
) -> Result<MigrationOutcome, AppError> {
    check_operation_id(operation_id)?;
    let migration = migration(form)?;
    let (window, _first_job) = WindowEvents::new(runner, sink);
    let mut events = Steps {
        window,
        runner: runner.clone(),
        sink: steps,
        operation_id: operation_id.to_owned(),
        step: None,
        job: None,
    };
    engine
        .run(move |worker| {
            let migrated = migrate(worker, &migration, &mut events);
            let (outcome, last) = match migrated {
                Ok((outcome, last)) => (Ok(outcome), Ok(last)),
                Err(error) => (Err(error.clone()), Err(error)),
            };
            events.window.finish(last);
            outcome
        })
        .await
}

fn migrate(worker: &Worker<'_>, migration: &Migration, events: &mut Steps) -> Result<Migrated, AppError> {
    let (source, destination) = both_accounts(worker, migration)?;
    let clock = worker.clock();
    let limits = migration.limits;
    let stop = events.window.stop.clone();
    if let Route::Direct { start_over: true } = migration.route {
        remove_spool(worker.data_dir(), source.id(), destination.id())
            .map_err(|error| AppError::new(ErrorCode::ArchiveFailed, sentence(&error.to_string())))?;
    }
    worker.with_backup(limits, async |jobs, connector, secrets| {
        let restores = RestoreService::new(worker.database(), worker.data_dir(), clock.as_ref());
        let mut from = AccountConnector::new(connector, source.clone(), secrets);
        let mut to = DestinationAccountConnector::new(connector, destination.clone(), secrets);
        let mut time = SystemTime::new();
        match &migration.route {
            Route::Direct { .. } => {
                let request = DirectRequest {
                    spool_path: spool_path(worker.data_dir(), source.id(), destination.id()),
                    selection: migration.selection.clone(),
                    limits,
                    policies: migration.policies.clone(),
                    spool_bytes: DEFAULT_SPOOL_BYTES,
                };
                let transfers = worker.database().transfers();
                let outcome = migrate_direct(
                    DirectServices {
                        backups: jobs,
                        restores: &restores,
                        transfers: &transfers,
                    },
                    &source,
                    &destination,
                    &request,
                    DirectParts {
                        source: &mut from,
                        destination: &mut to,
                        time: &mut time,
                        stop: &stop,
                    },
                    events,
                )
                .await;
                match outcome {
                    Ok(outcome) => Ok(direct_outcome(&outcome)),
                    Err(DirectError::Jobs(error)) => Err(job_error(&error)),
                    Err(error) => Err(AppError::new(
                        ErrorCode::ArchiveFailed,
                        format!(
                            "{} Mail that was delivered stays delivered and on record. Run the migration again to \
                             continue.",
                            sentence(&error.to_string())
                        ),
                    )),
                }
            }
            Route::ViaArchive(archive) => {
                // Half one: the ordinary backup of the source.
                events.say(MigrationStep::BackingUp);
                let request = BackupRequest {
                    archive_path: archive.clone(),
                    selection: migration.selection.clone(),
                    limits,
                };
                let runtime = Runtime {
                    connector: &mut from,
                    time: &mut time,
                    stop: &stop,
                };
                let backed_up = jobs
                    .backup(&source, &request, runtime, events)
                    .await
                    .map_err(|error| job_error(&error))?;
                let kept = Some(backed_up.job.archive_path.clone());
                let fit = match &backed_up.report {
                    Some(report) => backup_is_fit_to_restore(report).map_err(|refused| sentence(&refused.to_string())),
                    None => Err(backed_up.job.error_message.clone().unwrap_or_else(|| {
                        "The backup of the source did not run, so nothing was restored.".to_owned()
                    })),
                };
                if let Err(why) = fit {
                    return Ok((
                        MigrationOutcome {
                            end: MigrationEnd::StoppedAtSource,
                            reason: Some(why),
                            backup_job: Some(JobSummary::from(&backed_up.job)),
                            restore_job: None,
                            archive_path: kept,
                            direct: None,
                        },
                        Some(Ended::from(&backed_up)),
                    ));
                }

                // Half two: the ordinary restore of that archive.
                events.say(MigrationStep::Restoring);
                let request = RestoreJobRequest {
                    archive_path: archive.clone(),
                    archived_account: Some(source.id().to_string()),
                    policies: migration.policies.clone(),
                    max_message_bytes: limits.effective_max_message_bytes(),
                };
                let runtime = Runtime {
                    connector: &mut to,
                    time: &mut time,
                    stop: &stop,
                };
                let restored = restores
                    .restore(&destination, &request, runtime, events)
                    .await
                    .map_err(|error| job_error(&error))?;
                let done = matches!(
                    restored.job.state,
                    JobState::Completed | JobState::CompletedWithWarnings
                );
                Ok((
                    MigrationOutcome {
                        end: if done {
                            completed_end([backed_up.job.state, restored.job.state])
                        } else {
                            MigrationEnd::StoppedAtDestination
                        },
                        reason: if done { None } else { restored.job.error_message.clone() },
                        backup_job: Some(JobSummary::from(&backed_up.job)),
                        restore_job: Some(JobSummary::from(&restored.job)),
                        archive_path: kept,
                        direct: None,
                    },
                    Some(Ended::from(&restored)),
                ))
            }
        }
    })?
}
