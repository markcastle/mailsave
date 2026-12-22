//! The commands the window may call (spec section 12).
//!
//! Each one is a thin, typed doorway: Tauri checks the argument types, the
//! module that owns the work validates the values, and the command returns
//! a camelCase DTO or an [`AppError`]. No logic lives here. The list of
//! commands is also in `build.rs` and `capabilities/default.json`; all three
//! must agree.
//!
//! Every command that touches the engine is `async`, so it runs off the
//! window's thread; the engine work itself runs on a thread of its own
//! (see [`crate::engine`]).

use std::sync::Arc;

use mailsave_core::accounts::AccountSummary;
use mailsave_core::backup::inspect::{ArchiveSummary, VerifySummary};
use mailsave_core::backup::{BackupReport, KnownArchive};
use mailsave_core::connection::{CertificateInspection, ConnectionTestReport};
use mailsave_core::jobs::{JobSummary, RequestedAction};
use mailsave_core::persistence::Settings;
use mailsave_core::restore::RestoreReport;
use serde::Deserialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::accounts::{
    self, AccountForm, DiagnosisOutcome, FoldersOutcome, INVENTORY_PROGRESS_EVENT, Password, ProfileOption,
    ProgressSink, RemovedAccount, SavedAccount,
};
use crate::app_info::AppInfo;
use crate::backup::{
    self, BackupForm, ExportedReport, JOB_FINISHED_EVENT, JOB_PROGRESS_EVENT, JOB_STATE_EVENT, JobDetailView, JobEvent,
    JobSink, PlanOutcome, RESTORE_PROGRESS_EVENT, ReportFormat, StopOutcome, VERIFY_PROGRESS_EVENT, VerifySink,
};
use crate::error::{AppError, ErrorCode};
use crate::settings::SettingsChange;
use crate::state::AppState;
use crate::transfer::{
    self, MIGRATION_STEP_EVENT, MigrationForm, MigrationOutcome, MigrationPlanOutcome, RestoreForm, RestorePlanOutcome,
    StepSink,
};
use crate::update::{self, InstallOutcome, UpdateStatus};

/// Facts about this build for the About section.
#[tauri::command]
pub fn app_info(app: AppHandle) -> AppInfo {
    AppInfo::for_this_build(app.package_info().version.to_string(), update::this_route())
}

/// The current settings.
#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings()
}

/// Changes the settings named in `change` and returns the result.
///
/// # Errors
///
/// [`ErrorCode::SettingsNotSaved`] if the database cannot be written. An
/// unknown field in `change` is refused by Tauri before this runs.
#[tauri::command]
pub async fn update_settings(state: State<'_, AppState>, change: SettingsChange) -> Result<Settings, AppError> {
    state.change_settings(change).await
}

/// The security profiles the account form offers, with what each exposes.
#[tauri::command]
pub fn list_security_profiles() -> Vec<ProfileOption> {
    accounts::profile_options()
}

/// Every saved account, without secrets.
///
/// # Errors
///
/// See [`accounts::list`].
#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> Result<Vec<AccountSummary>, AppError> {
    accounts::list(state.engine()).await
}

/// Creates or changes an account. `password` is write-only.
///
/// # Errors
///
/// See [`accounts::save`].
#[tauri::command]
pub async fn save_account(
    state: State<'_, AppState>,
    form: AccountForm,
    password: Option<Password>,
) -> Result<SavedAccount, AppError> {
    accounts::save(state.engine(), form, password).await
}

/// Saves a new password for an account, where the account keeps it.
///
/// # Errors
///
/// See [`accounts::set_password`].
#[tauri::command]
pub async fn set_account_password(
    state: State<'_, AppState>,
    id: String,
    password: Password,
) -> Result<AccountSummary, AppError> {
    accounts::set_password(state.engine(), &id, password).await
}

/// Removes an account and its saved password.
///
/// # Errors
///
/// See [`accounts::remove`].
#[tauri::command]
pub async fn remove_account(state: State<'_, AppState>, id: String) -> Result<RemovedAccount, AppError> {
    accounts::remove(state.engine(), &id).await
}

