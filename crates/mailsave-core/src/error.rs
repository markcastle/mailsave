//! The crate-wide error type.
//!
//! Each module owns a `thiserror` enum that describes its own failures in
//! detail ([`crate::archive::ArchiveError`], [`crate::accounts::AccountError`]
//! and so on). Code inside a module returns that specific type. [`Error`]
//! exists for callers such as the CLI and the desktop shell that drive several
//! modules and want a single type to propagate with `?`.
//!
//! Every message is written for the person using the app: it says what
//! happened and, where there is something they can do, what that is.

use crate::accounts::{AccountError, AccountServiceError};
use crate::archive::ArchiveError;
use crate::clock::TimeError;
use crate::credentials::CredentialError;
use crate::ids::IdError;
use crate::persistence::PersistenceError;
use crate::security::ProfileError;

/// Any failure from this crate, grouped by the module it came from.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An identifier was malformed. See [`IdError`].
    #[error(transparent)]
    Id(#[from] IdError),
    /// A timestamp was malformed or out of range. See [`TimeError`].
    #[error(transparent)]
    Time(#[from] TimeError),
    /// A security profile rule was broken. See [`ProfileError`].
    #[error(transparent)]
    Profile(#[from] ProfileError),
    /// An account failed validation. See [`AccountError`].
    #[error(transparent)]
    Account(#[from] AccountError),
    /// An archive operation failed. See [`ArchiveError`].
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    /// A connection could not be secured as its profile asks. See [`crate::tls::TlsError`].
    #[error(transparent)]
    Tls(#[from] crate::tls::TlsError),
    /// The application database failed. See [`PersistenceError`].
    #[error(transparent)]
    Persistence(#[from] PersistenceError),
    /// A credential store failed. See [`CredentialError`].
    #[error(transparent)]
    Credential(#[from] CredentialError),
    /// An account use case failed. See [`AccountServiceError`].
    #[error(transparent)]
    AccountService(#[from] AccountServiceError),
    /// Talking to a mail server failed. See [`crate::imap::ImapError`].
    #[error(transparent)]
    Imap(#[from] crate::imap::ImapError),
    /// A connection stopped at one of its phases. See
    /// [`crate::connection::ConnectionFailure`].
    #[error(transparent)]
    Connection(#[from] crate::connection::ConnectionFailure),
}

impl From<crate::connection::ConnectionError> for Error {
    fn from(error: crate::connection::ConnectionError) -> Self {
        match error {
            crate::connection::ConnectionError::Account(error) => Self::AccountService(error),
            crate::connection::ConnectionError::Failed(failure) => Self::Connection(failure),
        }
    }
}

/// Shorthand for results that use the crate-wide [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_errors_convert_and_keep_their_message() {
        let id_error = crate::ids::LocalUid::new(0).unwrap_err();
        let message = id_error.to_string();
        let wrapped: Error = id_error.into();
        assert_eq!(wrapped.to_string(), message);

        let time: Error = crate::clock::Timestamp::parse_rfc3339("nope").unwrap_err().into();
        assert!(matches!(time, Error::Time(_)));
        let profile: Error = crate::security::Sha256Fingerprint::parse("xyz").unwrap_err().into();
        assert!(matches!(profile, Error::Profile(_)));
        let account: Error = crate::accounts::Host::parse("").unwrap_err().into();
        assert!(matches!(account, Error::Account(_)));
        let archive: Error = ArchiveError::NoActiveRun.into();
        assert!(matches!(archive, Error::Archive(_)));
        let persistence: Error = PersistenceError::NoDataDirectory.into();
        assert!(matches!(persistence, Error::Persistence(_)));
        let credential: Error = CredentialError::Unavailable { detail: "x".to_owned() }.into();
        assert!(matches!(credential, Error::Credential(_)));
        let service: Error = AccountServiceError::JobsRunning {
            name: "a".to_owned(),
            count: 1,
        }
        .into();
        assert!(matches!(service, Error::AccountService(_)));
    }
}
