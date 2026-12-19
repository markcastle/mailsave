//! The desktop's account and folder commands against real connections to
//! servers started inside this test process on 127.0.0.1, with a temporary
//! data folder and an in-memory credential store.
//!
//! These are M1's acceptance tests at the desktop layer, below the window:
//!
//! - A26: an unencrypted server is refused until Plaintext is chosen with
//!   its acknowledgement; then the test, the folder list and the inventory
//!   work and every report records the profile.
//! - A27: a self-signed certificate fails, is inspected, is pinned only
//!   with the fingerprint that was shown, works; another certificate later
//!   stops the connection and shows both fingerprints.
//! - A25: a TLS 1.0 server fails under Strict naming Legacy TLS, and the
//!   opt-in diagnostic reports what it offers.
//! - A13 (part): a locked credential store is reported with the
//!   session-only way out, and nothing is saved.
//! - A17: a canary password is in no response, error, event or file of the
//!   data folder. A22: only read-only commands are sent.
//!
//! The same run writes the window's test fixtures: every response it
//! records is normalised (random IDs, ports, fingerprints and certificate
//! dates replaced by fixed values) and compared with
//! `ui/src/test/fixtures/engine.json`. The UI tests read their data from
//! that file only, so it is always real engine output. Regenerate it with:
//!
//! ```sh
//! MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test accounts_commands
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

#[path = "../../crates/mailsave-core/tests/common/imap_fake.rs"]
mod imap_fake;
#[path = "../../crates/mailsave-core/tests/tls_support/mod.rs"]
mod tls_support;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use mailsave_app::accounts::{
    self, AccountForm, ConnectionChoice, DiagnosisOutcome, InventoryProgressEvent, Password, PasswordStorage,
    ProgressSink, SecurityChoice,
};
use mailsave_app::engine::{ClockSource, Engine};
use mailsave_app::error::{AppError, ErrorCode};
use mailsave_core::clock::{Clock, Timestamp};
use mailsave_core::credentials::{CredentialError, CredentialStore, Secret, SecretKind, SessionCredentialStore};
use mailsave_core::ids::AccountId;
use serde::Serialize;
use serde_json::Value;
use tls_support::{Prelude, ServerTls, TestServer, modern, pki};

const CANARY: &str = "canary-Pa55w0rd-desktop-93b1";

/// 19 December 2026, 10:00 UTC: every time a command stamps.
const FIXED_TIME: i64 = 1_797_674_400;

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(FIXED_TIME).unwrap()
    }
}

fn fixed_clock() -> ClockSource {
    Arc::new(|| Box::new(FixedClock))
}

/// A credential store that is locked, as a Secret Service with nobody to
/// unlock it is.
struct LockedStore;

impl CredentialStore for LockedStore {
    fn get(&self, _: AccountId, _: SecretKind) -> Result<Option<Secret>, CredentialError> {
        Err(locked())
    }
    fn set(&self, _: AccountId, _: SecretKind, _: &Secret) -> Result<(), CredentialError> {
        Err(locked())
    }
    fn delete(&self, _: AccountId, _: SecretKind) -> Result<bool, CredentialError> {
        Err(locked())
    }
}

fn locked() -> CredentialError {
    CredentialError::Unavailable {
        detail: "the collection is locked".to_owned(),
    }
}

/// The runtime the test servers live on, shared by every test.
fn servers() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    })
}

fn start(prelude: Prelude, tls: ServerTls) -> TestServer {
    servers().block_on(TestServer::start(prelude, tls))
}

/// Waits for a command. The command's own work runs on its engine thread.
fn wait<T>(future: impl std::future::Future<Output = T>) -> T {
    servers().block_on(future)
}

/// Everything one test saw: each response, by name for the fixtures, and
/// every serialised output for the canary check.
#[derive(Default)]
struct Recorder {
    samples: BTreeMap<String, Value>,
    everything: Vec<String>,
    ports: Vec<u16>,
}

