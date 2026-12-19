//! Where account passwords and tokens are kept, and nowhere else.
//!
//! The application database stores accounts but never their secrets
//! (specification SE-2). A saved account only says *where* its secret lives
//! ([`crate::accounts::SecretStorage`]); the secret itself is in one of the
//! two places this module provides:
//!
//! | Store | Used for | Lifetime |
//! |---|---|---|
//! | [`OsCredentialStore`] | Accounts saved with [`SecretStorage::CredentialStore`](crate::accounts::SecretStorage::CredentialStore) | Windows Credential Manager, macOS Keychain or the Linux Secret Service keep it until it is deleted (SE-1) |
//! | [`SessionCredentialStore`] | Accounts saved with [`SecretStorage::SessionOnly`](crate::accounts::SecretStorage::SessionOnly), and for anyone whose operating system store is missing or locked | Memory of this process only; gone when MailSave exits (AC-5) |
//!
//! There is deliberately no third store. If the operating system cannot keep
//! a secret, MailSave keeps it for the session and asks again next time. It
//! never writes one to a file, however well hidden (SE-1).
//!
//! # Shape
//!
//! [`CredentialStore`] is the boundary trait (specification AR-3): get, set
//! and delete one secret, named by the account's ID and the [`SecretKind`].
//! Secrets travel as [`Secret`], which cannot be printed or serialised.
//! Every failure is a [`CredentialError`]; the one the user interface must
//! recognise is [`CredentialError::Unavailable`], which means "offer
//! session-only instead" (acceptance test A13).
//!
//! All calls are synchronous and may block: the Linux Secret Service can
//! show an unlock prompt and wait for the person to answer. Async callers run
//! them on a blocking thread, as they do for the archive.

mod os;
mod secret;
mod session;

pub use os::OsCredentialStore;
pub use secret::Secret;
pub use session::SessionCredentialStore;

use crate::ids::AccountId;

/// Which of an account's secrets is meant.
///
/// An account has at most one of each. A password account uses
/// [`SecretKind::Password`]; a Microsoft 365 account uses
/// [`SecretKind::OAuthRefreshToken`] (its short-lived access tokens are only
/// ever held in memory, specification MS-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    /// A password or app password.
    Password,
    /// A Microsoft 365 OAuth refresh token.
    OAuthRefreshToken,
}

impl SecretKind {
    /// Every kind, so that removing an account can clean up all of them.
    pub const ALL: [Self; 2] = [Self::Password, Self::OAuthRefreshToken];

    /// The stable name used inside credential store entry names.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OAuthRefreshToken => "oauth-refresh-token",
        }
    }

    /// The secret as the person would call it, for messages.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OAuthRefreshToken => "Microsoft sign-in",
        }
    }
}

/// Why a credential store could not do what was asked.
///
/// No variant carries secret material. Errors reported by the platform are
/// reduced to their description, and the few platform errors that would
/// include the stored bytes are mapped without them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    /// The operating system's credential store is missing, locked, or
    /// refused access. Offer to keep the secret for this session only.
    #[error(
        "the system credential store is not available ({detail}). Unlock it or start it and try again, \
         or keep the password for this session only and enter it again next time"
    )]
    Unavailable {
        /// What the platform reported, without any secret.
        detail: String,
    },
    /// The secret is larger than the store accepts (Windows Credential
    /// Manager holds at most 2560 bytes).
    #[error(
        "the {kind} is too long for the system credential store (at most {limit} bytes); \
         keep it for this session only instead"
    )]
    TooLarge {
        /// Which secret it was.
        kind: &'static str,
        /// The store's limit in bytes.
        limit: u32,
    },
    /// An entry exists but cannot be used: it is not text, is damaged, or
    /// several entries match. The stored value is not included.
    #[error(
        "the saved {kind} in the system credential store cannot be read ({detail}). \
         Enter it again to replace it"
    )]
    Unreadable {
        /// Which secret it was.
        kind: &'static str,
        /// What is wrong with it, without its contents.
        detail: String,
    },
}

impl CredentialError {
    /// True when the right response is to offer session-only storage: the
    /// store itself cannot be used just now, or cannot hold this secret.
    #[must_use]
    pub fn offers_session_only(&self) -> bool {
        matches!(self, Self::Unavailable { .. } | Self::TooLarge { .. })
    }
}

/// A place that keeps account secrets (specification AR-3).
///
/// Implementations must never write a secret to a file of their own, a log
/// or an error message. `set` replaces any existing secret of that kind.
pub trait CredentialStore: Send + Sync {
    /// Reads a secret, or `None` when none is saved.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Unavailable`] when the store cannot be reached or
    /// is locked; [`CredentialError::Unreadable`] when an entry exists but
    /// cannot be used.
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<Secret>, CredentialError>;

    /// Saves a secret, replacing any earlier one of the same kind.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Unavailable`] or [`CredentialError::TooLarge`];
    /// either way nothing was saved.
    fn set(&self, account: AccountId, kind: SecretKind, secret: &Secret) -> Result<(), CredentialError>;

    /// Deletes a secret. Returns whether one existed.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Unavailable`] when the store cannot be reached or
    /// is locked; the secret, if any, is still there.
    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<bool, CredentialError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_have_stable_names() {
        assert_eq!(SecretKind::Password.as_str(), "password");
        assert_eq!(SecretKind::OAuthRefreshToken.as_str(), "oauth-refresh-token");
        assert_eq!(SecretKind::Password.description(), "password");
        assert_eq!(SecretKind::OAuthRefreshToken.description(), "Microsoft sign-in");
        assert_eq!(SecretKind::ALL.len(), 2);
    }

    #[test]
    fn only_store_problems_offer_session_only() {
        let unavailable = CredentialError::Unavailable {
            detail: "locked".to_owned(),
        };
        assert!(unavailable.offers_session_only());
        assert!(unavailable.to_string().contains("for this session only"));
        let too_large = CredentialError::TooLarge {
            kind: "password",
            limit: 2560,
        };
        assert!(too_large.offers_session_only());
        assert!(too_large.to_string().contains("2560"));
        let unreadable = CredentialError::Unreadable {
            kind: "password",
            detail: "not text".to_owned(),
        };
        assert!(!unreadable.offers_session_only());
        assert!(unreadable.to_string().contains("Enter it again"));
    }
}
