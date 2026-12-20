//! The account use cases end to end: the real SQLite repository on a
//! temporary folder, the session store, and a stand-in for the operating
//! system's store that can be told to fail like a locked keyring.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use mailsave_core::accounts::{
    AccountError, AccountJobs, AccountService, AccountServiceError, AccountWarning, AuthMode, ConnectionPhase,
    ConnectionTestOutcome, ConnectionTestResult, EndpointCheck, JobUsage, NewAccount, NoJobs, SecretStorage,
};
use mailsave_core::clock::{SystemClock, Timestamp};
use mailsave_core::credentials::{CredentialError, CredentialStore, Secret, SecretKind, SessionCredentialStore};
use mailsave_core::ids::AccountId;
use mailsave_core::persistence::{AppDatabase, PersistenceError};
use mailsave_core::security::{PlaintextAcknowledgement, SecurityProfile, Sha256Fingerprint, TlsWrapping};

const CANARY: &str = "canary-Pa55w0rd-6b1f0c";

/// A stand-in for the operating system's store. It keeps secrets in
/// memory and can be switched to fail every call, as a locked keyring does.
#[derive(Default)]
struct FakeOsStore {
    inner: SessionCredentialStore,
    failing: Mutex<HashSet<&'static str>>,
}

impl FakeOsStore {
    fn fail(&self, operation: &'static str) {
        self.failing.lock().unwrap().insert(operation);
    }

    fn heal(&self) {
        self.failing.lock().unwrap().clear();
    }

    fn check(&self, operation: &'static str) -> Result<(), CredentialError> {
        if self.failing.lock().unwrap().contains(operation) {
            Err(CredentialError::Unavailable {
                detail: "SS error: prompt dismissed".to_owned(),
            })
        } else {
            Ok(())
        }
    }
}

impl CredentialStore for FakeOsStore {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<Secret>, CredentialError> {
        self.check("get")?;
        self.inner.get(account, kind)
    }
    fn set(&self, account: AccountId, kind: SecretKind, secret: &Secret) -> Result<(), CredentialError> {
        self.check("set")?;
        self.inner.set(account, kind, secret)
    }
    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<bool, CredentialError> {
        self.check("delete")?;
        self.inner.delete(account, kind)
    }
}

/// Jobs that use every account in a fixed way.
struct Jobs(JobUsage);

impl AccountJobs for Jobs {
    fn usage(&self, _account: AccountId) -> Result<JobUsage, PersistenceError> {
        Ok(self.0)
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    db: AppDatabase,
    os: FakeOsStore,
    session: SessionCredentialStore,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = AppDatabase::open(dir.path(), Box::new(SystemClock)).unwrap();
        Self {
            _dir: dir,
            db,
            os: FakeOsStore::default(),
            session: SessionCredentialStore::new(),
        }
    }

