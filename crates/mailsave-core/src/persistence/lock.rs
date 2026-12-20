//! The application lock: one process runs jobs at a time (DB-4, CLI-3).
//!
//! The desktop app and the `mailsave` command share one database. Either may
//! read it at any time (to list accounts, say), but only the process holding
//! [`AppLock`] may run jobs. The lock is an exclusive operating-system lock
//! on `app.lock` next to the database, taken the same way as an archive's
//! writer lock:
//!
//! - It belongs to the open file handle, so it is released when the
//!   [`AppLock`] is dropped and also when the process dies for any reason.
//!   A crash never leaves a stale lock to delete by hand.
//! - The file is never deleted. Deleting lock files races (two processes can
//!   each lock a different file of the same name), and an empty leftover
//!   file costs nothing.
//! - Linux and macOS use `flock`, Windows `LockFileEx`. Both conflict between
//!   two handles in the same process too, which is what the tests rely on.
//!
//! The lock does not guard the database itself: SQLite does that. A second
//! process can open the database and read while the lock is held.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use super::error::{PersistenceError, io_error};
use super::location::{LOCK_FILE, ensure_private_dir};

/// An exclusive hold on the right to run jobs. Dropping it releases it.
#[derive(Debug)]
pub struct AppLock {
    path: PathBuf,
    // Held only for its lock; closing the handle unlocks.
    _file: File,
}

impl AppLock {
    /// Takes the lock in the data folder `dir` without waiting.
    ///
    /// Creates the folder (owner-only) and the lock file if needed.
    ///
    /// # Errors
    ///
    /// - [`PersistenceError::Locked`] if another process, or another handle
    ///   in this process, holds it.
    /// - [`PersistenceError::Io`] if the folder or file cannot be created or
    ///   locked (for example `app.lock` is a directory).
    pub fn try_acquire(dir: &Path) -> Result<Self, PersistenceError> {
        ensure_private_dir(dir)?;
        let path = dir.join(LOCK_FILE);
        let mut options = OpenOptions::new();
        // `truncate(false)`: a second opener must never empty the file
        // while the first holds it.
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(io_error("open the lock file", &path))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { path, _file: file }),
            Err(TryLockError::WouldBlock) => Err(PersistenceError::Locked { path }),
            Err(TryLockError::Error(error)) => Err(io_error("lock", &path)(error)),
        }
    }

    /// The lock file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}
