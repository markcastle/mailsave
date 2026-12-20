//! The operating system's credential store (specification SE-1).
//!
//! | Platform | Store | Crate |
//! |---|---|---|
//! | Windows | Credential Manager, generic credentials, `Local` persistence (not roamed to other machines) | `windows-native-keyring-store` |
//! | macOS | The login keychain | `apple-native-keyring-store` (`keychain` feature) |
//! | Linux and BSD | Secret Service over D-Bus (GNOME Keyring, KWallet, KeePassXC) | `zbus-secret-service-keyring-store`, pure Rust |
//!
//! All three are reached through `keyring-core`, the API of the keyring-rs
//! project, version 4. ADR 0003 records why these crates and what was
//! observed on Linux with no Secret Service, a locked one and a working one.
//!
//! # Naming
//!
//! Each secret is one entry with service [`crate::PRODUCT_NAME`] and user
//! `account/<account UUID>/<kind>`, for example
//! `account/123e4567-e89b-42d3-a456-426614174000/password`. The name holds
//! no email address or host, so the credential store's own list of entries
//! says nothing about whose mail this is.
//!
//! # Connecting lazily
//!
//! The store is not contacted until the first call, and a failed connection
//! is retried on the next call rather than remembered. A person who unlocks
//! their keyring, or starts the Secret Service, does not need to restart
//! MailSave. A connection that stops working mid-session is dropped and
//! reopened the same way.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keyring_core::{CredentialStore as Backend, Entry, Error as KeyringError};
use zeroize::Zeroize;

use super::{CredentialError, CredentialStore, Secret, SecretKind};
use crate::ids::AccountId;

/// The operating system's credential store.
///
/// Construction never fails and never blocks; see the module documentation.
pub struct OsCredentialStore {
    backend: Mutex<Option<Arc<Backend>>>,
}

impl std::fmt::Debug for OsCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OsCredentialStore").finish_non_exhaustive()
    }
}

impl Default for OsCredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

impl OsCredentialStore {
    /// A store for this platform. Nothing is contacted until first use.
    #[must_use]
    pub fn new() -> Self {
        Self {
            backend: Mutex::new(None),
        }
    }

    /// A store already connected to `backend`, for tests with keyring's mock.
    #[cfg(test)]
    fn with_backend(backend: Arc<Backend>) -> Self {
        Self {
            backend: Mutex::new(Some(backend)),
        }
    }

    fn slot(&self) -> MutexGuard<'_, Option<Arc<Backend>>> {
        // The slot only ever holds a finished connection or nothing, so a
        // poisoned lock is still consistent.
        self.backend.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `operation` on this secret's entry, connecting first if needed.
    fn with_entry<T>(
        &self,
        account: AccountId,
        kind: SecretKind,
        operation: impl FnOnce(&Entry) -> Result<T, KeyringError>,
    ) -> Result<T, CredentialError> {
        let backend = {
            let mut slot = self.slot();
            match slot.as_ref() {
                Some(backend) => backend.clone(),
                None => {
                    let backend = platform::connect().map_err(|error| map_error(error, kind))?;
                    *slot = Some(backend.clone());
                    backend
                }
            }
        };
        let result = platform::entry(&backend, &entry_user(account, kind)).and_then(|entry| operation(&entry));
        result.map_err(|error| {
            let mapped = map_error(error, kind);
            if matches!(mapped, CredentialError::Unavailable { .. }) {
                // Reconnect next time: the daemon may have restarted.
                *self.slot() = None;
            }
            mapped
        })
    }
}

impl CredentialStore for OsCredentialStore {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<Secret>, CredentialError> {
        let found = self.with_entry(account, kind, |entry| match entry.get_secret() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(error) => Err(error),
        })?;
        found.map(|bytes| secret_from_bytes(bytes, kind)).transpose()
    }

    fn set(&self, account: AccountId, kind: SecretKind, secret: &Secret) -> Result<(), CredentialError> {
        // Stored as UTF-8 bytes rather than with `set_password`, which on
        // Windows converts to UTF-16 and halves the space for a long token.
        self.with_entry(account, kind, |entry| entry.set_secret(secret.expose().as_bytes()))
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<bool, CredentialError> {
        self.with_entry(account, kind, |entry| match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(KeyringError::NoEntry) => Ok(false),
            Err(error) => Err(error),
        })
    }
}

/// The entry's user name: `account/<uuid>/<kind>`. See the module docs.
fn entry_user(account: AccountId, kind: SecretKind) -> String {
    format!("account/{account}/{}", kind.as_str())
}

/// Turns stored bytes into a [`Secret`] without leaving a copy behind.
fn secret_from_bytes(bytes: Vec<u8>, kind: SecretKind) -> Result<Secret, CredentialError> {
    match String::from_utf8(bytes) {
        Ok(text) => Ok(Secret::new(text)),
        Err(error) => {
            error.into_bytes().zeroize();
            Err(CredentialError::Unreadable {
                kind: kind.description(),
                detail: "it is not text".to_owned(),
            })
        }
    }
}

