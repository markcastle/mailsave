//! Everything that can go wrong with the application database.
//!
//! The person reading these messages usually cannot see the database, so
//! each one says what happened in terms of their accounts and settings, and
//! what they can do. Two promises are repeated where they matter, because
//! they are what makes a frightening message safe to read: a database that
//! cannot be opened was not changed or replaced (DB-5), and a newer one was
//! left exactly as it was (RP-7).

use std::io;
use std::path::{Path, PathBuf};

/// A failed application database operation.
#[derive(Debug, thiserror::Error)]
pub enum PersistenceError {
    /// The operating system refused a file operation.
    #[error(
        "could not {action} {path}: {source}. Check that the disk has free space and that you may write to this folder"
    )]
    Io {
        /// What was being attempted, as a verb phrase.
        action: &'static str,
        /// The file or directory involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// The platform has no per-user data folder MailSave could use.
    #[error(
        "this system does not say where programs may keep their data (no home or app-data folder was found); \
         choose a folder for MailSave's data explicitly"
    )]
    NoDataDirectory,
    /// The file exists but is damaged, or is not a database at all (DB-5).
    #[error(
        "MailSave's database at {path} cannot be opened: {reason}. It has not been changed or replaced. \
         If a copy named like {path_display}.before-upgrade-* is next to it, close MailSave and put that copy \
         in its place; otherwise move the file aside to start with no saved accounts"
    , path_display = .path.display())]
    Unreadable {
        /// The database file.
        path: PathBuf,
        /// What SQLite reported.
        reason: String,
    },
    /// The file is a SQLite database, but not one MailSave made.
    #[error(
        "{path} is a database, but not MailSave's. It has not been changed. Move it elsewhere, or choose another \
         folder for MailSave's data"
    )]
    NotOurs {
        /// The database file.
        path: PathBuf,
    },
    /// A newer MailSave changed the database in a way this version cannot
    /// use (RP-7).
    #[error(
        "MailSave's database was upgraded by a newer version of MailSave (layout {found}; this version understands \
         up to layout {supported}). Install the newer version again. The database has not been changed"
    )]
    NewerSchema {
        /// The major layout version in the file.
        found: u32,
        /// The newest major layout version this build understands.
        supported: u32,
    },
    /// The database lacks a table or column this build relies on.
    #[error(
        "MailSave's database is missing part of its layout ({reason}). It has not been changed. It may have been \
         edited by another program; restore the copy made before the last upgrade if there is one"
    )]
    SchemaInvalid {
        /// The first missing piece found.
        reason: String,
    },
    /// SQLite failed while doing something.
    #[error("MailSave's database could not {action}: {source}")]
    Sqlite {
        /// What was being attempted, as a verb phrase.
        action: &'static str,
        /// The underlying error.
        #[source]
        source: rusqlite::Error,
    },
    /// Another MailSave window or command holds the application lock (DB-4, CLI-3).
    #[error(
        "another MailSave window or command is already running jobs. Let it finish or close it, then try again \
         (lock file {path})"
    )]
    Locked {
        /// The lock file.
        path: PathBuf,
    },
    /// No saved account has this ID.
    #[error("no saved account has the ID {id}; it may have been removed in another window")]
    AccountNotFound {
        /// The ID that was asked for.
        id: String,
    },
    /// An account with this ID is already saved.
    #[error("an account with the ID {id} is already saved")]
    AccountExists {
        /// The duplicate ID.
        id: String,
    },
    /// A saved account fails validation when it is read back. It is
    /// reported, never dropped or repaired.
    #[error("the saved account \"{name}\" ({id}) cannot be used: {reason}. It was not changed; edit or remove it")]
    InvalidAccountRow {
        /// The account's ID as stored.
        id: String,
        /// The account's display name as stored, for the message.
        name: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A change to a saved account was refused by the account rules.
    #[error(transparent)]
    Account(#[from] crate::accounts::AccountError),
    /// A change to a saved account's security profile was refused.
    #[error(transparent)]
    Profile(#[from] crate::security::ProfileError),
    /// A saved setting has a value this build cannot read.
    #[error("the saved setting {key} has a value MailSave cannot read ({reason}); set it again to replace it")]
    InvalidSetting {
        /// The setting's key.
        key: String,
        /// What is wrong with it.
        reason: String,
    },
}

/// Builds the closure that wraps an I/O error with what was being done.
pub(crate) fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> PersistenceError {
    let path = path.to_path_buf();
    move |source| PersistenceError::Io { action, path, source }
}

/// Builds the closure that wraps a SQLite error with what was being done.
pub(crate) fn sqlite_error(action: &'static str) -> impl FnOnce(rusqlite::Error) -> PersistenceError {
    move |source| PersistenceError::Sqlite { action, source }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_promise_nothing_was_changed() {
        let unreadable = PersistenceError::Unreadable {
            path: PathBuf::from("/data/app.sqlite"),
            reason: "file is not a database".to_owned(),
        };
        let text = unreadable.to_string();
        assert!(text.contains("has not been changed or replaced"), "{text}");
        assert!(text.contains("/data/app.sqlite.before-upgrade-*"), "{text}");
        let newer = PersistenceError::NewerSchema { found: 2, supported: 1 }.to_string();
        assert!(newer.contains("has not been changed"), "{newer}");
        let row = PersistenceError::InvalidAccountRow {
            id: "x".to_owned(),
            name: "Family".to_owned(),
            reason: "bad host".to_owned(),
        };
        assert!(row.to_string().contains("\"Family\""));
    }
}