    fn with<T>(&self, jobs: &dyn AccountJobs, run: impl FnOnce(&AccountService<'_>) -> T) -> T {
        let accounts = self.db.accounts();
        let service = AccountService::new(&accounts, &self.os, &self.session, jobs);
        run(&service)
    }

    fn run<T>(&self, run: impl FnOnce(&AccountService<'_>) -> T) -> T {
        self.with(&NoJobs, run)
    }

    fn dir(&self) -> &Path {
        self._dir.path()
    }
}

fn new_account(name: &str, storage: SecretStorage) -> NewAccount {
    NewAccount {
        id: AccountId::new_random(),
        display_name: name.to_owned(),
        email_label: None,
        host: "imap.example.com".to_owned(),
        port: None,
        security: SecurityProfile::default(),
        username: "anna".to_owned(),
        auth: AuthMode::Password,
        secret: storage,
    }
}

fn oauth(mut new: NewAccount) -> NewAccount {
    new.host = "outlook.office365.com".to_owned();
    new.auth = AuthMode::MicrosoftOAuth {
        tenant_id: Some("contoso.onmicrosoft.com".to_owned()),
        client_id: None,
    };
    new
}

fn canary() -> Secret {
    Secret::new(CANARY.to_owned())
}

#[test]
fn create_stores_the_secret_where_the_account_says() {
    let f = Fixture::new();
    let stored = new_account("Stored", SecretStorage::CredentialStore);
    let session = new_account("Session", SecretStorage::SessionOnly);
    let (stored_id, session_id) = (stored.id, session.id);
    f.run(|s| {
        let saved = s.create(stored, Some(canary())).unwrap();
        assert!(saved.warnings.is_empty());
        assert_eq!(saved.account.secret_storage, "credential_store");
        s.create(session, Some(Secret::new("session pass".to_owned()))).unwrap();
        assert_eq!(s.secret_for_connection(stored_id).unwrap().expose(), CANARY);
        assert_eq!(s.secret_for_connection(session_id).unwrap().expose(), "session pass");
    });
    // Each secret is in its own place and only there.
    assert!(f.os.get(stored_id, SecretKind::Password).unwrap().is_some());
    assert!(f.session.get(stored_id, SecretKind::Password).unwrap().is_none());
    assert!(f.session.get(session_id, SecretKind::Password).unwrap().is_some());
    assert!(f.os.get(session_id, SecretKind::Password).unwrap().is_none());
}

#[test]
fn a_locked_store_saves_nothing_and_offers_session_only() {
    let f = Fixture::new();
    f.os.fail("set");
    let new = new_account("Home", SecretStorage::CredentialStore);
    let id = new.id;
    let error = f.run(|s| s.create(new.clone(), Some(canary())).unwrap_err());
    match &error {
        AccountServiceError::Credentials(error) => assert!(error.offers_session_only()),
        other => panic!("{other:?}"),
    }
    f.run(|s| assert!(s.list().unwrap().is_empty()));
    // The person takes the offer: the same account, session-only.
    let mut session = new;
    session.secret = SecretStorage::SessionOnly;
    f.run(|s| {
        s.create(session, Some(canary())).unwrap();
        assert_eq!(s.secret_for_connection(id).unwrap().expose(), CANARY);
    });
}

#[test]
fn a_failed_save_takes_the_new_secret_back_out() {
    let f = Fixture::new();
    let new = new_account("Home", SecretStorage::CredentialStore);
    let id = new.id;
    // Make the row insert fail after the secret is stored, as a full disk would.
    let raw = rusqlite::Connection::open(f.db.path()).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER no_room BEFORE INSERT ON accounts BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END;",
    )
    .unwrap();
    let error = f.run(|s| s.create(new, Some(canary())).unwrap_err());
    assert!(
        matches!(error, AccountServiceError::Storage(PersistenceError::Sqlite { .. })),
        "{error:?}"
    );
    assert_eq!(f.os.get(id, SecretKind::Password).unwrap(), None);
}

#[test]
fn an_existing_id_is_refused_without_touching_its_secret() {
    let f = Fixture::new();
    let new = new_account("Home", SecretStorage::CredentialStore);
    let id = new.id;
    f.run(|s| {
        s.create(new.clone(), Some(canary())).unwrap();
        let error = s.create(new, Some(Secret::new("intruder".to_owned()))).unwrap_err();
        assert!(matches!(
            error,
            AccountServiceError::Storage(PersistenceError::AccountExists { .. })
        ));
        assert_eq!(s.secret_for_connection(id).unwrap().expose(), CANARY);
    });
}

#[test]
fn oauth_is_refused_on_anything_but_strict_through_the_service() {
    let f = Fixture::new();
    let weaker = [
        SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: Sha256Fingerprint::from_bytes([7; 32]),
        },
        SecurityProfile::Plaintext {
            acknowledgement: PlaintextAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
        },
    ];
    for security in weaker {
        let mut new = oauth(new_account("Work", SecretStorage::CredentialStore));
        new.security = security;
        let error = f.run(|s| s.create(new, Some(canary())).unwrap_err());
        assert!(
            matches!(
                error,
                AccountServiceError::Invalid(AccountError::OAuthRequiresStrict { .. })
            ),
            "{error:?}"
        );
    }
    // Nothing was stored for the refused accounts.
    f.run(|s| assert!(s.list().unwrap().is_empty()));

    // On Strict it works, keeps a refresh token, and cannot be pinned.
    let new = oauth(new_account("Work", SecretStorage::CredentialStore));
    let id = new.id;
    f.run(|s| {
        let saved = s.create(new, Some(Secret::new("refresh-token".to_owned()))).unwrap();
        assert_eq!(saved.account.auth_mode, "microsoft_oauth");
        assert_eq!(saved.account.tenant_id.as_deref(), Some("contoso.onmicrosoft.com"));
        let error = s
            .pin_certificate(id, Sha256Fingerprint::from_bytes([1; 32]))
            .unwrap_err();
        assert!(matches!(
            error,
            AccountServiceError::Storage(PersistenceError::Account(_))
        ));
    });
    assert!(f.os.get(id, SecretKind::OAuthRefreshToken).unwrap().is_some());
    assert!(f.os.get(id, SecretKind::Password).unwrap().is_none());
}