impl Recorder {
    fn keep<T: Serialize>(&mut self, name: &str, value: &T) -> Value {
        let json = serde_json::to_value(value).unwrap();
        self.everything.push(json.to_string());
        assert!(
            self.samples.insert(name.to_owned(), json.clone()).is_none(),
            "two samples called {name}"
        );
        json
    }

    fn ok<T: Serialize>(&mut self, name: &str, result: Result<T, AppError>) -> Value {
        match result {
            Ok(value) => self.keep(name, &value),
            Err(error) => panic!("{name} failed: {error}"),
        }
    }

    fn err<T: Serialize + std::fmt::Debug>(&mut self, name: &str, result: Result<T, AppError>) -> AppError {
        let error = result.expect_err(name);
        self.keep(name, &error);
        error
    }

    fn port(&mut self, server: &TestServer) -> u16 {
        self.ports.push(server.addr.port());
        server.addr.port()
    }

    /// A17: the canary is in nothing recorded and in no file of `data`.
    fn assert_canary_nowhere(&self, data: &Path, events: &[InventoryProgressEvent]) {
        for text in &self.everything {
            assert!(!text.contains(CANARY), "the canary is in a response: {text}");
        }
        for event in events {
            assert!(!serde_json::to_string(event).unwrap().contains(CANARY));
        }
        let mut pending = vec![data.to_path_buf()];
        let mut files = 0;
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files += 1;
                    let bytes = std::fs::read(&path).unwrap();
                    assert!(
                        !bytes.windows(CANARY.len()).any(|window| window == CANARY.as_bytes()),
                        "the canary is in {}",
                        path.display()
                    );
                }
            }
        }
        assert!(files > 0, "the data folder should hold the application database");
    }
}

fn form(name: &str, port: u16, security: SecurityChoice) -> AccountForm {
    AccountForm {
        id: None,
        display_name: name.to_owned(),
        email_label: None,
        host: "127.0.0.1".to_owned(),
        port: Some(port),
        security,
        connection: ConnectionChoice::ImplicitTls,
        keep_pinned_certificate: true,
        risk_accepted: false,
        username: "ada".to_owned(),
        password_storage: PasswordStorage::CredentialStore,
    }
}

fn password(text: &str) -> Option<Password> {
    Some(Password::new(text.to_owned()))
}

fn engine(dir: &Path, stored: Arc<dyn CredentialStore>) -> Engine {
    Engine::new(dir.to_path_buf(), stored, fixed_clock())
}

fn memory_engine(dir: &Path) -> Engine {
    engine(dir, Arc::new(SessionCredentialStore::new()))
}

fn id_of(saved: &Value) -> String {
    saved["account"]["id"].as_str().unwrap().to_owned()
}

fn no_progress() -> ProgressSink {
    Arc::new(|_| {})
}

/// A22 at this layer: the report says every command was read-only.
fn assert_read_only(report: &Value) {
    assert_eq!(report["commands"]["readOnly"], true, "{report}");
    assert_eq!(report["commands"]["violations"], serde_json::json!([]), "{report}");
}

