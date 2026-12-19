//! The MailSave desktop shell.
//!
//! This crate is the window around MailSave: it starts Tauri, opens the
//! engine's data folder (the same one the `mailsave` command uses), exposes
//! a small set of typed commands to the React screens in `ui/`, and keeps
//! the app up to date. It holds no mail logic: accounts, connections and
//! folders are `mailsave-core`'s use cases, called from here. Archives and
//! jobs arrive in later milestones; until then the screens say so plainly.
//!
//! Module map:
//!
//! - [`commands`]: the doorway from the window. Thin on purpose.
//! - [`accounts`]: the account and folder commands, without Tauri.
//! - [`engine`]: how engine work runs on its own thread (read this first).
//! - [`settings`]: the settings change, and the one-time import of the old
//!   settings file into the application database.
//! - [`update`]: the update policy (pure) and its glue to the updater plugin.
//! - [`work`]: what the updater asks about running jobs and held locks.
//! - [`state`]: what is shared between commands while the app runs.
//! - [`app_info`]: version, licence and commit for the About section.
//! - [`error`]: the one error type every command returns.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod accounts;
pub mod app_info;
pub mod commands;
pub mod engine;
pub mod error;
pub mod settings;
pub mod state;
pub mod update;
pub mod work;

#[cfg(test)]
mod generated_types;

use std::sync::Arc;

use tauri::Manager;

use mailsave_core::credentials::OsCredentialStore;
use mailsave_core::persistence::{DATA_DIR_ENV, resolve_data_dir};

use crate::engine::{Engine, system_clock};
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
            // One data folder for the desktop and the command line (DB-4,
            // CLI-3), with the same MAILSAVE_DATA_DIR override.
            let data_dir = resolve_data_dir(None, std::env::var_os(DATA_DIR_ENV).as_deref())?;
            log::info!("data folder: {}", data_dir.display());
            let engine = Engine::new(data_dir, Arc::new(OsCredentialStore::new()), system_clock());
            // Builds before this one kept settings in a JSON file in the
            // config folder; it is imported once and kept, renamed.
            let legacy = app.path().app_config_dir().ok();
            let (settings, notes) = tauri::async_runtime::block_on(state::load_settings(&engine, legacy.as_deref()));
            for note in notes {
                log::warn!("{note}");
            }
            // No job runner exists yet (milestone M2), so nothing is ever
            // busy and no locks are held. See `work`.
            app.manage(AppState::new(
                engine,
                settings,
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
            commands::list_security_profiles,
            commands::list_accounts,
            commands::save_account,
            commands::set_account_password,
            commands::remove_account,
            commands::test_account,
            commands::list_folders,
            commands::cancel_inventory,
            commands::inspect_certificate,
            commands::pin_certificate,
            commands::diagnose_account,
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("MailSave could not start: {error}");
        std::process::exit(1);
    }
}