/// Tests an account's connection, phase by phase, read-only.
///
/// # Errors
///
/// See [`accounts::test`].
#[tauri::command]
pub async fn test_account(state: State<'_, AppState>, id: String) -> Result<ConnectionTestReport, AppError> {
    accounts::test(state.engine(), &id).await
}

/// Lists an account's folders, and counts them with `inventory`. Progress
/// goes to the window as `inventory_progress` events.
///
/// # Errors
///
/// See [`accounts::folders`].
#[tauri::command]
pub async fn list_folders(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    inventory: Option<bool>,
    operation_id: Option<String>,
) -> Result<FoldersOutcome, AppError> {
    let sink: ProgressSink = Arc::new(move |event| {
        if let Err(error) = app.emit(INVENTORY_PROGRESS_EVENT, event) {
            log::warn!("an inventory progress event could not be sent to the window: {error}");
        }
    });
    accounts::folders(state.engine(), &id, inventory.unwrap_or(false), operation_id, sink).await
}

/// Asks a running inventory to stop after the folder it is counting.
#[tauri::command]
pub fn cancel_inventory(state: State<'_, AppState>, operation_id: String) -> bool {
    accounts::cancel_inventory(state.engine(), &operation_id)
}

/// Shows the certificate an account's server presents.
///
/// # Errors
///
/// See [`accounts::inspect`].
#[tauri::command]
pub async fn inspect_certificate(state: State<'_, AppState>, id: String) -> Result<CertificateInspection, AppError> {
    accounts::inspect(state.engine(), &id).await
}

/// Pins the certificate the person accepted.
///
/// # Errors
///
/// See [`accounts::pin`].
#[tauri::command]
pub async fn pin_certificate(
    state: State<'_, AppState>,
    id: String,
    fingerprint: String,
) -> Result<AccountSummary, AppError> {
    accounts::pin(state.engine(), &id, &fingerprint).await
}

/// Runs the opt-in Legacy TLS diagnostic.
///
/// # Errors
///
/// See [`accounts::diagnose`].
#[tauri::command]
pub async fn diagnose_account(state: State<'_, AppState>, id: String) -> Result<DiagnosisOutcome, AppError> {
    accounts::diagnose(state.engine(), &id).await
}

/// The sink that sends job events to the window.
fn job_events(app: AppHandle) -> JobSink {
    Arc::new(move |event| {
        let sent = match &event {
            JobEvent::State(payload) => app.emit(JOB_STATE_EVENT, payload),
            JobEvent::Progress(payload) => app.emit(JOB_PROGRESS_EVENT, payload),
            JobEvent::RestoreProgress(payload) => app.emit(RESTORE_PROGRESS_EVENT, payload),
            JobEvent::Finished(payload) => app.emit(JOB_FINISHED_EVENT, payload),
        };
        if let Err(error) = sent {
            log::warn!("a job event could not be sent to the window: {error}");
        }
    })
}

/// Plans a backup without writing anything: the dry run.
///
/// # Errors
///
/// See [`backup::plan`].
#[tauri::command]
pub async fn plan_backup(state: State<'_, AppState>, form: BackupForm) -> Result<PlanOutcome, AppError> {
    backup::plan(state.engine(), state.runner(), form).await
}

/// Starts the reviewed plan `plan_id` as a backup job. Progress goes to
/// the window as `job_state_changed`, `job_progress` and `job_finished`.
///
/// # Errors
///
/// See [`backup::start`].
#[tauri::command]
pub async fn start_backup(app: AppHandle, state: State<'_, AppState>, plan_id: String) -> Result<JobSummary, AppError> {
    backup::start(state.engine(), state.runner(), &plan_id, job_events(app)).await
}

/// Continues a paused or interrupted job.
///
/// # Errors
///
/// See [`backup::resume`].
#[tauri::command]
pub async fn resume_job(app: AppHandle, state: State<'_, AppState>, job_id: String) -> Result<JobSummary, AppError> {
    backup::resume(state.engine(), state.runner(), &job_id, job_events(app)).await
}

/// Asks a job to pause after the message it is copying.
///
/// # Errors
///
/// See [`backup::request_stop`].
#[tauri::command]
pub async fn pause_job(state: State<'_, AppState>, job_id: String) -> Result<StopOutcome, AppError> {
    backup::request_stop(state.engine(), state.runner(), &job_id, RequestedAction::Pause).await
}