fn plaintext_scenario(recorder: &mut Recorder, engine: &Engine) -> Vec<InventoryProgressEvent> {
    let server = start(Prelude::Plain, ServerTls::None);
    let port = recorder.port(&server);

    // SEC-5: refused without the acknowledgement, with the engine's words.
    let refused = recorder.err(
        "errorAcknowledgementRequired",
        wait(accounts::save(
            engine,
            form("Old box", port, SecurityChoice::Plaintext),
            password(CANARY),
        )),
    );
    assert_eq!(refused.code, ErrorCode::AcknowledgementRequired);
    assert!(refused.message.contains("not encrypted"), "{refused:?}");
    assert!(wait(accounts::list(engine)).unwrap().is_empty(), "nothing was saved");

    let mut accepted = form("Old box", port, SecurityChoice::Plaintext);
    accepted.risk_accepted = true;
    accepted.email_label = Some("ada@old.example".to_owned());
    let saved = recorder.ok(
        "savedPlaintext",
        wait(accounts::save(engine, accepted, password(CANARY))),
    );
    assert_eq!(saved["account"]["securityProfile"], "plaintext");
    assert_eq!(saved["account"]["weakSecurity"], true);
    assert_eq!(saved["account"]["acknowledgedAt"], "2026-12-19T10:00:00Z");
    let id = id_of(&saved);

    let tested = recorder.ok("testPassed", wait(accounts::test(engine, &id)));
    assert_eq!(tested["succeeded"], true, "{tested}");
    assert_eq!(tested["phases"].as_array().unwrap().len(), 7);
    assert_eq!(tested["account"]["securityProfile"], "plaintext");
    assert_eq!(tested["security"]["encrypted"], false);
    assert_read_only(&tested);

    let listed = recorder.ok(
        "foldersListed",
        wait(accounts::folders(engine, &id, false, None, no_progress())),
    );
    assert_eq!(listed["outcome"], "listed");
    assert_eq!(listed["report"]["folders"][0]["displayName"], "INBOX");
    assert_read_only(&listed["report"]);

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink: ProgressSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| events.lock().unwrap().push(event))
    };
    let counted = recorder.ok(
        "foldersCounted",
        wait(accounts::folders(engine, &id, true, Some("count-1".to_owned()), sink)),
    );
    assert_eq!(counted["report"]["folders"][0]["inventory"]["state"], "scanned");
    assert_eq!(counted["report"]["totals"]["foldersScanned"], 1);
    assert_eq!(counted["report"]["complete"], true);
    assert!(
        !accounts::cancel_inventory(engine, "count-1"),
        "a finished inventory cannot be cancelled"
    );
    let events = events.lock().unwrap().clone();
    let stages: Vec<(u64, &str)> = events
        .iter()
        .map(|event| (event.revision, event.progress.stage))
        .collect();
    assert_eq!(stages, [(1, "counting"), (2, "counted")]);
    assert!(events.iter().all(|event| event.operation_id == "count-1"));
    recorder.keep("progressCounting", &events[0]);
    recorder.keep("progressCounted", &events[1]);

    // The listed account shows the badge and the last test.
    let list = recorder.ok("accountList", wait(accounts::list(engine)));
    assert_eq!(list[0]["lastTest"]["succeeded"], true);
    assert_eq!(list[0]["secretStorage"], "credential_store");

    // A wrong password fails at sign-in, once.
    let edited = {
        let mut changed = form("Old box", port, SecurityChoice::Plaintext);
        changed.id = Some(id.clone());
        changed.email_label = Some("ada@old.example".to_owned());
        wait(accounts::save(engine, changed, password(&format!("wrong-{CANARY}")))).unwrap()
    };
    assert_eq!(edited.account.acknowledged_at.as_deref(), Some("2026-12-19T10:00:00Z"));
    let rejected = recorder.ok("testAuthenticationFailed", wait(accounts::test(engine, &id)));
    assert_eq!(rejected["failure"]["phase"], "authentication", "{rejected}");
    assert_eq!(rejected["failure"]["code"], "authentication_failed", "{rejected}");

    // The password written again through the write-only call works.
    wait(accounts::set_password(engine, &id, Password::new(CANARY.to_owned()))).unwrap();
    assert!(wait(accounts::test(engine, &id)).unwrap().succeeded);
    events
}

fn session_only_scenario(recorder: &mut Recorder, engine: &Engine) {
    let server = start(Prelude::Plain, ServerTls::None);
    let port = recorder.port(&server);
    let mut session = form("Session box", port, SecurityChoice::Plaintext);
    session.risk_accepted = true;
    session.password_storage = PasswordStorage::SessionOnly;
    let saved = wait(accounts::save(engine, session, None)).unwrap();
    let id = saved.account.id.clone();
    assert_eq!(saved.account.secret_storage, "session_only");

    // No password yet: the test stops at sign-in and says how to go on.
    let missing = recorder.ok("testPasswordMissing", wait(accounts::test(engine, &id)));
    assert_eq!(missing["failure"]["code"], "secret_unavailable", "{missing}");
    assert_eq!(missing["failure"]["phase"], "authentication");

    // Entered for this session; kept in memory only.
    wait(accounts::set_password(engine, &id, Password::new(CANARY.to_owned()))).unwrap();
    assert!(wait(accounts::test(engine, &id)).unwrap().succeeded);

    let removed = recorder.ok("removed", wait(accounts::remove(engine, &id)));
    assert_eq!(removed["id"], id.as_str());
    assert!(wait(accounts::test(engine, &id)).is_err(), "the account is gone");
    assert_eq!(
        recorder
            .err("errorAccountNotFound", wait(accounts::remove(engine, &id)))
            .code,
        ErrorCode::AccountNotFound
    );
}

