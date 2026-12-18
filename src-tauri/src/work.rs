//! What the updater needs to know about work in progress.
//!
//! An update closes and replaces the app, so it must never cut a job short
//! (UP-5), and it must give back any locks first, because the Windows
//! installer ends the process without the normal exit path (UP-6).
//!
//! There are no jobs yet: the job runner arrives in milestone M2. Until then
//! the shell runs with [`NoJobsYet`], which is honestly never busy and holds
//! no locks. When the job runner lands it implements these two traits and is
//! passed to [`crate::state::AppState::new`] instead; nothing in the update
//! code changes.

use std::time::Duration;

/// Whether a job is running, and a way to bring it to a safe stop.
pub trait Work: Send + Sync {
    /// True while any job is running or about to write.
    fn busy(&self) -> bool;

    /// Asks the running job to pause at its next safe boundary (every open
    /// APPEND intent journalled first, spec 9.5) and waits up to `timeout`.
    /// Returns true once nothing is running.
    fn pause_at_safe_boundary(&self, timeout: Duration) -> bool;
}

/// Locks the app holds that must be released before an installer runs.
pub trait HeldLocks: Send + Sync {
    /// Releases the archive writer lock, the application lock and database
    /// handles. Called just before the installer starts. Must not fail: a
    /// lock that cannot be released cleanly is left for the OS to drop when
    /// the process ends.
    fn release_before_install(&self);
}

/// The stand-in used until the job runner exists: nothing runs, nothing is
/// locked. This is not a fake, it is the truth for this build.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoJobsYet;

impl Work for NoJobsYet {
    fn busy(&self) -> bool {
        false
    }

    fn pause_at_safe_boundary(&self, _timeout: Duration) -> bool {
        true
    }
}

impl HeldLocks for NoJobsYet {
    fn release_before_install(&self) {
        log::info!("no locks held, nothing to release before installing");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_no_job_runner_nothing_is_ever_busy() {
        let work = NoJobsYet;
        assert!(!work.busy());
        assert!(work.pause_at_safe_boundary(Duration::ZERO));
        work.release_before_install();
    }
}
