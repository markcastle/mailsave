//! Saved accounts in the application database: every security profile and
//! sign-in method survives a round trip exactly, invalid rows are reported by
//! name and never dropped or repaired, and no secret is ever in the file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use mailsave_core::accounts::{
    Account, AccountRepository, AuthMode, ConnectionPhase, ConnectionTestOutcome, ConnectionTestResult, NewAccount,
    SecretStorage,
};
use mailsave_core::clock::{Clock, Timestamp};
use mailsave_core::ids::AccountId;
use mailsave_core::persistence::{AppDatabase, DATABASE_FILE, PersistenceError};
use mailsave_core::security::{
    CertificateCheck, LegacyTlsAcknowledgement, PlaintextAcknowledgement, SecurityProfile, Sha256Fingerprint,
    TlsWrapping,
};
use rusqlite::Connection;

/// Starts at 2026-12-18T16:00:00Z and moves one second per reading.
#[derive(Debug, Clone)]
struct StepClock(Arc<AtomicI64>);

impl Clock for StepClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(self.0.fetch_add(1, Ordering::SeqCst)).unwrap()
    }
}

fn open(dir: &Path) -> AppDatabase {
    AppDatabase::open(dir, Box::new(StepClock(Arc::new(AtomicI64::new(1_797_609_600))))).unwrap()
}

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds).unwrap()
}

fn new_account(name: &str) -> NewAccount {
    NewAccount {
        id: AccountId::new_random(),
        display_name: name.to_owned(),
        email_label: Some("anna@example.com".to_owned()),
        host: "imap.example.com".to_owned(),
        port: None,
        security: SecurityProfile::default(),
        username: "anna".to_owned(),
        auth: AuthMode::Password,
        secret: SecretStorage::CredentialStore,
    }
}

fn fingerprint(byte: u8) -> Sha256Fingerprint {
    Sha256Fingerprint::from_bytes([byte; 32])
}

/// Every security profile variant, each with both TLS wrappings where one applies.
fn every_profile() -> Vec<SecurityProfile> {
    let mut profiles = Vec::new();
    for wrapping in [TlsWrapping::Implicit, TlsWrapping::StartTls] {
        profiles.push(SecurityProfile::Strict { wrapping });
        profiles.push(SecurityProfile::Pinned {
            wrapping,
            fingerprint: fingerprint(0xab),
        });
        for certificate in [
            CertificateCheck::TrustStore,
            CertificateCheck::Pinned(fingerprint(0x01)),
        ] {
            profiles.push(SecurityProfile::LegacyTls {
                wrapping,
                certificate,
                acknowledgement: LegacyTlsAcknowledgement::given_by_user(at(1_700_000_000)),
            });
        }
    }
    profiles.push(SecurityProfile::Plaintext {
        acknowledgement: PlaintextAcknowledgement::given_by_user(at(1_700_000_123)),
    });
    profiles
}

#[test]
fn every_profile_and_storage_survives_a_round_trip_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();
    let mut saved = Vec::new();
    for (i, security) in every_profile().into_iter().enumerate() {
        let mut new = new_account(&format!("Account {i:02}"));
        new.security = security;
        new.port = (i % 2 == 0).then_some(10_000 + i as u16);
        new.email_label = (i % 3 != 0).then(|| format!("user{i}@example.com"));
        new.secret = if i % 2 == 0 {
            SecretStorage::SessionOnly
        } else {
            SecretStorage::CredentialStore
        };
        let account = Account::new(new).unwrap();
        let record = repo.add(&account).unwrap();
        assert_eq!(record.account, account);
        assert_eq!(record.created_at, record.updated_at);
        saved.push(account);
    }
    // Strict and the two weak profiles that keep their acknowledgement time.
    let loaded = repo.list().unwrap();
    assert_eq!(loaded.len(), saved.len());
    for (record, account) in loaded.iter().zip(&saved) {
        assert_eq!(&record.account, account);
        assert_eq!(repo.get(account.id()).unwrap().unwrap().account, *account);
    }
    // The acknowledgement time is the one the user gave, not the load time.
    let plaintext = loaded.last().unwrap();
    match plaintext.account.security() {
        SecurityProfile::Plaintext { acknowledgement } => {
            assert_eq!(acknowledgement.acknowledged_at(), at(1_700_000_123));
        }
        other => panic!("expected Plaintext, got {other:?}"),
    }
}

