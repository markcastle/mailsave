//! What the shell keeps while it runs, shared by every command.
//!
//! One [`AppState`] is created at start and handed to Tauri. It owns the
//! [`Engine`] (the data folder and the credential stores every engine job
//! uses), a copy of the current settings for the updater to read without a
//! database round trip, and the [`Runner`]: the reviewed backup plans, the
//! jobs this window runs (which is what the updater asks about before it
//! installs), and the revision counter every event carries.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mailsave_core::persistence::Settings;

use crate::engine::Engine;
use crate::error::{AppError, ErrorCode};
use crate::runner::Runner;
use crate::settings::{Import, SettingsChange, apply, import_legacy_file};
use crate::work::{HeldLocks, Work};

/// State shared by every command.
pub struct AppState {
    engine: Engine,
    settings: Mutex<Settings>,
    /// Serialises settings changes, so two quick changes cannot both start
    /// from the same old value and lose one of them.
    changing: tokio::sync::Mutex<()>,
    runner: Runner,
}

impl AppState {
    /// Builds the state from the engine, the settings loaded at start and
    /// the runner of this window's backups.
    pub fn new(engine: Engine, settings: Settings, runner: Runner) -> Self {
        Self {
            engine,
            settings: Mutex::new(settings),
            changing: tokio::sync::Mutex::new(()),
            runner,
        }
    }

    /// The reviewed plans and the jobs this window runs.
    pub fn runner(&self) -> &Runner {
        &self.runner
    }

    /// The engine, for the account and folder commands.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    fn cached(&self) -> MutexGuard<'_, Settings> {
        // Settings are a plain copyable value, so a panic elsewhere while
        // holding the lock cannot leave them half-changed.
        self.settings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy of the current settings.
    pub fn settings(&self) -> Settings {
        *self.cached()
    }

    /// Applies `change`, saves it in the application database, and returns
    /// the new settings.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::SettingsNotSaved`] if the database cannot be written.
    /// The settings in memory are left as they were, so what the window
    /// shows always matches what is saved.
    pub async fn change_settings(&self, change: SettingsChange) -> Result<Settings, AppError> {
        let _one_at_a_time = self.changing.lock().await;
        let next = apply(self.settings(), change);
        self.engine
            .run(move |worker| {
                worker.database().settings().save(&next).map_err(|error| {
                    AppError::new(
                        ErrorCode::SettingsNotSaved,
                        format!("MailSave could not save your settings: {error}."),
                    )
                })
            })
            .await
            .map_err(|error| match error.code {
                ErrorCode::SettingsNotSaved => error,
                _ => AppError::new(
                    ErrorCode::SettingsNotSaved,
                    format!("MailSave could not save your settings: {}", error.message),
                ),
            })?;
        *self.cached() = next;
        Ok(next)
    }

    /// The job hook the updater asks "is anything running?".
    pub fn work(&self) -> Arc<dyn Work> {
        Arc::new(self.runner.clone())
    }

    /// The lock hook the updater calls before installing.
    pub fn locks(&self) -> Arc<dyn HeldLocks> {
        Arc::new(self.runner.clone())
    }

    /// The next event revision. Strictly increasing for the life of the
    /// process, starting at 1.
    pub fn next_revision(&self) -> u64 {
        self.runner.next_revision()
    }
}