#[test]
fn an_oauth_account_may_be_created_before_its_first_sign_in() {
    let f = Fixture::new();
    let new = oauth(new_account("Work", SecretStorage::CredentialStore));
    let id = new.id;
    f.run(|s| {
        s.create(new, None).unwrap();
        let error = s.secret_for_connection(id).unwrap_err();
        assert!(matches!(
            error,
            AccountServiceError::SecretMissing {
                kind: "Microsoft sign-in",
                session_only: false,
                ..
            }
        ));
        assert!(error.to_string().contains("enter it again"));
        s.set_secret(id, &Secret::new("refresh".to_owned())).unwrap();
        assert_eq!(s.secret_for_connection(id).unwrap().expose(), "refresh");
    });
}

#[test]
fn a_session_only_secret_is_asked_for_again_after_a_restart() {
    let f = Fixture::new();
    let new = new_account("Session", SecretStorage::SessionOnly);
    let id = new.id;
    f.run(|s| s.create(new, Some(canary())).unwrap());
    // A restart: same database, fresh session store.
    let restarted = SessionCredentialStore::new();
    let accounts = f.db.accounts();
    let service = AccountService::new(&accounts, &f.os, &restarted, &NoJobs);
    let error = service.secret_for_connection(id).unwrap_err();
    assert!(matches!(
        error,
        AccountServiceError::SecretMissing { session_only: true, .. }
    ));
    assert!(error.to_string().contains("for this session only"));
    service.set_secret(id, &canary()).unwrap();
    assert_eq!(service.secret_for_connection(id).unwrap().expose(), CANARY);
}

#[test]
fn editing_moves_or_replaces_the_secret_and_deletes_the_old_one() {
    let f = Fixture::new();
    let new = new_account("Home", SecretStorage::CredentialStore);
    let id = new.id;
    f.run(|s| s.create(new.clone(), Some(canary())).unwrap());

    // System store to session-only, no new secret given: it is carried over
    // and the system store copy is deleted.
    let mut to_session = new.clone();
    to_session.secret = SecretStorage::SessionOnly;
    let saved = f.run(|s| s.edit(to_session.clone(), None).unwrap());
    assert!(saved.warnings.is_empty());
    assert_eq!(saved.account.secret_storage, "session_only");
    assert_eq!(
        f.session.get(id, SecretKind::Password).unwrap().unwrap().expose(),
        CANARY
    );
    assert_eq!(f.os.get(id, SecretKind::Password).unwrap(), None);

    // A rename with a new password replaces it in place.
    let mut renamed = to_session.clone();
    renamed.display_name = "Home mail".to_owned();
    f.run(|s| s.edit(renamed.clone(), Some(Secret::new("new".to_owned()))).unwrap());
    f.run(|s| assert_eq!(s.secret_for_connection(id).unwrap().expose(), "new"));

    // Back to the system store: carried over again.
    let mut back = renamed.clone();
    back.secret = SecretStorage::CredentialStore;
    f.run(|s| s.edit(back.clone(), None).unwrap());
    assert_eq!(f.os.get(id, SecretKind::Password).unwrap().unwrap().expose(), "new");
    assert_eq!(f.session.get(id, SecretKind::Password).unwrap(), None);

    // Moving away from a system store that refuses deletes: the edit is
    // saved and the person is told the old copy is still there.
    f.os.fail("delete");
    let saved = f.run(|s| s.edit(renamed, None).unwrap());
    assert!(matches!(
        saved.warnings.as_slice(),
        [AccountWarning::SecretNotDeleted { kind: "password", .. }]
    ));
    assert!(saved.warnings[0].to_string().contains("remove the MailSave entry"));
    f.os.heal();
    // The person was told; the copy is still there.
    assert!(f.os.get(id, SecretKind::Password).unwrap().is_some());
}