/// Maps a keyring error to ours. Two keyring variants carry the stored bytes
/// (`BadEncoding`, `BadDataFormat`); those bytes are wiped here and never
/// reach a message.
fn map_error(error: KeyringError, kind: SecretKind) -> CredentialError {
    let unreadable = |detail: &str| CredentialError::Unreadable {
        kind: kind.description(),
        detail: detail.to_owned(),
    };
    match error {
        KeyringError::NoStorageAccess(platform) | KeyringError::PlatformFailure(platform) => {
            CredentialError::Unavailable {
                detail: excerpt(&platform.to_string()),
            }
        }
        KeyringError::NoDefaultStore => CredentialError::Unavailable {
            detail: "no credential store is configured".to_owned(),
        },
        KeyringError::TooLong(_, limit) => CredentialError::TooLarge {
            kind: kind.description(),
            limit,
        },
        KeyringError::BadEncoding(mut bytes) => {
            bytes.zeroize();
            unreadable("it is not text")
        }
        KeyringError::BadDataFormat(mut bytes, _) => {
            bytes.zeroize();
            unreadable("it is not in the expected format")
        }
        KeyringError::Ambiguous(_) => unreadable("more than one saved entry matches this account"),
        KeyringError::NoEntry => unreadable("it has disappeared"),
        KeyringError::BadStoreFormat(detail) | KeyringError::NotSupportedByStore(detail) => {
            CredentialError::Unavailable {
                detail: excerpt(&detail),
            }
        }
        KeyringError::Invalid(parameter, reason) => CredentialError::Unavailable {
            detail: excerpt(&format!("the store rejected the {parameter}: {reason}")),
        },
        // `keyring_core::Error` is non-exhaustive. A variant added later is
        // most safely treated as "the store cannot be used".
        other => CredentialError::Unavailable {
            detail: excerpt(&other.to_string()),
        },
    }
}

/// Keeps platform messages to a readable length.
fn excerpt(text: &str) -> String {
    text.chars().take(300).collect()
}

/// The one place that differs per operating system.
mod platform {
    use std::sync::Arc;

    use keyring_core::{CredentialStore as Backend, Entry, Error as KeyringError};

    use crate::PRODUCT_NAME;

