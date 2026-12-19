//! The credential store contract, run against every implementation.
//!
//! The session-only store always runs. The operating system's store runs
//! only when asked for, because it needs a real, unlocked keyring and writes
//! to it (ADR 0003 has the commands, including a headless Linux keyring):
//!
//! ```text
//! cargo test -p mailsave-core --test credentials_store -- --ignored
//! ```
//!
//! The opt-in tests use fresh random account IDs, so they cannot touch a
//! real MailSave account's entry, and delete what they create.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mailsave_core::credentials::{
    CredentialError, CredentialStore, OsCredentialStore, Secret, SecretKind, SessionCredentialStore,
};
use mailsave_core::ids::AccountId;

/// What every [`CredentialStore`] must do.
fn contract(store: &dyn CredentialStore) {
    let account = AccountId::new_random();
    let other = AccountId::new_random();
    for kind in SecretKind::ALL {
        // Nothing saved yet.
        assert_eq!(store.get(account, kind).unwrap(), None);
        assert!(!store.delete(account, kind).unwrap());

        // Set and get back exactly, including non-ASCII and spaces.
        let first = Secret::new(format!("first {} pässwörd ✓", kind.as_str()));
        store.set(account, kind, &first).unwrap();
        assert_eq!(store.get(account, kind).unwrap().as_ref(), Some(&first));

        // Set again replaces.
        let second = Secret::new(format!("second {}", kind.as_str()));
        store.set(account, kind, &second).unwrap();
        assert_eq!(store.get(account, kind).unwrap(), Some(second));
    }
    // Kinds and accounts are separate entries.
    assert_eq!(
        store.get(account, SecretKind::Password).unwrap().unwrap().expose(),
        "second password"
    );
    assert_eq!(
        store
            .get(account, SecretKind::OAuthRefreshToken)
            .unwrap()
            .unwrap()
            .expose(),
        "second oauth-refresh-token"
    );
    assert_eq!(store.get(other, SecretKind::Password).unwrap(), None);

    // A long token (a Microsoft refresh token is typically 1 to 2 KB).
    let long = Secret::new("t".repeat(2000));
    store.set(account, SecretKind::OAuthRefreshToken, &long).unwrap();
    assert_eq!(store.get(account, SecretKind::OAuthRefreshToken).unwrap(), Some(long));

    // Delete removes one entry and reports that it existed.
    assert!(store.delete(account, SecretKind::Password).unwrap());
    assert_eq!(store.get(account, SecretKind::Password).unwrap(), None);
    assert!(!store.delete(account, SecretKind::Password).unwrap());
    assert!(store.get(account, SecretKind::OAuthRefreshToken).unwrap().is_some());
    assert!(store.delete(account, SecretKind::OAuthRefreshToken).unwrap());
}

#[test]
fn the_session_store_meets_the_contract() {
    contract(&SessionCredentialStore::new());
}

#[test]
fn the_session_store_forgets_everything_when_dropped() {
    let id = AccountId::new_random();
    let store = SessionCredentialStore::new();
    store
        .set(id, SecretKind::Password, &Secret::new("p".to_owned()))
        .unwrap();
    drop(store);
    // A new store, as after a restart, knows nothing (AC-5).
    assert_eq!(
        SessionCredentialStore::new().get(id, SecretKind::Password).unwrap(),
        None
    );
}

/// Runs without a keyring too: on a machine with no usable store the
/// answer must be the typed "unavailable" error that lets the app offer
/// session-only storage (A13), never a panic or a hang. Only reads.
#[test]
fn the_os_store_answers_or_says_it_is_unavailable() {
    let store = OsCredentialStore::new();
    match store.get(AccountId::new_random(), SecretKind::Password) {
        Ok(None) => {}
        Ok(Some(_)) => panic!("a random account cannot have a saved secret"),
        Err(error) => {
            assert!(matches!(error, CredentialError::Unavailable { .. }), "{error:?}");
            assert!(error.offers_session_only());
            assert!(error.to_string().contains("for this session only"));
        }
    }
}

#[test]
#[ignore = "needs a real, unlocked OS credential store; see docs/adr/0003-credential-storage.md"]
fn the_os_store_meets_the_contract() {
    contract(&OsCredentialStore::new());
}

#[test]
#[ignore = "needs a real, unlocked OS credential store; see docs/adr/0003-credential-storage.md"]
fn the_os_store_keeps_secrets_across_instances() {
    // A new instance stands in for a restart of the app.
    let id = AccountId::new_random();
    let secret = Secret::new("canary-across-restart".to_owned());
    OsCredentialStore::new().set(id, SecretKind::Password, &secret).unwrap();
    let reopened = OsCredentialStore::new();
    assert_eq!(reopened.get(id, SecretKind::Password).unwrap(), Some(secret));
    assert!(reopened.delete(id, SecretKind::Password).unwrap());
}