#[test]
fn switching_to_microsoft_sign_in_drops_the_password() {
    let f = Fixture::new();
    let new = new_account("Work", SecretStorage::CredentialStore);
    let id = new.id;
    f.run(|s| s.create(new.clone(), Some(canary())).unwrap());
    let mut changed = oauth(new);
    changed.id = id;
    let saved = f.run(|s| s.edit(changed, None).unwrap());
    assert_eq!(saved.account.auth_mode, "microsoft_oauth");
    assert_eq!(f.os.get(id, SecretKind::Password).unwrap(), None);
    assert_eq!(f.os.get(id, SecretKind::OAuthRefreshToken).unwrap(), None);
}

#[test]
fn editing_an_unknown_or_invalid_account_changes_nothing() {
    let f = Fixture::new();
    let error = f.run(|s| {
        s.edit(new_account("Ghost", SecretStorage::CredentialStore), Some(canary()))
            .unwrap_err()
    });
    assert!(matches!(
        error,
        AccountServiceError::Storage(PersistenceError::AccountNotFound { .. })
    ));

    let new = new_account("Home", SecretStorage::CredentialStore);
    f.run(|s| s.create(new.clone(), Some(canary())).unwrap());
    let mut bad = new.clone();
    bad.host = "not a host".to_owned();
    let error = f.run(|s| s.edit(bad, Some(Secret::new("other".to_owned()))).unwrap_err());
    assert!(matches!(
        error,
        AccountServiceError::Invalid(AccountError::InvalidHost { .. })
    ));
    f.run(|s| assert_eq!(s.secret_for_connection(new.id).unwrap().expose(), CANARY));
}

#[test]
fn removal_deletes_the_secret_and_nothing_else() {
    let f = Fixture::new();
    let gone = new_account("Gone", SecretStorage::CredentialStore);
    let keep = new_account("Keep", SecretStorage::CredentialStore);
    let session = new_account("Session", SecretStorage::SessionOnly);
    f.run(|s| {
        s.create(gone.clone(), Some(canary())).unwrap();
        s.create(keep.clone(), Some(canary())).unwrap();
        s.create(session.clone(), Some(canary())).unwrap();
        // A stray refresh token from an earlier sign-in method is cleaned up too.
        assert!(s.removal_warnings(gone.id).unwrap().is_empty());
    });
    f.os.set(gone.id, SecretKind::OAuthRefreshToken, &canary()).unwrap();
    // An unrelated file in the data folder (an archive could be anywhere;
    // this stands in for "other data") is untouched.
    fs::write(f.dir().join("not-ours.txt"), b"keep").unwrap();

    let removed = f.run(|s| s.remove(gone.id).unwrap());
    assert!(removed.warnings.is_empty());
    assert_eq!(f.os.get(gone.id, SecretKind::Password).unwrap(), None);
    assert_eq!(f.os.get(gone.id, SecretKind::OAuthRefreshToken).unwrap(), None);
    assert!(f.os.get(keep.id, SecretKind::Password).unwrap().is_some());
    assert_eq!(fs::read(f.dir().join("not-ours.txt")).unwrap(), b"keep");

    // A session-only account is forgotten without asking the system store,
    // which may be locked.
    f.os.fail("delete");
    f.os.fail("get");
    let removed = f.run(|s| s.remove(session.id).unwrap());
    assert!(removed.warnings.is_empty());
    assert_eq!(f.session.get(session.id, SecretKind::Password).unwrap(), None);
    f.os.heal();

    let names: Vec<String> = f
        .run(|s| s.list().unwrap())
        .into_iter()
        .map(|a| a.display_name)
        .collect();
    assert_eq!(names, ["Keep"]);
    let error = f.run(|s| s.remove(gone.id).unwrap_err());
    assert!(matches!(
        error,
        AccountServiceError::Storage(PersistenceError::AccountNotFound { .. })
    ));
}

#[test]
fn removal_warns_when_the_secret_cannot_be_deleted() {
    let f = Fixture::new();
    let new = new_account("Home", SecretStorage::CredentialStore);
    f.run(|s| s.create(new.clone(), Some(canary())).unwrap());
    f.os.fail("delete");
    let removed = f.run(|s| s.remove(new.id).unwrap());
    // One warning per kind of secret it tried to delete.
    assert_eq!(removed.warnings.len(), 2);
    assert!(
        removed
            .warnings
            .iter()
            .all(|w| matches!(w, AccountWarning::SecretNotDeleted { .. }))
    );
    // The account itself is gone: the database is the source of truth.
    f.run(|s| assert!(s.list().unwrap().is_empty()));
}