fn certificate_scenario(recorder: &mut Recorder, engine: &Engine) {
    let server = start(Prelude::Implicit, modern(&pki().self_signed));
    let port = recorder.port(&server);
    let fingerprint = pki().self_signed.fingerprint().to_string();
    let saved = wait(accounts::save(
        engine,
        form("Home server", port, SecurityChoice::Strict),
        password(CANARY),
    ))
    .unwrap();
    let id = saved.account.id.clone();

    let failed = recorder.ok("testCertificateRejected", wait(accounts::test(engine, &id)));
    assert_eq!(failed["failure"]["phase"], "tls");
    assert_eq!(failed["failure"]["code"], "certificate_rejected");
    assert_eq!(failed["failure"]["suggestion"]["code"], "pin_certificate");
    assert_eq!(
        failed["failure"]["certificate"]["sha256Fingerprint"],
        fingerprint.as_str()
    );
    assert!(server.commands().is_empty(), "no IMAP command reached the server");

    let inspected = recorder.ok("inspectionSelfSigned", wait(accounts::inspect(engine, &id)));
    assert_eq!(inspected["accepted"], false);
    assert_eq!(inspected["pinnableFingerprint"], fingerprint.as_str());

    // SEC-4: only the certificate that was shown can be pinned.
    let other = "00".repeat(32);
    let changed = recorder.err("errorCertificateChanged", wait(accounts::pin(engine, &id, &other)));
    assert_eq!(changed.code, ErrorCode::CertificateChanged);
    assert_eq!(
        wait(accounts::pin(engine, &id, "not a fingerprint")).unwrap_err().code,
        ErrorCode::InvalidRequest
    );
    let pinned = recorder.ok("pinned", wait(accounts::pin(engine, &id, &fingerprint)));
    assert_eq!(pinned["securityProfile"], "pinned");
    assert_eq!(pinned["pinnedFingerprint"], fingerprint.as_str());
    let tested = recorder.ok("testPinnedPassed", wait(accounts::test(engine, &id)));
    assert_eq!(tested["succeeded"], true, "{tested}");
    assert_eq!(tested["account"]["securityProfile"], "pinned");
    let accepted = wait(accounts::inspect(engine, &id)).unwrap();
    assert!(accepted.accepted && accepted.pinnable_fingerprint.is_none());
    assert_eq!(
        wait(accounts::pin(engine, &id, &fingerprint)).unwrap_err().code,
        ErrorCode::InvalidRequest,
        "nothing to pin once the profile accepts the server"
    );

    // The server's certificate changes: the connection stops and both
    // fingerprints are shown.
    let swapped = start(Prelude::Implicit, modern(&pki().good));
    let swapped_port = recorder.port(&swapped);
    let mut moved = form("Home server", swapped_port, SecurityChoice::Strict);
    moved.id = Some(id.clone());
    let kept = wait(accounts::save(engine, moved, None)).unwrap();
    assert_eq!(kept.account.security_profile, "pinned", "editing keeps the pin");
    let stopped = recorder.ok("testCertificateChanged", wait(accounts::test(engine, &id)));
    assert_eq!(
        stopped["failure"]["suggestion"]["code"], "review_changed_certificate",
        "{stopped}"
    );
    assert_eq!(stopped["failure"]["pinnedFingerprint"], fingerprint.as_str());
    let review = recorder.ok("inspectionChanged", wait(accounts::inspect(engine, &id)));
    assert_eq!(
        review["pinnableFingerprint"],
        pki().good.fingerprint().to_string().as_str()
    );
}