/// Loads the settings at start: imports the old settings file from
/// `legacy_config_dir` once if the database has none yet, then reads the
/// database. Never fails: if the database cannot be used the defaults are
/// returned, and the lines to log say why.
pub async fn load_settings(engine: &Engine, legacy_config_dir: Option<&Path>) -> (Settings, Vec<String>) {
    let legacy = legacy_config_dir.map(Path::to_path_buf);
    let loaded = engine
        .run(move |worker| {
            let store = worker.database().settings();
            let mut notes = Vec::new();
            if let Some(dir) = &legacy {
                match import_legacy_file(dir, &store) {
                    Ok(Import::Imported { kept_as, .. }) => notes.push(match kept_as {
                        Ok(path) => format!("imported the old settings file; it is kept as {}", path.display()),
                        Err(reason) => format!("imported the old settings file, but it could not be renamed: {reason}"),
                    }),
                    Ok(Import::Unreadable { reason }) => {
                        notes.push(format!(
                            "the old settings file could not be read and was left as it is: {reason}"
                        ));
                    }
                    Ok(Import::NoFile | Import::AlreadyInDatabase) => {}
                    Err(error) => notes.push(format!("the old settings file was not imported: {error}")),
                }
            }
            match store.load() {
                Ok(settings) => Ok((settings, notes)),
                Err(error) => {
                    notes.push(format!("using default settings: {error}"));
                    Ok((Settings::default(), notes))
                }
            }
        })
        .await;
    loaded.unwrap_or_else(|error| {
        (
            Settings::default(),
            vec![format!("using default settings: {}", error.message)],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::system_clock;
    use mailsave_core::credentials::SessionCredentialStore;
    use mailsave_core::persistence::Theme;

    fn engine_in(dir: &Path) -> Engine {
        Engine::new(
            dir.to_path_buf(),
            Arc::new(SessionCredentialStore::new()),
            system_clock(),
        )
    }

    fn state_in(dir: &Path) -> AppState {
        AppState::new(engine_in(dir), Settings::default(), Runner::new())
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn a_change_is_saved_in_the_shared_database_and_returned() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_in(dir.path());
        let next = block_on(state.change_settings(SettingsChange {
            theme: Some(Theme::Dark),
            ..SettingsChange::default()
        }))
        .unwrap();
        assert_eq!(next.theme, Theme::Dark);
        assert_eq!(state.settings().theme, Theme::Dark);
        let (loaded, notes) = block_on(load_settings(state.engine(), None));
        assert_eq!(loaded.theme, Theme::Dark);
        assert!(notes.is_empty());
    }

    #[test]
    fn a_change_that_cannot_be_saved_leaves_settings_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocked");
        std::fs::write(&blocker, "").unwrap();
        let state = state_in(&blocker.join("inner"));
        let error = block_on(state.change_settings(SettingsChange {
            auto_update: Some(true),
            ..SettingsChange::default()
        }))
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::SettingsNotSaved);
        assert!(error.retryable);
        assert!(!state.settings().auto_update);
    }

    #[test]
    fn the_first_start_imports_the_old_file_and_later_starts_read_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::create_dir(&config).unwrap();
        std::fs::write(config.join("settings.json"), r#"{"theme":"light","autoUpdate":true}"#).unwrap();
        let engine = engine_in(&dir.path().join("data"));

        let (first, notes) = block_on(load_settings(&engine, Some(&config)));
        assert_eq!((first.theme, first.auto_update), (Theme::Light, true));
        assert!(notes[0].contains("settings.json.imported"), "{notes:?}");
        assert!(config.join("settings.json.imported").is_file());

        let (again, notes) = block_on(load_settings(&engine, Some(&config)));
        assert_eq!(again, first);
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn a_database_that_cannot_be_used_gives_the_defaults_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.sqlite"), b"definitely not a database file here").unwrap();
        let (settings, notes) = block_on(load_settings(&engine_in(dir.path()), None));
        assert_eq!(settings, Settings::default());
        assert!(notes[0].starts_with("using default settings"), "{notes:?}");
    }

    #[test]
    fn revisions_only_go_up() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_in(dir.path());
        let first = state.next_revision();
        let second = state.next_revision();
        assert_eq!(first, 1);
        assert!(second > first);
    }

    #[test]
    fn hooks_are_shared_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_in(dir.path());
        assert!(!state.work().busy());
        let job = mailsave_core::ids::JobId::new_random();
        let stop = mailsave_core::backup::StopSignal::new();
        state
            .runner()
            .started(job, mailsave_core::jobs::JobState::Running, stop);
        assert!(state.work().busy(), "the updater sees the jobs this window runs");
        state.runner().ended(job);
        assert!(!state.work().busy());
        state.locks().release_before_install();
    }
}
