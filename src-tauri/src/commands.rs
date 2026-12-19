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
use mailsave_core::connection::{CertificateInspection, ConnectionTestReport};
use mailsave_core::persistence::Settings;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;

use crate::accounts::{
    self, AccountForm, DiagnosisOutcome, FoldersOutcome, INVENTORY_PROGRESS_EVENT, Password, ProfileOption,
    ProgressSink, RemovedAccount, SavedAccount,
};
use crate::app_info::AppInfo;
use crate::error::{AppError, ErrorCode};
use crate::settings::SettingsChange;
use crate::state::AppState;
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
