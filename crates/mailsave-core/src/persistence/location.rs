//! Where the application database lives, and owner-only file creation.
//!
//! The caller (desktop shell or CLI) decides the folder and passes it in.
//! [`default_data_dir`] is the answer both of them should use, so that the
//! desktop app and the `mailsave` command share one database and one lock
//! (DB-4, CLI-3):
//!
//! | Platform | Folder |
//! |---|---|
//! | Windows | `%LOCALAPPDATA%\MailSave` (not the roaming folder: job state belongs to one machine) |
//! | macOS | `~/Library/Application Support/MailSave` |
//! | Linux | `$XDG_DATA_HOME/MailSave`, usually `~/.local/share/MailSave` |
//!
//! The folder name is [`crate::PRODUCT_NAME`] (specification N-1).
//!
//! Inside it, MailSave creates the folder and its files readable by their
//! owner only where the operating system can say so (SE-4): mode `0700`
//! for the folder and `0600` for files on Linux and macOS. On Windows,
//! `%LOCALAPPDATA%` is already private to the user and new files inherit that.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::error::{PersistenceError, io_error};

/// The database file's name inside the data folder.
pub const DATABASE_FILE: &str = "app.sqlite";
/// The application lock file's name inside the data folder.
pub const LOCK_FILE: &str = "app.lock";

/// The folder MailSave keeps its database in on this platform. See the
/// module documentation for the table.
///
/// # Errors
///
/// [`PersistenceError::NoDataDirectory`] when the platform reports no
/// per-user data folder (for example no home directory is set).
pub fn default_data_dir() -> Result<PathBuf, PersistenceError> {
    dirs::data_local_dir()
        .map(|base| base.join(crate::PRODUCT_NAME))
        .ok_or(PersistenceError::NoDataDirectory)
}

/// Creates `dir` (and any missing parents) if needed. The last component, if
/// created here, is owner-only. An existing folder is left as it is: it may
/// be one the person chose and arranged themselves.
pub(crate) fn ensure_private_dir(dir: &Path) -> Result<(), PersistenceError> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(io_error("create the folder", parent))?;
    }
    match create_private_dir(dir) {
        Ok(()) => Ok(()),
        // Another process created it between the check and now.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        Err(error) => Err(io_error("create the folder", dir)(error)),
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

/// Creates a new, empty, owner-only file. Fails if anything is already there,
/// so it can never truncate or replace an existing file.
pub(crate) fn create_private_file(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_folder_is_named_after_the_product() {
        // A test machine always has a home directory.
        let dir = default_data_dir().unwrap();
        assert_eq!(dir.file_name().unwrap(), "MailSave");
    }

    #[test]
    fn private_file_creation_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, b"keep").unwrap();
        assert_eq!(
            create_private_file(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&path).unwrap(), b"keep");
    }

    #[test]
    fn folder_creation_reports_a_file_in_the_way() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"").unwrap();
        assert!(matches!(
            ensure_private_dir(&file.join("below")),
            Err(PersistenceError::Io { .. })
        ));
        assert!(matches!(ensure_private_dir(&file), Err(PersistenceError::Io { .. })));
        ensure_private_dir(&dir.path().join("a").join("b")).unwrap();
        ensure_private_dir(&dir.path().join("a").join("b")).unwrap();
    }
}