    /// Opens the platform's store.
    pub(super) fn connect() -> Result<Arc<Backend>, KeyringError> {
        #[cfg(target_os = "windows")]
        {
            let store: Arc<Backend> = windows_native_keyring_store::Store::new()?;
            Ok(store)
        }
        #[cfg(target_os = "macos")]
        {
            let store: Arc<Backend> = apple_native_keyring_store::keychain::Store::new()?;
            Ok(store)
        }
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
        {
            let store: Arc<Backend> = zbus_secret_service_keyring_store::Store::new()?;
            Ok(store)
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android")))
        )))]
        {
            Err(KeyringError::NoDefaultStore)
        }
    }

    /// The entry for one secret.
    pub(super) fn entry(backend: &Arc<Backend>, user: &str) -> Result<Entry, KeyringError> {
        #[cfg(target_os = "windows")]
        {
            // `Local`: kept on this machine only. The default, `Enterprise`,
            // copies the credential to every machine a roaming profile
            // signs in to.
            //
            // Only Credential Manager understands the modifier, so it is
            // only sent there. Any other store (the tests use an in-memory
            // one) refuses modifiers it does not know.
            if backend.as_any().is::<windows_native_keyring_store::Store>() {
                let modifiers = std::collections::HashMap::from([("persistence", "Local")]);
                Entry::new_in_store_with_modifiers(backend, PRODUCT_NAME, user, &modifiers)
            } else {
                Entry::new_in_store(backend, PRODUCT_NAME, user)
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Entry::new_in_store(backend, PRODUCT_NAME, user)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(text: &str) -> keyring_core::error::PlatformError {
        text.to_owned().into()
    }

    #[test]
    fn entry_names_hold_only_the_account_id_and_kind() {
        let id = AccountId::parse("123e4567-e89b-42d3-a456-426614174000").unwrap();
        assert_eq!(
            entry_user(id, SecretKind::Password),
            "account/123e4567-e89b-42d3-a456-426614174000/password"
        );
        assert_eq!(
            entry_user(id, SecretKind::OAuthRefreshToken),
            "account/123e4567-e89b-42d3-a456-426614174000/oauth-refresh-token"
        );
    }

    #[test]
    fn stored_bytes_never_reach_an_error() {
        let canary = b"canary-pass-7f3a".to_vec();
        let errors = [
            map_error(KeyringError::BadEncoding(canary.clone()), SecretKind::Password),
            map_error(
                KeyringError::BadDataFormat(canary.clone(), boxed("bad")),
                SecretKind::Password,
            ),
        ];
        for error in &errors {
            assert!(matches!(error, CredentialError::Unreadable { .. }));
            assert!(!format!("{error}{error:?}").contains("canary"));
        }
        let not_text = secret_from_bytes(vec![0xff, 0xfe, b'c', b'a'], SecretKind::Password).unwrap_err();
        assert!(matches!(not_text, CredentialError::Unreadable { .. }));
        assert_eq!(
            secret_from_bytes(b"ok".to_vec(), SecretKind::Password)
                .unwrap()
                .expose(),
            "ok"
        );
    }

    #[test]
    fn every_keyring_error_has_a_meaning() {
        let kind = SecretKind::OAuthRefreshToken;
        let unavailable = [
            KeyringError::NoStorageAccess(boxed("Prompt")),
            KeyringError::PlatformFailure(boxed("zbus error: Failed to connect")),
            KeyringError::NoDefaultStore,
            KeyringError::BadStoreFormat("broken".to_owned()),
            KeyringError::NotSupportedByStore("nope".to_owned()),
            KeyringError::Invalid("user".to_owned(), "too odd".to_owned()),
        ];
        for error in unavailable {
            let mapped = map_error(error, kind);
            assert!(mapped.offers_session_only(), "{mapped:?}");
            assert!(matches!(mapped, CredentialError::Unavailable { .. }));
        }
        assert_eq!(
            map_error(KeyringError::TooLong("secret".to_owned(), 2560), kind),
            CredentialError::TooLarge {
                kind: "Microsoft sign-in",
                limit: 2560
            }
        );
        for error in [KeyringError::Ambiguous(Vec::new()), KeyringError::NoEntry] {
            assert!(matches!(map_error(error, kind), CredentialError::Unreadable { .. }));
        }
        let long = map_error(KeyringError::PlatformFailure(boxed(&"x".repeat(5000))), kind);
        assert!(long.to_string().len() < 600);
    }

    fn mock_store() -> (OsCredentialStore, Arc<keyring_core::mock::Store>) {
        let mock = keyring_core::mock::Store::new().unwrap();
        (OsCredentialStore::with_backend(mock.clone()), mock)
    }

    fn mock_cred(mock: &Arc<keyring_core::mock::Store>, account: AccountId, kind: SecretKind) -> Entry {
        Entry::new_in_store(
            &(mock.clone() as Arc<Backend>),
            crate::PRODUCT_NAME,
            &entry_user(account, kind),
        )
        .unwrap()
    }

    #[test]
    fn round_trips_through_a_keyring_backend() {
        let (store, mock) = mock_store();
        let id = AccountId::new_random();
        assert_eq!(store.get(id, SecretKind::Password).unwrap(), None);
        assert!(!store.delete(id, SecretKind::Password).unwrap());
        store
            .set(id, SecretKind::Password, &Secret::new("pässword".to_owned()))
            .unwrap();
        assert_eq!(
            store.get(id, SecretKind::Password).unwrap().unwrap().expose(),
            "pässword"
        );
        // Stored under the product name, as UTF-8 bytes.
        assert_eq!(
            mock_cred(&mock, id, SecretKind::Password).get_secret().unwrap(),
            "pässword".as_bytes()
        );
        assert_eq!(store.get(id, SecretKind::OAuthRefreshToken).unwrap(), None);
        assert!(store.delete(id, SecretKind::Password).unwrap());
        assert_eq!(store.get(id, SecretKind::Password).unwrap(), None);
    }

    #[test]
    fn a_locked_store_is_unavailable_and_is_reconnected_next_time() {
        let (store, mock) = mock_store();
        let id = AccountId::new_random();
        let entry = mock_cred(&mock, id, SecretKind::Password);
        let cred: &keyring_core::mock::Cred = entry.as_any().downcast_ref().unwrap();
        cred.set_error(KeyringError::NoStorageAccess(boxed("Prompt")));
        let error = store.get(id, SecretKind::Password).unwrap_err();
        assert!(error.offers_session_only(), "{error:?}");
        assert!(store.slot().is_none(), "the failed connection is dropped");
    }

    #[test]
    fn other_failures_keep_the_connection() {
        let (store, mock) = mock_store();
        let id = AccountId::new_random();
        let entry = mock_cred(&mock, id, SecretKind::Password);
        let cred: &keyring_core::mock::Cred = entry.as_any().downcast_ref().unwrap();
        cred.set_error(KeyringError::TooLong("secret".to_owned(), 2560));
        let error = store
            .set(id, SecretKind::Password, &Secret::new("x".to_owned()))
            .unwrap_err();
        assert!(matches!(error, CredentialError::TooLarge { limit: 2560, .. }));
        assert!(store.slot().is_some());
        cred.set_error(KeyringError::BadEncoding(b"canary".to_vec()));
        let error = store.get(id, SecretKind::Password).unwrap_err();
        assert!(!format!("{error:?}").contains("canary"));
        cred.set_error(KeyringError::NoStorageAccess(boxed("Locked")));
        assert!(
            store
                .delete(id, SecretKind::Password)
                .unwrap_err()
                .offers_session_only()
        );
    }

    #[test]
    fn debug_shows_no_internals() {
        assert_eq!(
            format!("{:?}", OsCredentialStore::default()),
            "OsCredentialStore { .. }"
        );
    }
}