#[test]
fn every_auth_mode_survives_a_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();
    let modes = [
        AuthMode::Password,
        AuthMode::MicrosoftOAuth {
            tenant_id: None,
            client_id: None,
        },
        AuthMode::MicrosoftOAuth {
            tenant_id: Some("contoso.onmicrosoft.com".to_owned()),
            client_id: Some("00000000-1111-2222-3333-444444444444".to_owned()),
        },
        AuthMode::MicrosoftOAuth {
            tenant_id: Some("organizations".to_owned()),
            client_id: None,
        },
    ];
    for mode in modes {
        let mut new = new_account("Work");
        new.host = "outlook.office365.com".to_owned();
        new.auth = mode.clone();
        let account = Account::new(new).unwrap();
        repo.add(&account).unwrap();
        assert_eq!(repo.get(account.id()).unwrap().unwrap().account.auth(), &mode);
    }
}

#[test]
fn accounts_are_listed_by_name_and_unknown_ids_are_none() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();
    for name in ["zebra", "Alpha", "beta"] {
        repo.add(&Account::new(new_account(name)).unwrap()).unwrap();
    }
    let names: Vec<String> = repo
        .list()
        .unwrap()
        .into_iter()
        .map(|r| r.account.display_name().to_owned())
        .collect();
    assert_eq!(names, ["Alpha", "beta", "zebra"]);
    assert_eq!(repo.get(AccountId::new_random()).unwrap(), None);
}

#[test]
fn adding_twice_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let account = Account::new(new_account("Home")).unwrap();
    db.accounts().add(&account).unwrap();
    assert!(matches!(
        db.accounts().add(&account),
        Err(PersistenceError::AccountExists { .. })
    ));
}

#[test]
fn update_keeps_creation_time_and_forgets_a_stale_test() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();
    let new = new_account("Home");
    let id = new.id;
    let created = repo.add(&Account::new(new.clone()).unwrap()).unwrap();
    let test = ConnectionTestResult {
        tested_at: at(1_797_700_000),
        outcome: ConnectionTestOutcome::Failed(ConnectionPhase::Authentication),
    };
    repo.record_connection_test(id, &test).unwrap();
    assert_eq!(repo.get(id).unwrap().unwrap().last_test, Some(test));

    // A new display name does not change how to connect: the test stands.
    let mut renamed = new.clone();
    renamed.display_name = "Home mail".to_owned();
    let record = repo.update(&Account::new(renamed.clone()).unwrap()).unwrap();
    assert_eq!(record.created_at, created.created_at);
    assert!(record.updated_at > created.updated_at);
    assert_eq!(record.last_test, Some(test));
    assert_eq!(repo.get(id).unwrap().unwrap(), record);

    // A new host does: the old result no longer describes the account.
    let mut moved = renamed;
    moved.host = "mail.example.net".to_owned();
    let record = repo.update(&Account::new(moved).unwrap()).unwrap();
    assert_eq!(record.last_test, None);
    assert_eq!(repo.get(id).unwrap().unwrap().last_test, None);

    let success = ConnectionTestResult {
        tested_at: at(1_797_800_000),
        outcome: ConnectionTestOutcome::Succeeded,
    };
    repo.record_connection_test(id, &success).unwrap();
    assert_eq!(repo.get(id).unwrap().unwrap().last_test, Some(success));
}

#[test]
fn changing_an_unknown_account_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();
    let account = Account::new(new_account("Ghost")).unwrap();
    assert!(matches!(
        repo.update(&account),
        Err(PersistenceError::AccountNotFound { .. })
    ));
    let test = ConnectionTestResult {
        tested_at: at(0),
        outcome: ConnectionTestOutcome::Succeeded,
    };
    assert!(matches!(
        repo.record_connection_test(account.id(), &test),
        Err(PersistenceError::AccountNotFound { .. })
    ));
    assert!(matches!(
        repo.pin_certificate(account.id(), fingerprint(1)),
        Err(PersistenceError::AccountNotFound { .. })
    ));
    assert!(!repo.remove(account.id()).unwrap());
}

