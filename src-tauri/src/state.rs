//! What the shell keeps while it runs, shared by every command.
//!
//! One [`AppState`] is created at start and handed to Tauri. It owns the
//! current settings and their file, the work and lock hooks the updater
//! consults, and the revision counter every event carries.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::error::{AppError, ErrorCode};
use crate::settings::{Settings, SettingsChange, SettingsFile};
use crate::work::{HeldLocks, Work};

/// Settings together with the file they are saved to, behind one lock so a
/// change and its save happen as one step.
struct Stored {
    settings: Settings,
    file: SettingsFile,
}

/// State shared by every command.
pub struct AppState {
    stored: Mutex<Stored>,
    work: Arc<dyn Work>,
    locks: Arc<dyn HeldLocks>,
    revision: AtomicU64,
}

impl AppState {
    /// Builds the state from opened settings and the work and lock hooks.
    pub fn new(settings: Settings, file: SettingsFile, work: Arc<dyn Work>, locks: Arc<dyn HeldLocks>) -> Self {
        Self {
            stored: Mutex::new(Stored { settings, file }),
            work,
            locks,
            revision: AtomicU64::new(0),
        }
    }

    fn stored(&self) -> MutexGuard<'_, Stored> {
        // Settings are plain values, so a panic elsewhere while holding the
        // lock cannot leave them half-changed. Carry on with what is there.
        self.stored.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy of the current settings.
    pub fn settings(&self) -> Settings {
        self.stored().settings
    }

    /// Applies `change`, saves, and returns the new settings.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::SettingsNotSaved`] if the file cannot be written. The
    /// settings in memory are left as they were, so what the window shows
    /// always matches what is on disk.
    pub fn change_settings(&self, change: SettingsChange) -> Result<Settings, AppError> {
        let mut stored = self.stored();
        let next = stored.settings.with(change);
        stored.file.save(&next).map_err(|error| {
            AppError::new(
                ErrorCode::SettingsNotSaved,
                format!("MailSave could not save your settings: {error}."),
            )
        })?;
        stored.settings = next;
        Ok(next)
    }

    /// The job hook the updater asks "is anything running?".
    pub fn work(&self) -> Arc<dyn Work> {
        Arc::clone(&self.work)
    }

    /// The lock hook the updater calls before installing.
    pub fn locks(&self) -> Arc<dyn HeldLocks> {
        Arc::clone(&self.locks)
    }

    /// The next event revision. Strictly increasing for the life of the
    /// process, starting at 1.
    pub fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::Relaxed) + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Theme;
    use crate::work::NoJobsYet;

    fn state_in(dir: &std::path::Path) -> AppState {
        let opened = SettingsFile::open(dir);
        AppState::new(opened.settings, opened.file, Arc::new(NoJobsYet), Arc::new(NoJobsYet))
    }

    #[test]
    fn a_change_is_saved_and_returned() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_in(dir.path());
        let next = state
            .change_settings(SettingsChange {
                theme: Some(Theme::Dark),
                ..SettingsChange::default()
            })
            .unwrap();
        assert_eq!(next.theme, Theme::Dark);
        assert_eq!(state.settings().theme, Theme::Dark);
        assert_eq!(SettingsFile::open(dir.path()).settings.theme, Theme::Dark);
    }

    #[test]
    fn a_change_that_cannot_be_saved_leaves_settings_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocked");
        std::fs::write(&blocker, "").unwrap();
        let state = state_in(&blocker.join("inner"));
        let error = state
            .change_settings(SettingsChange {
                auto_update: Some(true),
                ..SettingsChange::default()
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::SettingsNotSaved);
        assert!(error.retryable);
        assert!(!state.settings().auto_update);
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
        state.locks().release_before_install();
    }
}