#[test]
fn running_jobs_block_removal_and_paused_jobs_warn() {
    let f = Fixture::new();
    let new = new_account("Busy", SecretStorage::CredentialStore);
    let id = new.id;
    f.run(|s| s.create(new, Some(canary())).unwrap());

    let running = Jobs(JobUsage { running: 1, paused: 2 });
    let error = f.with(&running, |s| s.remove(id).unwrap_err());
    assert!(
        matches!(error, AccountServiceError::JobsRunning { count: 1, .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("\"Busy\""));
    assert!(f.with(&running, |s| s.removal_warnings(id)).is_err());
    // Nothing was removed.
    f.run(|s| assert_eq!(s.secret_for_connection(id).unwrap().expose(), CANARY));

    let paused = Jobs(JobUsage { running: 0, paused: 2 });
    let warnings = f.with(&paused, |s| s.removal_warnings(id).unwrap());
    assert_eq!(warnings, [AccountWarning::PausedJobsNeedReauthentication { count: 2 }]);
    assert!(warnings[0].to_string().contains("sign in again"));
    let removed = f.with(&paused, |s| s.remove(id).unwrap());
    assert_eq!(removed.warnings, warnings);
}

#[test]
fn connection_tests_and_pins_show_in_the_summary() {
    let f = Fixture::new();
    let new = new_account("Home", SecretStorage::CredentialStore);
    let id = new.id;
    f.run(|s| {
        s.create(new, None).unwrap();
        let result = ConnectionTestResult {
            tested_at: Timestamp::from_unix_seconds(1_797_609_662).unwrap(),
            outcome: ConnectionTestOutcome::Failed(ConnectionPhase::Tls),
        };
        s.record_connection_test(id, &result).unwrap();
        let summary = s.summary(id).unwrap();
        let test = summary.last_test.unwrap();
        assert_eq!(test.tested_at, "2026-12-18T16:01:02Z");
        assert!(!test.succeeded);
        assert_eq!(test.failed_phase, Some("tls"));

        let saved = s
            .pin_certificate(id, Sha256Fingerprint::from_bytes([0xab; 32]))
            .unwrap();
        assert_eq!(saved.account.security_profile, "pinned");
        assert!(saved.account.pinned_fingerprint.unwrap().starts_with("AB:AB:"));
        // Pinning changes how to connect, so the old result is gone.
        assert!(saved.account.last_test.is_none());
        assert_eq!(s.account(id).unwrap().security().kind().as_str(), "pinned");

        s.record_connection_test(
            id,
            &ConnectionTestResult {
                tested_at: Timestamp::UNIX_EPOCH,
                outcome: ConnectionTestOutcome::Succeeded,
            },
        )
        .unwrap();
        let test = s.summary(id).unwrap().last_test.unwrap();
        assert!(test.succeeded);
        assert_eq!(test.failed_phase, None);
    });
}

#[test]
fn weak_profiles_are_flagged_in_the_summary() {
    let f = Fixture::new();
    let mut new = new_account("Old server", SecretStorage::SessionOnly);
    new.security = SecurityProfile::Plaintext {
        acknowledgement: PlaintextAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
    };
    let saved = f.run(|s| s.create(new, None).unwrap());
    let summary = saved.account;
    assert!(summary.weak_security);
    assert_eq!(summary.transport, "plaintext");
    assert_eq!(summary.port, 143);
    assert_eq!(summary.acknowledged_at.as_deref(), Some("1970-01-01T00:00:00Z"));
    let json = serde_json::to_value(&summary).unwrap();
    assert_eq!(json["weakSecurity"], true);
    assert_eq!(json["securityProfile"], "plaintext");
    assert_eq!(json["secretStorage"], "session_only");
}

#[test]
fn the_same_folder_of_the_same_mailbox_is_refused() {
    let f = Fixture::new();
    let a = new_account("A", SecretStorage::CredentialStore);
    let twin = new_account("A again", SecretStorage::CredentialStore);
    let mut other = new_account("B", SecretStorage::CredentialStore);
    other.username = "ben".to_owned();
    f.run(|s| {
        for new in [a.clone(), twin.clone(), other.clone()] {
            s.create(new, None).unwrap();
        }
        let error = s
            .check_transfer((a.id, b"INBOX"), (twin.id, b"inbox"), false)
            .unwrap_err();
        assert!(matches!(
            error,
            AccountServiceError::Invalid(AccountError::SameSourceAndDestination)
        ));
        assert_eq!(
            s.check_transfer((a.id, b"INBOX"), (other.id, b"INBOX"), false).unwrap(),
            EndpointCheck::Distinct
        );
        assert!(
            s.check_transfer((a.id, b"INBOX"), (AccountId::new_random(), b"INBOX"), false)
                .is_err()
        );
    });
}

/// A17: a canary password appears in no database byte, no summary, no
/// Debug or Display output and no error.
#[test]
fn a_canary_password_appears_nowhere() {
    let f = Fixture::new();
    let stored = new_account("Stored", SecretStorage::CredentialStore);
    let session = new_account("Session", SecretStorage::SessionOnly);
    let mut texts = Vec::new();
    f.run(|s| {
        let saved = s.create(stored.clone(), Some(canary())).unwrap();
        texts.push(format!("{saved:?}"));
        texts.push(serde_json::to_string(&saved.account).unwrap());
        s.create(session.clone(), Some(canary())).unwrap();
        texts.push(format!("{:?}", s.list().unwrap()));
        texts.push(serde_json::to_string(&s.list().unwrap()).unwrap());
        let secret = s.secret_for_connection(stored.id).unwrap();
        texts.push(format!("{secret:?} {secret}"));
        texts.push(format!("{s:?}"));
        texts.push(format!("{:?}", s.account(stored.id).unwrap()));
        let mut edited = stored.clone();
        edited.display_name = "Edited".to_owned();
        texts.push(format!("{:?}", s.edit(edited, Some(canary())).unwrap()));
    });
    f.os.fail("set");
    f.run(|s| {
        let error = s.set_secret(stored.id, &canary()).unwrap_err();
        texts.push(format!("{error} {error:?}"));
        let error = s
            .create(new_account("X", SecretStorage::CredentialStore), Some(canary()))
            .unwrap_err();
        texts.push(format!("{error} {error:?}"));
    });
    texts.push(format!("{:?} {:?}", f.session, f.db));
    for text in &texts {
        assert!(!text.contains(CANARY), "the canary leaked into: {text}");
        assert!(!text.contains("Pa55w0rd"), "part of the canary leaked into: {text}");
    }
    // Every file in the data folder: the database, its WAL and the lock.
    for entry in fs::read_dir(f.dir()).unwrap() {
        let path = entry.unwrap().path();
        let bytes = fs::read(&path).unwrap();
        assert!(
            !bytes.windows(CANARY.len()).any(|window| window == CANARY.as_bytes()),
            "the canary is in {}",
            path.display()
        );
    }
}

#[test]
fn an_account_is_found_by_id_or_by_name_and_a_shared_name_needs_the_id() {
    let f = Fixture::new();
    let work = new_account("Work mail", SecretStorage::SessionOnly);
    let work_id = work.id;
    let twin_a = new_account("Twin", SecretStorage::SessionOnly);
    let twin_a_id = twin_a.id;
    let mut twin_b = new_account("twin", SecretStorage::SessionOnly);
    twin_b.username = "bert".to_owned();
    f.run(|service| {
        for new in [work, twin_a, twin_b] {
            service.create(new, None).unwrap();
        }
        assert_eq!(service.find(&work_id.to_string()).unwrap().id(), work_id);
        assert_eq!(service.find("  WORK MAIL ").unwrap().id(), work_id);
        assert_eq!(service.find(&twin_a_id.to_string()).unwrap().id(), twin_a_id);

        let ambiguous = service.find("Twin").unwrap_err();
        assert!(
            matches!(&ambiguous, AccountServiceError::AmbiguousAccount { count: 2, .. }),
            "{ambiguous:?}"
        );
        assert!(ambiguous.to_string().contains("use the account's ID"), "{ambiguous}");

        let missing = service.find("Nobody").unwrap_err();
        assert!(matches!(&missing, AccountServiceError::NoSuchAccount { reference } if reference == "Nobody"));
        assert!(missing.to_string().contains("list the saved accounts"), "{missing}");
        // An ID that matches nothing is treated as a name, and is not found either.
        assert!(matches!(
            service.find(&AccountId::new_random().to_string()),
            Err(AccountServiceError::NoSuchAccount { .. })
        ));
        // A very long mistyped name is not echoed back in full.
        let long = "x".repeat(500);
        assert!(service.find(&long).unwrap_err().to_string().len() < 300);
    });
}
