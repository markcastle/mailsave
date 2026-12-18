//! The two things xtask touches outside itself: the project's files, and
//! the programs it runs (`git` and `cargo`).
//!
//! Each sits behind a small trait so the release logic is tested with an
//! in-memory project and a scripted git, and the real implementations here
//! stay thin enough to check with one real repository in a temporary
//! folder.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Why a file or a program let xtask down.
#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    /// A file the command needs is not there.
    #[error("There is no {0} here. Run this from inside the MailSave repository.")]
    Missing(String),
    /// Reading or writing a file failed.
    #[error("Couldn't {action} {path}: {source}")]
    File {
        /// `read` or `write`.
        action: &'static str,
        /// The file, as given.
        path: String,
        /// What the operating system said.
        source: std::io::Error,
    },
    /// A program could not be started, or it ran and failed.
    #[error("`{command}` failed: {message}")]
    Tool {
        /// The command line, for the person to try themselves.
        command: String,
        /// What it printed on standard error, or why it did not start.
        message: String,
    },
}

/// The project's files, by path relative to its root (`CHANGELOG.md`,
/// `src-tauri/tauri.conf.json`).
pub trait Files {
    /// The file's text, or `None` when there is no such file.
    ///
    /// # Errors
    ///
    /// [`ProjectError::File`] when it exists but cannot be read.
    fn read(&self, path: &str) -> Result<Option<String>, ProjectError>;

    /// Replaces the file's text.
    ///
    /// # Errors
    ///
    /// [`ProjectError::File`] when it cannot be written.
    fn write(&self, path: &str, text: &str) -> Result<(), ProjectError>;

    /// The file's text, which must be there.
    ///
    /// # Errors
    ///
    /// [`ProjectError::Missing`] when it is not there, and
    /// [`ProjectError::File`] when it cannot be read.
    fn require(&self, path: &str) -> Result<String, ProjectError> {
        self.read(path)?.ok_or_else(|| ProjectError::Missing(path.to_string()))
    }
}

/// The programs xtask drives, run in the project's root.
pub trait Tools {
    /// Runs `git` with `args` and returns what it printed.
    ///
    /// # Errors
    ///
    /// [`ProjectError::Tool`] when git is missing or reports a failure.
    fn git(&self, args: &[&str]) -> Result<String, ProjectError>;

    /// Runs `cargo` with `args` and returns what it printed.
    ///
    /// # Errors
    ///
    /// [`ProjectError::Tool`] when cargo is missing or reports a failure.
    fn cargo(&self, args: &[&str]) -> Result<String, ProjectError>;
}

/// The project on disk, rooted at a folder.
#[derive(Debug, Clone)]
pub struct Disk {
    root: PathBuf,
}

impl Disk {
    /// The project whose root is `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl Files for Disk {
    fn read(&self, path: &str) -> Result<Option<String>, ProjectError> {
        match std::fs::read_to_string(self.root.join(path)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(ProjectError::File {
                action: "read",
                path: path.to_string(),
                source,
            }),
        }
    }

    fn write(&self, path: &str, text: &str) -> Result<(), ProjectError> {
        std::fs::write(self.root.join(path), text).map_err(|source| ProjectError::File {
            action: "write",
            path: path.to_string(),
            source,
        })
    }
}

impl Tools for Disk {
    fn git(&self, args: &[&str]) -> Result<String, ProjectError> {
        run(&self.root, "git", args)
    }

    fn cargo(&self, args: &[&str]) -> Result<String, ProjectError> {
        // The cargo that is running xtask, when there is one, so the same
        // toolchain updates the lock file.
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        run(&self.root, &cargo, args)
    }
}

fn run(root: &Path, program: &str, args: &[&str]) -> Result<String, ProjectError> {
    let command = format!("{program} {}", args.join(" "));
    let out = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| ProjectError::Tool {
            command: command.clone(),
            message: e.to_string(),
        })?;
    if !out.status.success() {
        return Err(ProjectError::Tool {
            command,
            message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_read_written_and_missed_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::new(dir.path());
        assert_eq!(disk.read("CHANGELOG.md").unwrap(), None);
        let missing = disk.require("CHANGELOG.md").unwrap_err();
        assert_eq!(
            missing.to_string(),
            "There is no CHANGELOG.md here. Run this from inside the MailSave repository."
        );

        disk.write("CHANGELOG.md", "# Changelog\n").unwrap();
        assert_eq!(disk.require("CHANGELOG.md").unwrap(), "# Changelog\n");

        // A folder is not a file: reading it fails, and says so.
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        assert!(matches!(
            disk.read("folder"),
            Err(ProjectError::File { action: "read", .. })
        ));
        let err = disk.write("no/such/folder/file", "x").unwrap_err();
        assert!(
            err.to_string().starts_with("Couldn't write no/such/folder/file"),
            "{err}"
        );
    }

    #[test]
    fn programs_report_what_went_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::new(dir.path());
        assert!(disk.git(&["--version"]).unwrap().starts_with("git version"));
        assert!(disk.cargo(&["--version"]).unwrap().starts_with("cargo"));
        let err = disk.git(&["no-such-git-command"]).unwrap_err().to_string();
        assert!(err.starts_with("`git no-such-git-command` failed"), "{err}");
        let err = run(dir.path(), "/definitely/not/a/program", &[]).unwrap_err();
        assert!(matches!(err, ProjectError::Tool { .. }));
    }
}
