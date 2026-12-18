//! The MailSave desktop shell.
//!
//! This crate is the window around MailSave: it starts Tauri, loads the
//! person's settings, exposes a small set of typed commands to the React
//! screens in `ui/`, and keeps the app up to date. It holds no mail logic.
//! Accounts, archives and jobs live in `mailsave-core` and are connected to
//! the shell in later milestones; until then the screens say plainly that
//! those parts are not built yet.
//!
//! Module map:
//!
//! - [`commands`]: the doorway from the window. Thin on purpose.
//! - [`settings`]: the settings type and the JSON file that keeps it.
//! - [`update`]: the update policy (pure) and its glue to the updater plugin.
//! - [`work`]: what the updater asks about running jobs and held locks.
//! - [`state`]: what is shared between commands while the app runs.
//! - [`app_info`]: version, licence and commit for the About section.
//! - [`error`]: the one error type every command returns.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod app_info;
pub mod commands;
pub mod error;
pub mod settings;
pub mod state;
pub mod update;
pub mod work;

use std::sync::Arc;

use tauri::Manager;

use crate::settings::SettingsFile;
use crate::state::AppState;
use crate::work::NoJobsYet;

/// Starts the app and blocks until it exits.
///
/// If Tauri itself cannot start (for example no display, or a broken
/// WebView install) the reason is printed and the process exits with
/// status 1, rather than panicking.
pub fn run() {
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_log::Builder::new().level(log::LevelFilter::Info).build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            let opened = SettingsFile::open(&dir);
            if let Some(problem) = &opened.problem {
                log::warn!("using default settings: {problem}");
            }
            log::info!("settings file: {}", opened.file.path().display());
            // No job runner exists yet (milestone M2), so nothing is ever
            // busy and no locks are held. See `work`.
            app.manage(AppState::new(
                opened.settings,
                opened.file,
                Arc::new(NoJobsYet),
                Arc::new(NoJobsYet),
            ));
            update::start(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::get_settings,
            commands::update_settings,
            commands::check_update,
            commands::install_update,
            commands::open_release_notes,
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("MailSave could not start: {error}");
        std::process::exit(1);
    }
}
