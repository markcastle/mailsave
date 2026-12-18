//! The commands the window may call (spec section 12).
//!
//! Each one is a thin, typed doorway: it validates what arrives, hands the
//! work to the module that owns it, and returns a camelCase DTO or an
//! [`AppError`]. No logic lives here. The list of commands is also in
//! `build.rs` and `capabilities/default.json`; all three must agree.

use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::app_info::AppInfo;
use crate::error::{AppError, ErrorCode};
use crate::settings::{Settings, SettingsChange};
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
/// [`ErrorCode::SettingsNotSaved`] if the file cannot be written. An unknown
/// field in `change` is refused by Tauri before this runs.
#[tauri::command]
pub fn update_settings(state: State<'_, AppState>, change: SettingsChange) -> Result<Settings, AppError> {
    state.change_settings(change)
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
