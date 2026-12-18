//! Putting the new program in place of the running one.
//!
//! The swap is behind the [`Swap`] trait so the command line's update flow
//! can be tested without replacing the test program itself.
//! [`RunningProgram`] is the real one: it writes the new program to a
//! private temporary file and has `self-replace` move it over the running
//! executable in one step, so an interruption leaves the old copy or the
//! new one, never half of each. On Windows, where a running program cannot
//! be overwritten, `self-replace` moves the old one aside first.

use crate::error::UpdateError;
use std::io::Write;
use std::path::Path;

/// Replaces the installed program with new bytes.
pub trait Swap {
    /// Puts `program` in place of the running program.
    ///
    /// # Errors
    ///
    /// [`UpdateError::Install`] when it cannot be put in place. The old
    /// program is then still there and still works.
    fn swap_in(&self, program: &[u8]) -> Result<(), UpdateError>;
}

/// The program that is running now.
#[derive(Debug, Default, Clone, Copy)]
pub struct RunningProgram;

impl Swap for RunningProgram {
    fn swap_in(&self, program: &[u8]) -> Result<(), UpdateError> {
        let staged = stage(&std::env::temp_dir(), program)?;
        // The staged file is removed when `staged` is dropped, whether or
        // not the swap worked.
        self_replace::self_replace(staged.path()).map_err(|e| UpdateError::Install(e.to_string()))
    }
}

/// Writes `program` to a new, uniquely named file in `folder` that only this
/// user can read, marked as runnable. Made with "create new", so another
/// user cannot have planted a file or a link at that name first.
///
/// # Errors
///
/// [`UpdateError::Install`] when the file cannot be made or written.
pub fn stage(folder: &Path, program: &[u8]) -> Result<tempfile::NamedTempFile, UpdateError> {
    let fail = |e: std::io::Error| UpdateError::Install(e.to_string());
    let mut staged = tempfile::Builder::new()
        .prefix("mailsave-update-")
        .tempfile_in(folder)
        .map_err(fail)?;
    staged.write_all(program).map_err(fail)?;
    staged.flush().map_err(fail)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(staged.path(), std::fs::Permissions::from_mode(0o700)).map_err(fail)?;
    }
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_program_is_staged_privately_and_whole() {
        let dir = tempfile::tempdir().unwrap();
        let staged = stage(dir.path(), b"new program").unwrap();
        assert_eq!(std::fs::read(staged.path()).unwrap(), b"new program");
        assert!(
            staged
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("mailsave-update-")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(staged.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "runnable, and only by this user");
        }
        let path = staged.path().to_path_buf();
        drop(staged);
        assert!(!path.exists(), "the staged copy is tidied away");
    }

    #[test]
    fn a_folder_that_cannot_be_written_to_is_an_install_problem() {
        let err = stage(Path::new("/definitely/not/a/folder"), b"x").unwrap_err();
        assert!(matches!(err, UpdateError::Install(_)));
        assert!(
            err.to_string().starts_with("Couldn't replace the installed copy"),
            "{err}"
        );
    }
}