/// Asks a job to stop for good after the message it is copying.
///
/// # Errors
///
/// See [`backup::request_stop`].
#[tauri::command]
pub async fn cancel_job(state: State<'_, AppState>, job_id: String) -> Result<StopOutcome, AppError> {
    backup::request_stop(state.engine(), state.runner(), &job_id, RequestedAction::Cancel).await
}

/// Stops a job this window runs without waiting for the message in flight.
///
/// # Errors
///
/// See [`backup::stop_now`].
#[tauri::command]
pub fn stop_job_now(state: State<'_, AppState>, job_id: String) -> Result<(), AppError> {
    backup::stop_now(state.runner(), &job_id)
}

/// Every job, newest first.
///
/// # Errors
///
/// See [`backup::list_jobs`].
#[tauri::command]
pub async fn list_jobs(state: State<'_, AppState>) -> Result<Vec<JobSummary>, AppError> {
    backup::list_jobs(state.engine()).await
}

/// One job with its folders and plan.
///
/// # Errors
///
/// See [`backup::get_job`].
#[tauri::command]
pub async fn get_job(state: State<'_, AppState>, job_id: String) -> Result<JobDetailView, AppError> {
    backup::get_job(state.engine(), state.runner(), &job_id).await
}

/// A job's report.
///
/// # Errors
///
/// See [`backup::get_report`].
#[tauri::command]
pub async fn get_report(state: State<'_, AppState>, job_id: String) -> Result<BackupReport, AppError> {
    backup::get_report(state.engine(), &job_id).await
}

/// Asks the person where to save a job's report, in the system's own save
/// dialog, and writes it there. `None` if the person closed the dialog.
/// The window never names the file itself.
///
/// # Errors
///
/// See [`backup::export_report`].
#[tauri::command]
pub async fn export_report(
    app: AppHandle,
    state: State<'_, AppState>,
    job_id: String,
    format: ReportFormat,
) -> Result<Option<ExportedReport>, AppError> {
    let short: String = job_id
        .trim()
        .chars()
        .take(8)
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let (send, chosen) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Save the report")
        .set_file_name(format!("mailsave-report-{short}.{}", format.extension()))
        .add_filter(format.extension().to_uppercase(), &[format.extension()])
        .save_file(move |path| {
            let _ = send.send(path.and_then(|path| path.into_path().ok()));
        });
    match chosen.await.ok().flatten() {
        Some(path) => backup::export_report(state.engine(), &job_id, format, &path)
            .await
            .map(Some),
        None => Ok(None),
    }
}

/// What the archive folder picker is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum FolderPurpose {
    /// The folder that will hold a new archive.
    NewArchiveParent,
    /// An archive folder that exists.
    ExistingArchive,
}

/// Opens the system's folder picker and returns the folder the person
/// chose, or `None`. Nothing is read or written; the path is checked again
/// when it is used.
#[tauri::command]
pub async fn choose_folder(app: AppHandle, purpose: FolderPurpose) -> Option<String> {
    let (send, chosen) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(match purpose {
            FolderPurpose::NewArchiveParent => "Choose where to keep the new archive",
            FolderPurpose::ExistingArchive => "Choose an archive folder (ending in .mailarc)",
        })
        .set_can_create_directories(true)
        .pick_folder(move |folder| {
            let _ = send.send(folder.and_then(|folder| folder.into_path().ok()));
        });
    chosen.await.ok().flatten().map(|path| path.display().to_string())
}

/// The archives this computer's jobs wrote to.
///
/// # Errors
///
/// See [`backup::list_archives`].
#[tauri::command]
pub async fn list_archives(state: State<'_, AppState>) -> Result<Vec<KnownArchive>, AppError> {
    backup::list_archives(state.engine()).await
}

/// What an archive holds.
///
/// # Errors
///
/// See [`backup::inspect_archive`].
#[tauri::command]
pub async fn inspect_archive(state: State<'_, AppState>, path: String) -> Result<ArchiveSummary, AppError> {
    backup::inspect_archive(state.engine(), &path).await
}

