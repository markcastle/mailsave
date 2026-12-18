//! The few file operations whose behaviour differs between operating systems.
//!
//! Everything platform-specific about durability is kept in this one small
//! file so it can be reviewed, and tested on each platform, in one place.
//!
//! What each platform guarantees, and what it does not:
//!
//! | Operation | Linux and macOS | Windows |
//! |---|---|---|
//! | [`sync_dir`] | Opens the directory and calls `fsync`, so a new or renamed entry survives power loss. On macOS `fsync` does not force the drive's own cache (that needs `F_FULLFSYNC`, which the standard library uses for files but not directories). | A directory cannot be opened for syncing through the standard library. This is a no-op; NTFS journals metadata itself. |
//! | [`publish_no_overwrite`] | `link(2)` then `unlink`: atomic, and fails if the target exists. | `CreateHardLinkW`: the same guarantee on NTFS. |
//! | Fallback when hard links are not supported (FAT, exFAT, some network shares) | Check that the target is absent, then `rename`. Atomic, but the check and the rename are two steps. | The same, with `MoveFileExW`. |
//! | [`create_private_dir`], [`create_new_file`] | Mode `0700` and `0600`: owner only. | Permissions are inherited from the parent directory. |
//!
//! The two-step fallback is safe in practice because an archive has a single
//! writer (the lock in [`super::lock`]) and because objects are named by the
//! hash of their content: if two writers did race, both would be publishing
//! identical bytes.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

/// What [`publish_no_overwrite`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Published {
    /// The temporary file now exists under the final name.
    Created,
    /// The final name was already taken. Nothing was changed and the
    /// temporary file is still there.
    AlreadyExists,
}

/// Makes a directory entry (a new or renamed file) durable.
///
/// See the module table for what this does per platform.
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Creates one directory that only its owner can enter, where the operating
/// system has such a notion (specification SE-4).
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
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

/// Creates a new file for writing and fails if the name is taken. The file
/// is readable and writable by its owner only, where that can be expressed.
pub(crate) fn create_new_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Gives a finished temporary file its final name without ever replacing an
/// existing file.
///
/// The caller must have synced `temp` already and must sync the directory of
/// `dest` afterwards. Both paths must be on the same volume.
pub(crate) fn publish_no_overwrite(temp: &Path, dest: &Path) -> io::Result<Published> {
    match fs::hard_link(temp, dest) {
        Ok(()) => {
            // The data now has its final name. A temporary name that cannot
            // be removed is clutter in `.tmp`, not a reason to fail the write.
            let _ = fs::remove_file(temp);
            Ok(Published::Created)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(Published::AlreadyExists),
        // Any other failure most likely means the file system has no hard
        // links. If it was a real I/O problem the rename below fails too.
        Err(_) => publish_by_rename(temp, dest),
    }
}

/// The fallback for file systems without hard links. See the module docs for
/// why the gap between the check and the rename is acceptable.
pub(crate) fn publish_by_rename(temp: &Path, dest: &Path) -> io::Result<Published> {
    match fs::symlink_metadata(dest) {
        Ok(_) => Ok(Published::AlreadyExists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::rename(temp, dest)?;
            Ok(Published::Created)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_creates_then_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let (temp, dest) = (dir.path().join("a.part"), dir.path().join("final"));
        fs::write(&temp, b"first").unwrap();
        assert_eq!(publish_no_overwrite(&temp, &dest).unwrap(), Published::Created);
        assert!(!temp.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"first");

        fs::write(&temp, b"second").unwrap();
        assert_eq!(publish_no_overwrite(&temp, &dest).unwrap(), Published::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(), b"first");
        assert!(temp.exists());
        sync_dir(dir.path()).unwrap();
    }

    #[test]
    fn rename_fallback_has_the_same_contract() {
        let dir = tempfile::tempdir().unwrap();
        let (temp, dest) = (dir.path().join("a.part"), dir.path().join("final"));
        fs::write(&temp, b"first").unwrap();
        assert_eq!(publish_by_rename(&temp, &dest).unwrap(), Published::Created);
        assert!(!temp.exists());

        fs::write(&temp, b"second").unwrap();
        assert_eq!(publish_by_rename(&temp, &dest).unwrap(), Published::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(), b"first");
        assert!(temp.exists());
    }

    #[test]
    fn publish_reports_a_missing_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let result = publish_no_overwrite(&dir.path().join("missing"), &dir.path().join("final"));
        assert!(result.is_err());
        // A parent that is a file makes the existence check itself fail.
        let file = dir.path().join("file");
        fs::write(&file, b"x").unwrap();
        assert!(publish_by_rename(&dir.path().join("missing"), &file.join("child")).is_err());
    }

    #[test]
    fn create_new_file_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        create_new_file(&path).unwrap();
        assert_eq!(create_new_file(&path).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    }

    #[cfg(unix)]
    #[test]
    fn new_directories_and_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("private");
        create_private_dir(&private).unwrap();
        assert_eq!(fs::metadata(&private).unwrap().permissions().mode() & 0o777, 0o700);
        let file = private.join("f");
        create_new_file(&file).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