#[cfg(feature = "legacy-tls")]
fn old_tls_scenario(recorder: &mut Recorder, engine: &Engine) {
    use openssl::ssl::SslVersion;
    use tls_support::openssl_servers::{Old, openssl_server, rsa_pki};

    let server = start(
        Prelude::Implicit,
        openssl_server(
            &rsa_pki().self_signed,
            Old {
                only: Some(SslVersion::TLS1),
                ..Old::default()
            },
        ),
    );
    let port = recorder.port(&server);
    let saved = wait(accounts::save(
        engine,
        form("Museum", port, SecurityChoice::Strict),
        password(CANARY),
    ))
    .unwrap();
    let id = saved.account.id.clone();
    let failed = recorder.ok("testTlsTooOld", wait(accounts::test(engine, &id)));
    assert_eq!(failed["failure"]["phase"], "tls");
    assert_eq!(failed["failure"]["suggestion"]["code"], "legacy_tls", "{failed}");
    assert_eq!(server.connections(), 1, "one attempt, no automatic downgrade (SEC-1)");

    let diagnosed = wait(accounts::diagnose(engine, &id)).unwrap();
    let DiagnosisOutcome::Diagnosed { report } = &diagnosed else {
        panic!("the diagnostic should reach the server: {diagnosed:?}");
    };
    assert_eq!(report.tls_version, "TLS 1.0");
    assert!(report.needs_legacy_tls);
    recorder.keep("diagnosis", &diagnosed);
    assert!(
        server.commands().is_empty(),
        "the diagnostic sends no IMAP command and no password"
    );
    let after = wait(accounts::list(engine)).unwrap();
    assert!(
        after
            .iter()
            .any(|account| account.id == id && account.security_profile == "strict"),
        "the diagnostic does not change the account"
    );
}

const SIGNED_IN: &str = "S: * OK [CAPABILITY IMAP4rev1] fake ready\nC: LOGIN\nS: {tag} OK [CAPABILITY IMAP4rev1 UIDPLUS SPECIAL-USE AUTH=PLAIN] in\n";

const MAILBOX: &str = "C: LIST\n\
    S: * LIST (\\HasNoChildren) \"/\" INBOX\n\
    S: * LIST (\\Noselect \\HasChildren) \"/\" Projects\n\
    S: * LIST (\\HasNoChildren) \"/\" Projects/Alpha\n\
    S: * LIST (\\HasNoChildren \\Sent) \"/\" &AOk-t&AOk-\n\
    S: * LIST (\\HasNoChildren) \"/\" \"Deleted Items\"\n\
    S: {tag} OK done\n";

const INBOX_SCAN: &str = "C: EXAMINE\n\
    S: * 2 EXISTS\n\
    S: * OK [UIDVALIDITY 42] valid\n\
    S: * OK [UIDNEXT 8] next\n\
    S: {tag} OK [READ-ONLY] examined\n\
    C: FETCH\nS: * 1 FETCH (UID 3)\nS: * 2 FETCH (UID 7)\nS: {tag} OK done\n\
    C: FETCH\n\
    S: * 1 FETCH (UID 3 FLAGS (\\Seen) INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 1000)\n\
    S: * 2 FETCH (UID 7 FLAGS () INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 234)\n\
    S: {tag} OK done\n";

/// A server on 127.0.0.1 that replays `script` to the one connection it
/// accepts: the scripted fake server of the engine's tests, over real TCP.
fn scripted_server(script: String) -> u16 {
    let listener = servers()
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    servers().spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let (mut pipe, server) = imap_fake::spawn_text(&script);
        let _ = tokio::io::copy_bidirectional(&mut tcp, &mut pipe).await;
        drop(pipe);
        let _ = server.finish().await;
    });
    port
}