/// Checks every stored message of an archive. Progress goes to the window
/// as `verify_progress` events.
///
/// # Errors
///
/// See [`backup::verify_archive`].
#[tauri::command]
pub async fn verify_archive(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    operation_id: String,
) -> Result<VerifySummary, AppError> {
    let sink: VerifySink = Arc::new(move |event| {
        if let Err(error) = app.emit(VERIFY_PROGRESS_EVENT, event) {
            log::warn!("a verification progress event could not be sent to the window: {error}");
        }
    });
    backup::verify_archive(state.engine(), state.runner(), &path, operation_id, sink).await
}

/// Plans a restore without creating or adding anything: the dry run.
///
/// # Errors
///
/// See [`transfer::plan_restore`].
#[tauri::command]
pub async fn plan_restore(state: State<'_, AppState>, form: RestoreForm) -> Result<RestorePlanOutcome, AppError> {
    transfer::plan_restore(state.engine(), state.runner(), form).await
}

/// Starts the reviewed plan `plan_id` as a restore job. Progress goes to
/// the window as `job_state_changed`, `restore_progress` and
/// `job_finished`.
///
/// # Errors
///
/// See [`transfer::start_restore`].
#[tauri::command]
pub async fn start_restore(
    app: AppHandle,
    state: State<'_, AppState>,
    plan_id: String,
) -> Result<JobSummary, AppError> {
    transfer::start_restore(state.engine(), state.runner(), &plan_id, job_events(app)).await
}

/// The report of a restore job.
///
/// # Errors
///
/// See [`transfer::get_restore_report`].
#[tauri::command]
pub async fn get_restore_report(state: State<'_, AppState>, job_id: String) -> Result<RestoreReport, AppError> {
    transfer::get_restore_report(state.engine(), &job_id).await
}

/// Reads what a migration would copy. Changes nothing.
///
/// # Errors
///
/// See [`transfer::plan_migration`].
#[tauri::command]
pub async fn plan_migration(state: State<'_, AppState>, form: MigrationForm) -> Result<MigrationPlanOutcome, AppError> {
    transfer::plan_migration(state.engine(), form).await
}

/// Migrates one account into another and returns when the migration has
/// ended. Its jobs report like any job; `migration_step` says which part
/// is in hand, under `operation_id`.
///
/// # Errors
///
/// See [`transfer::run_migration`].
#[tauri::command]
pub async fn run_migration(
    app: AppHandle,
    state: State<'_, AppState>,
    form: MigrationForm,
    operation_id: String,
) -> Result<MigrationOutcome, AppError> {
    let steps: StepSink = {
        let app = app.clone();
        Arc::new(move |event| {
            if let Err(error) = app.emit(MIGRATION_STEP_EVENT, event) {
                log::warn!("a migration step could not be sent to the window: {error}");
            }
        })
    };
    transfer::run_migration(
        state.engine(),
        state.runner(),
        form,
        &operation_id,
        job_events(app),
        steps,
    )
    .await
}

/// Asks the release feed for a newer version, now.
///
/// # Errors
///
/// [`ErrorCode::UpdatesTurnedOff`] or [`ErrorCode::UpdateCheckFailed`].
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<UpdateStatus, AppError> {
    update::status(&app).await
}

/// Installs the newer version now, or says it is waiting for a job.
///
/// `pause_first` is the person's choice of "pause the job and update now".
///
/// # Errors
///
/// Codes for a package-managed or development install, a job that would not
/// pause, nothing to install, or a failed download or install.
#[tauri::command]
pub async fn install_update(app: AppHandle, pause_first: Option<bool>) -> Result<InstallOutcome, AppError> {
    update::install_requested(&app, pause_first.unwrap_or(false)).await
}

/// Opens the release page for `version` in the system browser.
///
/// The window cannot open arbitrary links: this builds the address in Rust
/// from a validated version number, so only MailSave release pages open.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a bad version, and
/// [`ErrorCode::BrowserNotOpened`] if the system browser fails to start.
#[tauri::command]
pub fn open_release_notes(app: AppHandle, version: String) -> Result<(), AppError> {
    let url = update::release_notes_url(&version)?;
    app.opener().open_url(url, None::<&str>).map_err(|e| {
        AppError::new(
            ErrorCode::BrowserNotOpened,
            format!("MailSave could not open your web browser: {e}."),
        )
    })
}
