//! The single-writer lock (specification AF-7).
//!
//! Only one process may write to an archive at a time. A writer takes an
//! exclusive operating-system lock on `writer.lock` in the archive root and
//! holds it for as long as the archive is open. The lock belongs to the open
//! file handle, so it is released when the archive is closed and also when
//! the process dies for any reason: a crash never leaves a stale lock that
//! someone has to delete by hand.
//!
//! The file itself is never deleted. Removing lock files is a classic race
//! (two processes can each hold a lock on a different file of the same
//! name), and an empty leftover file costs nothing.
//!
//! Platform notes:
//!
//! - Linux and macOS use `flock`, which is advisory: it only stops other
//!   programs that also ask for the lock, which every writer here does.
//! - Windows uses `LockFileEx`, which is mandatory. While the archive is open
//!   other programs cannot read `writer.lock`, so copying the directory with
//!   Explorer reports that one file as in use. That is a useful warning: the
//!   archive should be closed before it is copied.
//! - On network shares, lock behaviour depends on the server. Archives on
//!   network shares are untested (AF-8).

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

use super::error::{ArchiveError, io_error};
use super::layout::{EntryKind, Layout, inspect_as};

/// An exclusive hold on an archive. Dropping it releases the lock.
#[derive(Debug)]
pub(crate) struct WriterLock {
    // Held only for its lock; closing the handle unlocks.
    _file: File,
}

impl WriterLock {
    /// Takes the lock without waiting.
    ///
    /// # Errors
    ///
    /// - [`ArchiveError::Locked`] if another process (or another handle in
    ///   this process) holds it.
    /// - [`ArchiveError::UnsafePath`] if `writer.lock` is a link or a directory.
    /// - [`ArchiveError::Io`] if the file cannot be created or locked.
    pub(crate) fn acquire(layout: &Layout) -> Result<Self, ArchiveError> {
        let path = layout.lock();
        inspect_as(&path, EntryKind::File)?;
        let file = open_lock_file(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(ArchiveError::Locked {
                path: layout.root().to_path_buf(),
            }),
            Err(TryLockError::Error(error)) => Err(io_error("lock", &path)(error)),
        }
    }
}

fn open_lock_file(path: &Path) -> Result<File, ArchiveError> {
    // `truncate(false)`: the file has no content to preserve, but a lock file
    // must never be emptied by a second opener while the first holds it.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(io_error("open", path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_holder_is_refused_until_the_first_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        let first = WriterLock::acquire(&layout).unwrap();
        assert!(matches!(WriterLock::acquire(&layout), Err(ArchiveError::Locked { .. })));
        drop(first);
        // The file stays; the lock is free again.
        assert!(layout.lock().exists());
        WriterLock::acquire(&layout).unwrap();
    }

    #[test]
    fn a_directory_in_place_of_the_lock_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("writer.lock")).unwrap();
        assert!(matches!(
            WriterLock::acquire(&Layout::new(dir.path())),
            Err(ArchiveError::UnsafePath { .. })
        ));
    }

    #[test]
    fn a_missing_archive_directory_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(&dir.path().join("missing"));
        assert!(matches!(WriterLock::acquire(&layout), Err(ArchiveError::Io { .. })));
    }
}