fn plaintext_account(engine: &Engine, name: &str, port: u16) -> String {
    let mut plain = form(name, port, SecurityChoice::Plaintext);
    plain.risk_accepted = true;
    wait(accounts::save(engine, plain, password(CANARY)))
        .unwrap()
        .account
        .id
}

fn folder_tree_scenario(recorder: &mut Recorder, engine: &Engine) {
    let port = scripted_server(format!("{SIGNED_IN}{MAILBOX}"));
    recorder.ports.push(port);
    let id = plaintext_account(engine, "Projects box", port);
    let tree = recorder.ok(
        "foldersTree",
        wait(accounts::folders(engine, &id, false, None, no_progress())),
    );
    let names: Vec<&str> = tree["report"]["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| folder["displayName"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["INBOX", "Projects", "Projects/Alpha", "été", "Deleted Items"]);

    // An inventory where one folder cannot be opened, and the rest go on.
    let port = scripted_server(format!(
        "{SIGNED_IN}{MAILBOX}{INBOX_SCAN}\
         C: EXAMINE\nS: {{tag}} NO the mailbox is locked by another process\n\
         C: EXAMINE\nS: * 0 EXISTS\nS: * OK [UIDVALIDITY 9] valid\nS: {{tag}} OK [READ-ONLY] examined\n\
         C: EXAMINE\nS: * 1 EXISTS\nS: * OK [UIDVALIDITY 5] valid\nS: {{tag}} OK [READ-ONLY] examined\n\
         C: FETCH\nS: * 1 FETCH (UID 1)\nS: {{tag}} OK done\n\
         C: FETCH\nS: * 1 FETCH (UID 1 FLAGS () INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 512)\nS: {{tag}} OK done\n"
    ));
    recorder.ports.push(port);
    let mut edit = form("Projects box", port, SecurityChoice::Plaintext);
    edit.id = Some(id.clone());
    wait(accounts::save(engine, edit, None)).unwrap();
    let counted = recorder.ok(
        "foldersTreeCounted",
        wait(accounts::folders(
            engine,
            &id,
            true,
            Some("count-tree".to_owned()),
            no_progress(),
        )),
    );
    let totals = &counted["report"]["totals"];
    assert_eq!(
        (totals["foldersScanned"].as_u64(), totals["foldersFailed"].as_u64()),
        (Some(3), Some(1))
    );
    assert_eq!(counted["report"]["complete"], false);

    // Stopped by the person after the first folder.
    let port = scripted_server(format!("{SIGNED_IN}{MAILBOX}{INBOX_SCAN}"));
    recorder.ports.push(port);
    let mut edit = form("Projects box", port, SecurityChoice::Plaintext);
    edit.id = Some(id.clone());
    wait(accounts::save(engine, edit, None)).unwrap();
    let stopper = engine.clone();
    let sink: ProgressSink = Arc::new(move |event| {
        if event.progress.stage == "counted" {
            stopper.cancel_inventory(&event.operation_id);
        }
    });
    let cancelled = recorder.ok(
        "foldersCancelled",
        wait(accounts::folders(
            engine,
            &id,
            true,
            Some("count-stop".to_owned()),
            sink,
        )),
    );
    assert_eq!(cancelled["report"]["cancelled"], true);
    assert_eq!(cancelled["report"]["folders"][2]["inventory"]["state"], "cancelled");
    wait(accounts::remove(engine, &id)).unwrap();
}

fn unreachable_scenario(recorder: &mut Recorder, engine: &Engine) {
    // A port nobody listens on.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    recorder.ports.push(port);
    let saved = wait(accounts::save(
        engine,
        form("Gone", port, SecurityChoice::Strict),
        password(CANARY),
    ))
    .unwrap();
    let id = saved.account.id.clone();
    let refused = recorder.ok("testConnectionRefused", wait(accounts::test(engine, &id)));
    assert_eq!(refused["failure"]["phase"], "tcp", "{refused}");
    let folders = recorder.ok(
        "foldersFailed",
        wait(accounts::folders(engine, &id, false, None, no_progress())),
    );
    assert_eq!(folders["outcome"], "failed");
    assert_eq!(folders["failure"]["phase"], "tcp");

    // STARTTLS that the server does not offer: Plaintext is named, never
    // chosen (SEC-1, SEC-9).
    let server = start(Prelude::StartTlsNotOffered, ServerTls::None);
    let port = recorder.port(&server);
    let mut starttls = form("No STARTTLS", port, SecurityChoice::Strict);
    starttls.connection = ConnectionChoice::Starttls;
    let saved = wait(accounts::save(engine, starttls, password(CANARY))).unwrap();
    let failed = recorder.ok("testTlsNotOffered", wait(accounts::test(engine, &saved.account.id)));
    assert_eq!(failed["failure"]["suggestion"]["code"], "plaintext", "{failed}");
    assert!(
        !server.commands().iter().any(|command| command.contains(CANARY)),
        "no password crossed the unencrypted link"
    );

    let invalid = recorder.err(
        "errorInvalidAccount",
        wait(accounts::save(engine, form("", 993, SecurityChoice::Strict), None)),
    );
    assert_eq!(invalid.code, ErrorCode::InvalidAccount);
}

fn locked_store_scenario(recorder: &mut Recorder, dir: &Path) {
    let engine = engine(dir, Arc::new(LockedStore));
    let error = recorder.err(
        "errorCredentialStoreUnavailable",
        wait(accounts::save(
            &engine,
            form("Locked", 993, SecurityChoice::Strict),
            password(CANARY),
        )),
    );
    assert_eq!(error.code, ErrorCode::CredentialStoreUnavailable);
    assert!(error.retryable);
    assert!(error.message.contains("for this session only"), "{error:?}");
    assert!(wait(accounts::list(&engine)).unwrap().is_empty(), "nothing was saved");

    // The way out the window offers: keep it until MailSave closes.
    let mut session = form("Locked", 993, SecurityChoice::Strict);
    session.password_storage = PasswordStorage::SessionOnly;
    let saved = wait(accounts::save(&engine, session, password(CANARY))).unwrap();
    assert_eq!(saved.account.secret_storage, "session_only");
}

/// Replaces what changes from run to run with fixed values, so the
/// fixtures can be compared.
fn normalise(samples: &BTreeMap<String, Value>, ports: &[u16]) -> String {
    fn collect(value: &Value, key: Option<&str>, found: &mut Vec<(String, &'static str)>) {
        match value {
            Value::Object(map) => {
                for (name, inner) in map {
                    collect(inner, Some(name), found);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| collect(item, key, found)),
            Value::String(text) => {
                let kind = match key {
                    Some("id" | "correlationId") => "id",
                    Some("sha256Fingerprint" | "pinnedFingerprint" | "pinnableFingerprint") => "fingerprint",
                    Some("notBefore") => "notBefore",
                    Some("notAfter") => "notAfter",
                    _ => return,
                };
                if !found.iter().any(|(seen, _)| seen == text) {
                    found.push((text.clone(), kind));
                }
            }
            _ => {}
        }
    }
    let mut text = serde_json::to_string_pretty(samples).unwrap();
    let mut found = Vec::new();
    for value in samples.values() {
        collect(value, None, &mut found);
    }
    let (mut ids, mut prints) = (0, 0);
    for (actual, kind) in found {
        let fixed = match kind {
            "id" => {
                ids += 1;
                format!("00000000-0000-4000-8000-{ids:012}")
            }
            "fingerprint" => {
                prints += 1;
                vec![format!("{:02X}", 0xA0 + prints); 32].join(":")
            }
            "notBefore" => "2026-12-18T10:00:00Z".to_owned(),
            _ => "2027-03-19T10:00:00Z".to_owned(),
        };
        text = text.replace(&actual, &fixed);
    }
    for (index, port) in ports.iter().enumerate() {
        let fixed = 11_143 + index;
        text = text
            .replace(&format!("127.0.0.1:{port}"), &format!("127.0.0.1:{fixed}"))
            .replace(&format!("\"port\": {port}"), &format!("\"port\": {fixed}"));
    }
    text.push('\n');
    text
}

#[test]
fn every_command_against_real_servers_with_a_canary_password() {
    let dir = tempfile::tempdir().unwrap();
    let engine = memory_engine(dir.path());
    let mut recorder = Recorder::default();
    recorder.keep("profileOptions", &accounts::profile_options());

    let events = plaintext_scenario(&mut recorder, &engine);
    session_only_scenario(&mut recorder, &engine);
    certificate_scenario(&mut recorder, &engine);
    #[cfg(feature = "legacy-tls")]
    old_tls_scenario(&mut recorder, &engine);
    unreachable_scenario(&mut recorder, &engine);
    folder_tree_scenario(&mut recorder, &engine);
    let list = recorder.ok("accountListMixed", wait(accounts::list(&engine)));
    assert!(list.as_array().unwrap().len() >= 4);

    let locked_dir = tempfile::tempdir().unwrap();
    locked_store_scenario(&mut recorder, locked_dir.path());

    recorder.assert_canary_nowhere(dir.path(), &events);
    recorder.assert_canary_nowhere(locked_dir.path(), &[]);

    let fixtures = normalise(&recorder.samples, &recorder.ports);
    assert!(!fixtures.contains(CANARY));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/src/test/fixtures/engine.json");
    if std::env::var_os("MAILSAVE_WRITE_FIXTURES").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &fixtures).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        on_disk == fixtures,
        "ui/src/test/fixtures/engine.json is out of date with the engine's output. Regenerate it with:\n  \
         MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test accounts_commands"
    );
}

#[test]
fn bad_requests_are_refused_before_any_work() {
    let dir = tempfile::tempdir().unwrap();
    let engine = memory_engine(dir.path());
    for result in [
        wait(accounts::test(&engine, "not-an-id")).map(drop),
        wait(accounts::inspect(&engine, "")).map(drop),
        wait(accounts::diagnose(&engine, "x")).map(drop),
        wait(accounts::remove(&engine, "x")).map(drop),
        wait(accounts::set_password(&engine, "x", Password::new("p".into()))).map(drop),
        wait(accounts::folders(&engine, "x", false, None, no_progress())).map(drop),
    ] {
        assert_eq!(result.unwrap_err().code, ErrorCode::InvalidRequest);
    }
    let id = AccountId::new_random().to_string();
    assert_eq!(
        wait(accounts::set_password(&engine, &id, Password::new(String::new())))
            .unwrap_err()
            .code,
        ErrorCode::InvalidRequest,
        "an empty password is refused"
    );
    assert_eq!(
        wait(accounts::folders(
            &engine,
            &id,
            true,
            Some("bad id!".into()),
            no_progress()
        ))
        .unwrap_err()
        .code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        wait(accounts::test(&engine, &id)).unwrap_err().code,
        ErrorCode::AccountNotFound
    );
    assert!(!accounts::cancel_inventory(&engine, "nothing-running"));
}

#[test]
fn the_desktop_and_the_command_line_share_one_data_folder() {
    // The command line opens the same folder through the same function
    // (DB-4, CLI-3): an account saved by one is listed by the other.
    let dir = tempfile::tempdir().unwrap();
    let resolved = mailsave_core::persistence::resolve_data_dir(None, Some(dir.path().as_os_str())).unwrap();
    let engine = memory_engine(&resolved);
    let mut session = form("Shared", 993, SecurityChoice::Strict);
    session.password_storage = PasswordStorage::SessionOnly;
    wait(accounts::save(&engine, session, None)).unwrap();
    use mailsave_core::accounts::AccountRepository;
    let database =
        mailsave_core::persistence::AppDatabase::open(dir.path(), Box::new(mailsave_core::clock::SystemClock)).unwrap();
    let names: Vec<String> = database
        .accounts()
        .list()
        .unwrap()
        .into_iter()
        .map(|record| record.account.display_name().to_owned())
        .collect();
    assert_eq!(names, ["Shared"]);
}
