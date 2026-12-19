//! The boundary between the account use cases and wherever accounts are kept.
//!
//! [`AccountRepository`] is one of the few traits in the crate (AR-3): the
//! use cases in [`super::AccountService`] depend on it, and
//! [`crate::persistence::SqliteAccountRepository`] implements it on the
//! application database. Tests of the use cases can run against the real
//! SQLite implementation on a temporary folder; the trait exists so that the
//! use cases do not depend on SQL, not to allow a second production store.
//!
//! Every method takes and returns validated [`Account`] values, so an
//! invalid account can be neither saved nor loaded. No method takes a secret.

use super::{Account, AccountRecord, ConnectionTestResult};
use crate::ids::AccountId;
use crate::persistence::PersistenceError;
use crate::security::Sha256Fingerprint;

/// Saved accounts.
pub trait AccountRepository {
    /// Saves a new account.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::AccountExists`] if the ID is taken, or a storage error.
    fn add(&self, account: &Account) -> Result<AccountRecord, PersistenceError>;

    /// Reads one account, or `None` if no account has this ID.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::InvalidAccountRow`] if the saved account fails
    /// validation, or a storage error.
    fn get(&self, id: AccountId) -> Result<Option<AccountRecord>, PersistenceError>;

    /// Reads every account, ordered by display name.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::InvalidAccountRow`] naming the first saved account
    /// that fails validation; no account is skipped silently.
    fn list(&self) -> Result<Vec<AccountRecord>, PersistenceError>;

    /// Replaces an account's settings, keeping its creation time.
    ///
    /// The last connection test is forgotten when anything that affects
    /// connecting changes (host, port, security profile, user name, sign-in
    /// method), because it no longer describes the account.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::AccountNotFound`], or a storage error.
    fn update(&self, account: &Account) -> Result<AccountRecord, PersistenceError>;

    /// Deletes an account. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// A storage error.
    fn remove(&self, id: AccountId) -> Result<bool, PersistenceError>;

    /// Remembers the outcome of a connection test.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::AccountNotFound`], or a storage error.
    fn record_connection_test(&self, id: AccountId, result: &ConnectionTestResult) -> Result<(), PersistenceError>;

    /// Pins a certificate the user has accepted (SEC-4), replacing any
    /// earlier pin, in one transaction.
    ///
    /// Strict becomes Pinned; Pinned and Legacy TLS keep everything else
    /// (see [`crate::security::SecurityProfile::with_pinned_certificate`]).
    ///
    /// # Errors
    ///
    /// - [`PersistenceError::AccountNotFound`].
    /// - [`PersistenceError::Profile`] on a Plaintext account, which has no
    ///   certificate.
    /// - [`PersistenceError::Account`] on a Microsoft 365 account, which
    ///   must stay on Strict.
    fn pin_certificate(&self, id: AccountId, fingerprint: Sha256Fingerprint)
    -> Result<AccountRecord, PersistenceError>;
}