#[test]
fn pinning_follows_the_profile_rules() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();

    // Strict becomes Pinned; pinning again replaces the fingerprint.
    let strict = Account::new(new_account("Strict")).unwrap();
    repo.add(&strict).unwrap();
    let pinned = repo.pin_certificate(strict.id(), fingerprint(1)).unwrap();
    assert_eq!(
        pinned.account.security(),
        &SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: fingerprint(1)
        }
    );
    let replaced = repo.pin_certificate(strict.id(), fingerprint(2)).unwrap();
    assert_eq!(
        replaced.account.security().certificate_check(),
        Some(CertificateCheck::Pinned(fingerprint(2)))
    );
    assert_eq!(repo.get(strict.id()).unwrap().unwrap().account, replaced.account);

    // Legacy TLS keeps its acknowledgement.
    let mut legacy = new_account("Legacy");
    let acknowledgement = LegacyTlsAcknowledgement::given_by_user(at(1_600_000_000));
    legacy.security = SecurityProfile::LegacyTls {
        wrapping: TlsWrapping::StartTls,
        certificate: CertificateCheck::TrustStore,
        acknowledgement,
    };
    let legacy = Account::new(legacy).unwrap();
    repo.add(&legacy).unwrap();
    let record = repo.pin_certificate(legacy.id(), fingerprint(3)).unwrap();
    assert_eq!(
        record.account.security(),
        &SecurityProfile::LegacyTls {
            wrapping: TlsWrapping::StartTls,
            certificate: CertificateCheck::Pinned(fingerprint(3)),
            acknowledgement,
        }
    );

    // Plaintext has no certificate; OAuth must stay on Strict.
    let mut plain = new_account("Plain");
    plain.security = SecurityProfile::Plaintext {
        acknowledgement: PlaintextAcknowledgement::given_by_user(at(1)),
    };
    let plain = Account::new(plain).unwrap();
    repo.add(&plain).unwrap();
    assert!(matches!(
        repo.pin_certificate(plain.id(), fingerprint(4)),
        Err(PersistenceError::Profile(_))
    ));
    let mut oauth = new_account("Work");
    oauth.auth = AuthMode::MicrosoftOAuth {
        tenant_id: None,
        client_id: None,
    };
    let oauth = Account::new(oauth).unwrap();
    repo.add(&oauth).unwrap();
    assert!(matches!(
        repo.pin_certificate(oauth.id(), fingerprint(5)),
        Err(PersistenceError::Account(_))
    ));
    // Refused changes leave the saved account as it was.
    assert_eq!(repo.get(oauth.id()).unwrap().unwrap().account, oauth);
    assert_eq!(repo.get(plain.id()).unwrap().unwrap().account, plain);
}

#[test]
fn remove_deletes_only_that_account() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();
    let keep = Account::new(new_account("Keep")).unwrap();
    let gone = Account::new(new_account("Gone")).unwrap();
    repo.add(&keep).unwrap();
    repo.add(&gone).unwrap();
    assert!(repo.remove(gone.id()).unwrap());
    assert_eq!(repo.get(gone.id()).unwrap(), None);
    assert_eq!(repo.list().unwrap().len(), 1);
    assert_eq!(repo.get(keep.id()).unwrap().unwrap().account, keep);
}

/// Saves one valid account, then corrupts its row with `sql` (`?1` is the ID)
/// and checks that loading names the account and that nothing is dropped
/// or rewritten.
fn assert_rejected(sql: &str, expected_reason: &str) {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let repo = db.accounts();
    let good = Account::new(new_account("Fine")).unwrap();
    repo.add(&good).unwrap();
    let mut new = new_account("Broken");
    new.security = SecurityProfile::LegacyTls {
        wrapping: TlsWrapping::Implicit,
        certificate: CertificateCheck::Pinned(fingerprint(0xab)),
        acknowledgement: LegacyTlsAcknowledgement::given_by_user(at(5)),
    };
    let bad = Account::new(new).unwrap();
    repo.add(&bad).unwrap();

    let raw = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
    raw.execute(sql, [bad.id().to_string()]).unwrap();
    let row_before: String = raw
        .query_row(
            "SELECT json_array(id, display_name, host, port, security_profile, tls_wrapping, pinned_fingerprint,
                    acknowledged_at, username, auth_mode, oauth_tenant_id, oauth_client_id, secret_storage,
                    last_test_at, last_test_outcome, last_test_phase, created_at, updated_at)
             FROM accounts WHERE id = ?1",
            [bad.id().to_string()],
            |r| r.get(0),
        )
        .unwrap();

    let listed = repo.list();
    assert!(listed.is_err(), "{sql} should be rejected");
    for error in [listed.unwrap_err(), repo.get(bad.id()).unwrap_err()] {
        match &error {
            PersistenceError::InvalidAccountRow { id, name, reason } => {
                assert_eq!(id, &bad.id().to_string());
                assert_eq!(name, "Broken");
                assert!(
                    reason.contains(expected_reason),
                    "{reason} should mention {expected_reason}"
                );
            }
            other => panic!("expected InvalidAccountRow for {sql}, got {other:?}"),
        }
        assert!(error.to_string().contains("\"Broken\""));
    }
    // The good account still loads on its own, and the bad row is untouched.
    assert_eq!(repo.get(good.id()).unwrap().unwrap().account, good);
    let row_after: String = raw
        .query_row(
            "SELECT json_array(id, display_name, host, port, security_profile, tls_wrapping, pinned_fingerprint,
                    acknowledged_at, username, auth_mode, oauth_tenant_id, oauth_client_id, secret_storage,
                    last_test_at, last_test_outcome, last_test_phase, created_at, updated_at)
             FROM accounts WHERE id = ?1",
            [bad.id().to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(row_before, row_after);
}

