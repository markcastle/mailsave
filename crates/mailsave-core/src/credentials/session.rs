//! Secrets kept for this session only (specification AC-5).
//!
//! Some people do not want a password saved anywhere, and some machines have
//! no working credential store. For both, MailSave keeps the secret in this
//! process's memory and asks for it again after a restart. Nothing here ever
//! touches a file: the only state is a map behind a mutex, and every value in
//! it is a [`Secret`], which is wiped from memory when it is dropped.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{CredentialError, CredentialStore, Secret, SecretKind};
use crate::ids::AccountId;

/// An in-memory credential store that is never persisted.
///
/// Create one per process and share it. Dropping it wipes every secret it held.
#[derive(Debug, Default)]
pub struct SessionCredentialStore {
    secrets: Mutex<HashMap<(AccountId, SecretKind), Secret>>,
}

impl SessionCredentialStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets every secret of one account. Used when an account is removed.
    pub fn forget_account(&self, account: AccountId) {
        self.map().retain(|(id, _), _| *id != account);
    }

    fn map(&self) -> MutexGuard<'_, HashMap<(AccountId, SecretKind), Secret>> {
        // A panic while the lock was held cannot leave the map half-updated:
        // every operation is a single insert, remove or lookup. So a
        // poisoned lock is still safe to use.
        self.secrets.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl CredentialStore for SessionCredentialStore {
    /// Never fails.
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<Secret>, CredentialError> {
        Ok(self.map().get(&(account, kind)).cloned())
    }

    /// Never fails.
    fn set(&self, account: AccountId, kind: SecretKind, secret: &Secret) -> Result<(), CredentialError> {
        self.map().insert((account, kind), secret.clone());
        Ok(())
    }

    /// Never fails.
    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<bool, CredentialError> {
        Ok(self.map().remove(&(account, kind)).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forget_account_leaves_other_accounts_alone() {
        let store = SessionCredentialStore::new();
        let (a, b) = (AccountId::new_random(), AccountId::new_random());
        let secret = Secret::new("s".to_owned());
        store.set(a, SecretKind::Password, &secret).unwrap();
        store.set(a, SecretKind::OAuthRefreshToken, &secret).unwrap();
        store.set(b, SecretKind::Password, &secret).unwrap();
        store.forget_account(a);
        assert_eq!(store.get(a, SecretKind::Password).unwrap(), None);
        assert_eq!(store.get(a, SecretKind::OAuthRefreshToken).unwrap(), None);
        assert_eq!(store.get(b, SecretKind::Password).unwrap(), Some(secret));
        assert!(!format!("{store:?}").contains("\"s\""));
    }

    #[test]
    fn a_poisoned_lock_is_still_usable() {
        let store = std::sync::Arc::new(SessionCredentialStore::new());
        let clone = store.clone();
        let _ = std::thread::spawn(move || {
            let _guard = clone.secrets.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(store.secrets.is_poisoned());
        let id = AccountId::new_random();
        store
            .set(id, SecretKind::Password, &Secret::new("x".to_owned()))
            .unwrap();
        assert!(store.get(id, SecretKind::Password).unwrap().is_some());
    }
}
