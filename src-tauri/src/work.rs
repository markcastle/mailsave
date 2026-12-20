//! What the updater needs to know about work in progress.
//!
//! An update closes and replaces the app, so it must never cut a job short
//! (UP-5), and it must give back any locks first, because the Windows
//! installer ends the process without the normal exit path (UP-6).
//!
//! The shell's [`crate::runner::Runner`] implements both: it knows which
//! backups this window runs, asks them to pause at their next safe
//! boundary, and waits for their threads, which hold the application lock
//! and the archive writer lock, to give them back.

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