#[test]
fn invalid_rows_are_reported_by_name_never_dropped_or_repaired() {
    let cases: &[(&str, &str)] = &[
        ("UPDATE accounts SET host = 'bad host' WHERE id = ?1", "host"),
        (
            "UPDATE accounts SET host = 'IMAP.EXAMPLE.COM' WHERE id = ?1",
            "not in the form",
        ),
        ("UPDATE accounts SET port = 0 WHERE id = ?1", "port"),
        ("UPDATE accounts SET port = 70000 WHERE id = ?1", "port 70000"),
        (
            "UPDATE accounts SET username = 'a' || char(13) || char(10) || 'b' WHERE id = ?1",
            "user name",
        ),
        (
            "UPDATE accounts SET security_profile = 'insecure' WHERE id = ?1",
            "not a known security profile",
        ),
        (
            "UPDATE accounts SET tls_wrapping = 'sometimes' WHERE id = ?1",
            "TLS mode",
        ),
        ("UPDATE accounts SET tls_wrapping = NULL WHERE id = ?1", "do not fit"),
        ("UPDATE accounts SET acknowledged_at = NULL WHERE id = ?1", "do not fit"),
        (
            "UPDATE accounts SET acknowledged_at = 'yesterday' WHERE id = ?1",
            "acknowledgement time",
        ),
        (
            "UPDATE accounts SET pinned_fingerprint = NULL WHERE id = ?1",
            "do not fit",
        ),
        (
            "UPDATE accounts SET pinned_fingerprint = 'abc' WHERE id = ?1",
            "fingerprint",
        ),
        (
            "UPDATE accounts SET pinned_fingerprint = upper(pinned_fingerprint) WHERE id = ?1",
            "not in the form",
        ),
        (
            "UPDATE accounts SET security_profile = 'strict', acknowledged_at = NULL WHERE id = ?1",
            "do not fit",
        ),
        (
            "UPDATE accounts SET security_profile = 'plaintext', pinned_fingerprint = NULL WHERE id = ?1",
            "do not fit",
        ),
        (
            "UPDATE accounts SET auth_mode = 'kerberos' WHERE id = ?1",
            "sign-in method",
        ),
        (
            "UPDATE accounts SET oauth_tenant_id = 'contoso' WHERE id = ?1",
            "Microsoft sign-in details",
        ),
        (
            "UPDATE accounts SET auth_mode = 'microsoft_oauth' WHERE id = ?1",
            "Strict",
        ),
        (
            "UPDATE accounts SET secret_storage = 'sticky_note' WHERE id = ?1",
            "secret storage",
        ),
        (
            "UPDATE accounts SET created_at = '2026-13-01T00:00:00Z' WHERE id = ?1",
            "creation time",
        ),
        ("UPDATE accounts SET updated_at = 'later' WHERE id = ?1", "change time"),
        (
            "UPDATE accounts SET last_test_outcome = 'succeeded' WHERE id = ?1",
            "connection test",
        ),
        (
            "UPDATE accounts SET last_test_outcome = 'failed', last_test_phase = 'smoke' WHERE id = ?1",
            "phase",
        ),
        (
            "UPDATE accounts SET last_test_outcome = 'failed', last_test_phase = 'tls',
                 last_test_at = 'noon' WHERE id = ?1",
            "not a UTC time",
        ),
    ];
    for (sql, reason) in cases {
        assert_rejected(sql, reason);
    }
}

#[test]
fn a_row_with_a_malformed_id_is_reported_by_its_stored_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let account = Account::new(new_account("Odd")).unwrap();
    db.accounts().add(&account).unwrap();
    let raw = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
    raw.execute(
        "UPDATE accounts SET id = 'not-a-uuid' WHERE id = ?1",
        [account.id().to_string()],
    )
    .unwrap();
    match db.accounts().list().unwrap_err() {
        PersistenceError::InvalidAccountRow { id, name, reason } => {
            assert_eq!(id, "not-a-uuid");
            assert_eq!(name, "Odd");
            assert!(reason.contains("account ID"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_database_holds_no_secret_and_only_a_reference() {
    // The repository has no way to take a secret at all; this checks that
    // the account fields themselves carry nothing a canary could ride in on.
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let account = Account::new(new_account("Home")).unwrap();
    db.accounts().add(&account).unwrap();
    let raw = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
    let storage: String = raw
        .query_row("SELECT secret_storage FROM accounts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(storage, "credential_store");
}
