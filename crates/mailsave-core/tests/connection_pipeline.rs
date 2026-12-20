//! The connection pipeline and the use cases on top of it, without a real
//! network: a fake `Network` decides what DNS and TCP do, the scripted fake
//! IMAP server plays the mail server, and the in-process TLS servers of
//! `tls_support` play servers with good, bad and old encryption.
//!
//! Each phase is made to fail in turn, and the tests check the phase, the
//! cause and the suggested remedy (specification AC-3), that nothing is
//! tried twice or with weaker settings (SEC-1), that sessions only read
//! (AC-4), and that a canary password never reaches a report or an error.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "common/imap_fake.rs"]
mod imap_fake;
mod tls_support;

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use imap_fake::FakeServer;
use mailsave_core::accounts::{
    Account, AccountService, AccountServiceError, AuthMode, ConnectionPhase, Host, NewAccount, NoJobs, SecretStorage,
};
use mailsave_core::clock::SystemClock;
use mailsave_core::connection::{
    CancelFlag, ConnectOptions, ConnectionCause, ConnectionError, ConnectionService, ConnectionTestReport, Connector,
    FolderListReport, InventoryOptions, Network,
};
use mailsave_core::credentials::{Secret, SessionCredentialStore};
use mailsave_core::ids::AccountId;
use mailsave_core::persistence::AppDatabase;
use mailsave_core::security::{CertificateCheck, ProfileSuggestion, SecurityProfile, TlsWrapping};
use mailsave_core::tls::{MailStream, TlsBackends};
use tls_support::{Prelude, TestServer, modern, pki, plaintext, strict};
use tokio::io::DuplexStream;

const CANARY: &str = "canary-Pa55w0rd-9d3e71";
const IMPLICIT: TlsWrapping = TlsWrapping::Implicit;

/// What the fake network answers to a name lookup.
enum Lookup {
    Addresses(Vec<SocketAddr>),
    Fails,
    Hangs,
    /// The test expects no lookup at all.
    Forbidden,
}

/// What the fake network does with one connection attempt.
enum Dial {
    /// Hand over this in-memory stream (a scripted server is on the other end).
    Stream(DuplexStream),
    /// Open a real connection to an in-process server on this machine.
    Server(SocketAddr),
    Refused,
    Hangs,
}

/// A network that does exactly what the test tells it, and counts.
struct FakeNetwork {
    lookup: Lookup,
    dials: Mutex<VecDeque<Dial>>,
    lookups: AtomicUsize,
    dialled: Mutex<Vec<SocketAddr>>,
}

impl FakeNetwork {
    fn new(lookup: Lookup, dials: impl IntoIterator<Item = Dial>) -> Self {
        Self {
            lookup,
            dials: Mutex::new(dials.into_iter().collect()),
            lookups: AtomicUsize::new(0),
            dialled: Mutex::new(Vec::new()),
        }
    }

    /// A network on which the name resolves to one address and connection
    /// attempts go as listed. An attempt beyond the list fails the test.
    fn dialling(dials: impl IntoIterator<Item = Dial>) -> Self {
        Self::new(Lookup::Addresses(vec![address(1)]), dials)
    }

    fn attempts(&self) -> usize {
        self.dialled.lock().unwrap().len()
    }
}

/// A documentation address (RFC 5737); never contacted.
fn address(last: u8) -> SocketAddr {
    SocketAddr::from(([192, 0, 2, last], 143))
}

impl Network for FakeNetwork {
    async fn resolve(&self, _host: &Host, _port: u16) -> io::Result<Vec<SocketAddr>> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        match &self.lookup {
            Lookup::Addresses(addresses) => Ok(addresses.clone()),
            Lookup::Fails => Err(io::Error::other("no such host is known")),
            Lookup::Hangs => std::future::pending().await,
            Lookup::Forbidden => panic!("the host is an address: nothing should be looked up"),
        }
    }

    async fn connect(&self, address: SocketAddr) -> io::Result<Box<dyn MailStream>> {
        self.dialled.lock().unwrap().push(address);
        let dial = self
            .dials
            .lock()
            .unwrap()
            .pop_front()
            .expect("the pipeline made a connection attempt the test did not allow");
        match dial {
            Dial::Stream(stream) => Ok(Box::new(stream)),
            Dial::Server(server) => Ok(Box::new(tokio::net::TcpStream::connect(server).await?)),
            Dial::Refused => Err(io::Error::from(io::ErrorKind::ConnectionRefused)),
            Dial::Hangs => std::future::pending().await,
        }
    }
}

/// A database on a temporary folder and a credential store in memory.
struct Fixture {
    _dir: tempfile::TempDir,
    db: AppDatabase,
    store: SessionCredentialStore,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = AppDatabase::open(dir.path(), Box::new(SystemClock)).unwrap();
        Self {
            _dir: dir,
            db,
            store: SessionCredentialStore::new(),
        }
    }
}

/// Builds the account service and the connection service of a test from a
/// fixture, a network and TLS backends.
macro_rules! services {
    ($fixture:expr, $network:expr, $tls:expr => $accounts:ident, $service:ident) => {
        let repository = $fixture.db.accounts();
        let $accounts = AccountService::new(&repository, &$fixture.store, &$fixture.store, &NoJobs);
        let $service = ConnectionService::new(
            $accounts,
            &$accounts,
            Connector::new(&$network, &$tls, ConnectOptions::default()),
            &SystemClock,
        );
    };
}

/// Saves an account with the canary password and returns its ID.
fn add(accounts: &AccountService<'_>, host: &str, security: SecurityProfile) -> AccountId {
    let id = AccountId::new_random();
    accounts
        .create(
            NewAccount {
                id,
                display_name: "Test account".to_owned(),
                email_label: None,
                host: host.to_owned(),
                port: None,
                security,
                username: "ada".to_owned(),
                auth: AuthMode::Password,
                secret: SecretStorage::SessionOnly,
            },
            Some(Secret::new(CANARY.to_owned())),
        )
        .unwrap();
    id
}

/// The system's trust store plus the test CA.
fn tls() -> TlsBackends {
    tls_support::backends()
}

fn outcome<'a>(report: &'a ConnectionTestReport, phase: &str) -> &'a str {
    report
        .phases
        .iter()
        .find(|entry| entry.phase == phase)
        .unwrap_or_else(|| panic!("no phase {phase}"))
        .outcome
}

/// Checks a failed test: the phase, the cause's code, that earlier phases
/// passed and later ones were not reached, and that the canary is nowhere.
fn assert_failed_at(report: &ConnectionTestReport, phase: ConnectionPhase, code: &str) {
    let failure = report.failure.as_ref().expect("the test should have failed");
    assert!(!report.succeeded);
    assert_eq!(failure.phase, phase.as_str(), "{failure:?}");
    assert_eq!(failure.code, code, "{failure:?}");
    assert!(!failure.message.is_empty() && !failure.remedy.is_empty());
    let mut before = true;
    for each in ConnectionPhase::ALL {
        let expected = if each == phase {
            before = false;
            "failed"
        } else if before {
            "passed"
        } else {
            "not_reached"
        };
        assert_eq!(outcome(report, each.as_str()), expected, "{}", each.as_str());
    }
    assert_no_canary(report);
}

fn assert_no_canary<T: std::fmt::Debug + serde::Serialize>(value: &T) {
    assert!(!format!("{value:?}").contains(CANARY));
    assert!(!serde_json::to_string(value).unwrap().contains(CANARY));
}

/// What the account list remembers about the last test.
fn remembered(accounts: &AccountService<'_>, id: AccountId) -> (bool, Option<&'static str>) {
    let test = accounts.summary(id).unwrap().last_test.expect("the test is remembered");
    (test.succeeded, test.failed_phase)
}

const GREETING: &str = "S: * OK [CAPABILITY IMAP4rev1] fake ready\n";
const SIGNED_IN: &str = "S: * OK [CAPABILITY IMAP4rev1] fake ready\nC: LOGIN\nS: {tag} OK [CAPABILITY IMAP4rev1 UIDPLUS SPECIAL-USE AUTH=PLAIN] in\n";

fn scripted(script: &str) -> (Dial, FakeServer) {
    let (stream, server) = imap_fake::spawn_text(script);
    (Dial::Stream(stream), server)
}

// ----- DNS and TCP -------------------------------------------------------------------------------

#[tokio::test]
async fn a_name_that_cannot_be_found_fails_at_dns_without_connecting() {
    let fixture = Fixture::new();
    let network = FakeNetwork::new(Lookup::Fails, []);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.nowhere.example", plaintext());

    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Dns, "host_not_found");
    let failure = report.failure.as_ref().unwrap();
    assert!(failure.message.contains("mail.nowhere.example"), "{}", failure.message);
    assert!(failure.message.contains("no such host is known"), "{}", failure.message);
    assert!(failure.remedy.contains("spelling"), "{}", failure.remedy);
    assert!(failure.suggestion.is_none());
    assert_eq!(network.attempts(), 0);
    assert_eq!(remembered(&accounts, id), (false, Some("dns")));
    // The profile the test ran with is in the report even when it fails (SEC-5).
    assert_eq!(report.account.security_profile, "plaintext");
    assert!(report.account.weak_security);
    assert!(report.account.exposure.unwrap().contains("not encrypted"));
}

#[tokio::test]
async fn a_name_without_an_address_fails_at_dns() {
    let fixture = Fixture::new();
    let network = FakeNetwork::new(Lookup::Addresses(Vec::new()), []);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.empty.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Dns, "no_address");
}

#[tokio::test(start_paused = true)]
async fn a_lookup_that_never_answers_times_out_after_fifteen_seconds() {
    let fixture = Fixture::new();
    let network = FakeNetwork::new(Lookup::Hangs, []);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.slow.example", plaintext());
    let started = tokio::time::Instant::now();
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Dns, "lookup_timed_out");
    assert_eq!(started.elapsed(), Duration::from_secs(15));
    assert!(report.failure.unwrap().message.contains("15 seconds"));
}

#[tokio::test]
async fn a_refused_connection_fails_at_tcp_after_every_address_was_tried() {
    let fixture = Fixture::new();
    let network = FakeNetwork::new(
        Lookup::Addresses(vec![address(1), address(2)]),
        [Dial::Refused, Dial::Refused],
    );
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.closed.example", plaintext());

    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Tcp, "connection_refused");
    let failure = report.failure.as_ref().unwrap();
    assert!(
        failure.message.contains("mail.closed.example:143"),
        "{}",
        failure.message
    );
    assert!(failure.remedy.contains("993"), "{}", failure.remedy);
    assert_eq!(*network.dialled.lock().unwrap(), [address(1), address(2)]);
    assert_eq!(remembered(&accounts, id), (false, Some("tcp")));
}

#[tokio::test]
async fn the_second_address_is_used_when_the_first_refuses() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!("{SIGNED_IN}C: LIST\nS: {{tag}} OK done\n"));
    let network = FakeNetwork::new(Lookup::Addresses(vec![address(1), address(2)]), [Dial::Refused, dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.two.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded, "{:?}", report.failure);
    assert_eq!(report.address.as_deref(), Some("192.0.2.2:143"));
    server.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_accepts_times_out_at_tcp() {
    let fixture = Fixture::new();
    let network = FakeNetwork::dialling([Dial::Hangs]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.silent.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Tcp, "connect_timed_out");
    assert!(report.failure.unwrap().remedy.contains("firewall"));
}

#[tokio::test]
async fn an_ip_address_is_used_directly_without_a_lookup() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!("{SIGNED_IN}C: LIST\nS: {{tag}} OK done\n"));
    let network = FakeNetwork::new(Lookup::Forbidden, [dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "[2001:db8::7]", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded, "{:?}", report.failure);
    assert_eq!(network.lookups.load(Ordering::SeqCst), 0);
    assert_eq!(report.address.as_deref(), Some("[2001:db8::7]:143"));
    assert_eq!(report.account.server, "[2001:db8::7]:143");
    assert!(
        report.phases[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("nothing to look up")
    );
    server.finish().await;
}

// ----- Greeting, capabilities, sign-in, listing, over an unencrypted link ------------------------

#[tokio::test]
async fn a_server_that_is_not_imap_fails_at_the_greeting() {
    let fixture = Fixture::new();
    let (dial, _server) = scripted("S: 220 smtp.example.com ESMTP ready\nHANG\n");
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.smtp.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Greeting, "not_imap");
    let failure = report.failure.as_ref().unwrap();
    assert!(failure.remedy.contains("IMAP server"), "{}", failure.remedy);
    // The connection had been "secured" as the profile says: not at all.
    let security = report.security.as_ref().unwrap();
    assert_eq!((security.profile, security.encrypted), ("plaintext", false));
    assert_eq!(remembered(&accounts, id), (false, Some("greeting")));
}

#[tokio::test]
async fn a_server_that_turns_the_connection_away_fails_at_the_greeting() {
    let fixture = Fixture::new();
    let (dial, _server) = scripted("S: * BYE too many connections from your address\n");
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.busy.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Greeting, "server_refused");
    assert!(report.failure.unwrap().message.contains("too many connections"));
}

#[tokio::test]
async fn a_connection_lost_while_asking_for_capabilities_fails_at_capabilities() {
    let fixture = Fixture::new();
    // A greeting without a capability list makes the adapter ask.
    let (dial, _server) = scripted("S: * OK ready\nC: CAPABILITY\nCLOSE\n");
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.drop.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Capabilities, "connection_lost");
    assert_eq!(remembered(&accounts, id), (false, Some("capabilities")));
}

#[tokio::test]
async fn a_rejected_password_fails_at_sign_in_and_is_tried_once() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!(
        "{GREETING}C+: LOGIN\nS: {{tag}} NO [AUTHENTICATIONFAILED] Authentication failed.\n"
    ));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.auth.example", plaintext());

    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Authentication, "authentication_failed");
    let failure = report.failure.as_ref().unwrap();
    assert!(failure.message.contains("Authentication failed"), "{}", failure.message);
    assert!(failure.remedy.contains("app password"), "{}", failure.remedy);
    assert_eq!(network.attempts(), 1);
    assert_eq!(remembered(&accounts, id), (false, Some("authentication")));

    let seen = server.finish().await;
    // One sign-in, then a polite goodbye; the password did go to the server.
    assert_eq!(seen.verbs(), ["LOGIN", "LOGOUT"]);
    assert!(seen.client_sent(CANARY));
}

#[tokio::test]
async fn a_missing_password_fails_at_sign_in_before_anything_is_sent() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(GREETING);
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.nosecret.example", plaintext());
    fixture.store.forget_account(id);

    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Authentication, "secret_unavailable");
    let failure = report.failure.as_ref().unwrap();
    assert!(failure.message.contains("Test account"), "{}", failure.message);
    assert!(failure.remedy.contains("Enter the password"), "{}", failure.remedy);
    assert_eq!(server.finish().await.verbs(), ["LOGOUT"]);
}

#[tokio::test]
async fn the_password_is_not_fetched_when_an_earlier_phase_fails() {
    /// A secret source that fails the test if it is asked.
    struct Never;
    impl mailsave_core::connection::SecretSource for Never {
        fn secret_for(&self, _account: &Account) -> Result<Secret, AccountServiceError> {
            panic!("the password must not be fetched before sign-in is reached")
        }
    }
    let fixture = Fixture::new();
    let network = FakeNetwork::dialling([Dial::Refused]);
    let tls = tls();
    let repository = fixture.db.accounts();
    let accounts = AccountService::new(&repository, &fixture.store, &fixture.store, &NoJobs);
    let service = ConnectionService::new(
        accounts,
        &Never,
        Connector::new(&network, &tls, ConnectOptions::default()),
        &SystemClock,
    );
    let id = add(&accounts, "mail.closed.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Tcp, "connection_refused");
}

#[tokio::test]
async fn a_server_that_signs_in_by_itself_is_not_sent_a_password() {
    let fixture = Fixture::new();
    let (dial, server) = scripted("S: * PREAUTH [CAPABILITY IMAP4rev1] already you\nC: LIST\nS: {tag} OK done\n");
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "localhost", plaintext());
    fixture.store.forget_account(id);

    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded, "{:?}", report.failure);
    assert_eq!(report.sign_in.as_deref(), Some("preauthenticated"));
    assert_eq!(outcome(&report, "authentication"), "passed");
    assert!(report.quirks.iter().any(|quirk| quirk.kind == "pre_authenticated"));
    assert_eq!(server.finish().await.verbs(), ["LIST", "LOGOUT"]);
}

#[tokio::test]
async fn on_an_unencrypted_link_the_password_stays_off_the_wire_when_cram_md5_is_offered() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(
        "S: * OK [CAPABILITY IMAP4rev1 AUTH=PLAIN AUTH=CRAM-MD5] fake ready\n\
         C: AUTHENTICATE CRAM-MD5\n\
         S: + PDE4OTYuNjk3MTcwOTUyQHBvc3RvZmZpY2UucmVzdG9uLm1jaS5uZXQ+\n\
         CL: the keyed hash\n\
         S: {tag} OK [CAPABILITY IMAP4rev1] in\n\
         C: LIST\nS: {tag} OK done\n",
    );
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.old.example", plaintext());
    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded, "{:?}", report.failure);
    assert_eq!(report.sign_in.as_deref(), Some("CRAM-MD5"));
    assert_eq!(report.sign_in_methods, ["CRAM-MD5", "PLAIN"]);
    let seen = server.finish().await;
    assert!(!seen.client_sent(CANARY), "CRAM-MD5 never sends the password itself");
}

#[tokio::test]
async fn a_refused_folder_listing_fails_at_the_last_phase() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!("{SIGNED_IN}C: LIST\nS: {{tag}} NO listing is switched off\n"));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.nolist.example", plaintext());

    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::FolderListing, "command_refused");
    assert!(
        report
            .failure
            .as_ref()
            .unwrap()
            .message
            .contains("listing is switched off")
    );
    // Everything learnt on the way is still in the report.
    assert_eq!(report.sign_in.as_deref(), Some("LOGIN"));
    assert!(report.commands.as_ref().unwrap().read_only);
    assert_eq!(remembered(&accounts, id), (false, Some("folder_listing")));
    assert_eq!(server.finish().await.verbs(), ["LOGIN", "LIST", "LOGOUT"]);
}

#[tokio::test]
async fn a_successful_test_reports_every_phase_the_security_the_server_and_only_reading_commands() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!(
        "{SIGNED_IN}C: LIST\n\
         S: * LIST (\\HasNoChildren) \"/\" INBOX\n\
         S: * LIST (\\HasNoChildren \\Sent) \"/\" Sent\n\
         S: * LIST (\\HasNoChildren) \"/\" Entw\\xfcrfe\n\
         S: {{tag}} OK done\n"
    ));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.good.example", plaintext());

    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded);
    assert!(report.failure.is_none());
    assert!(report.phases.iter().all(|phase| phase.outcome == "passed"));
    let detail = |phase: &str| {
        let entry = report.phases.iter().find(|entry| entry.phase == phase).unwrap();
        entry.detail.clone().unwrap_or_default()
    };
    assert_eq!(detail("tcp"), "connected to 192.0.2.1:143");
    assert_eq!(detail("tls"), "no encryption, as the Plaintext profile says");
    assert_eq!(detail("greeting"), "fake ready");
    assert_eq!(detail("authentication"), "signed in with LOGIN");
    assert_eq!(detail("folder_listing"), "3 folders");
    assert_eq!(report.phases[3].description, "reading the server's greeting");

    assert_eq!(report.folder_count, Some(3));
    assert_eq!(report.capabilities, ["IMAP4REV1", "UIDPLUS", "SPECIAL-USE"]);
    // Offered before sign-in: none, so the LOGIN command was used.
    assert!(report.sign_in_methods.is_empty());
    // The line the strict parser refused was recovered, and that is said.
    assert!(report.quirks.iter().any(|quirk| quirk.kind == "folder_line_recovered"));

    let security = report.security.as_ref().unwrap();
    assert_eq!(security.profile, "plaintext");
    assert_eq!(security.transport, "plaintext");
    assert!(!security.encrypted);
    assert!(security.tls_version.is_none() && security.certificate.is_none());

    // AC-4 and A22: reading commands only, and the check itself is reported.
    let commands = report.commands.as_ref().unwrap();
    assert!(commands.read_only && commands.violations.is_empty());
    let sent: Vec<&str> = commands.sent.iter().map(|entry| entry.command.as_str()).collect();
    assert_eq!(sent, ["LOGIN", "LIST", "LOGOUT"]);

    assert_no_canary(&report);
    assert_eq!(remembered(&accounts, id), (true, None));
    assert!(!report.tested_at.is_empty());
    assert_eq!(server.finish().await.verbs(), ["LOGIN", "LIST", "LOGOUT"]);
}

#[tokio::test]
async fn testing_an_account_that_does_not_exist_is_an_error_not_a_report() {
    let fixture = Fixture::new();
    let network = FakeNetwork::dialling([]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let _ = accounts;
    let missing = AccountId::new_random();
    assert!(service.test_connection(missing).await.is_err());
    assert!(matches!(
        service.list_folders(missing).await,
        Err(ConnectionError::Account(_))
    ));
    assert!(service.inspect_certificate(missing).await.is_err());
    assert!(matches!(
        service.diagnose_legacy_tls(missing).await,
        Err(ConnectionError::Account(_))
    ));
    assert_eq!(network.attempts(), 0);
}

// ----- Folders and inventory ---------------------------------------------------------------------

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

fn folder<'a>(report: &'a FolderListReport, name: &str) -> &'a mailsave_core::connection::FolderReport {
    report
        .folders
        .iter()
        .find(|folder| folder.display_name == name)
        .unwrap_or_else(|| panic!("no folder {name}"))
}

#[tokio::test]
async fn the_folder_list_keeps_wire_names_roles_and_where_each_role_came_from() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!("{SIGNED_IN}{MAILBOX}"));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.folders.example", plaintext());

    let report = service.list_folders(id).await.unwrap();
    let names: Vec<&str> = report
        .folders
        .iter()
        .map(|folder| folder.display_name.as_str())
        .collect();
    assert_eq!(names, ["INBOX", "Projects", "Projects/Alpha", "été", "Deleted Items"]);
    assert!(report.complete && !report.cancelled);
    assert!(report.totals.is_none());
    assert!(report.folders.iter().all(|folder| folder.inventory.is_none()));
    assert_eq!(report.account.security_profile, "plaintext");
    assert_eq!(report.security.profile, "plaintext");

    let parent = folder(&report, "Projects");
    assert!(!parent.selectable);
    assert_eq!(parent.depth, 0);
    assert!(parent.attributes.iter().any(|attribute| attribute == "\\Noselect"));
    let child = folder(&report, "Projects/Alpha");
    assert_eq!((child.depth, child.delimiter.as_deref()), (1, Some("/")));
    assert_eq!(child.wire_name_hex, "50726f6a656374732f416c706861");

    // The server's own word for the role, on a name that needs decoding.
    let sent = folder(&report, "été");
    assert_eq!(sent.wire_name_hex, "26414f6b2d7426414f6b2d");
    assert_eq!(sent.name_encoding, "modified_utf7");
    assert_eq!((sent.role, sent.role_source), (Some("sent"), Some("special_use")));
    // A guess from the name, marked as a guess.
    let guessed = folder(&report, "Deleted Items");
    assert_eq!(
        (guessed.role, guessed.role_source),
        (Some("trash"), Some("name_heuristic"))
    );
    assert_eq!(folder(&report, "INBOX").namespace, "personal");

    assert!(report.commands.read_only);
    assert_no_canary(&report);
    assert_eq!(server.finish().await.verbs(), ["LOGIN", "LIST", "LOGOUT"]);
}

#[tokio::test]
async fn an_inventory_counts_each_folder_and_one_bad_folder_does_not_stop_the_rest() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!(
        "{SIGNED_IN}{MAILBOX}{INBOX_SCAN}\
         C: EXAMINE\nS: {{tag}} NO the mailbox is locked by another process\n\
         C: EXAMINE\nS: * 0 EXISTS\nS: * OK [UIDVALIDITY 9] valid\nS: {{tag}} OK examined\n\
         C: EXAMINE\nS: * 1 EXISTS\nS: * OK [UIDVALIDITY 5] valid\nS: {{tag}} OK [READ-ONLY] examined\n\
         C: FETCH\nS: * 1 FETCH (UID 1)\nS: * 2 FETCH (UID 2)\nS: {{tag}} OK done\n\
         C: FETCH\nS: * 1 FETCH (UID 1 FLAGS () INTERNALDATE \"01-Feb-2020 12:34:56 +0100\")\nS: {{tag}} OK done\n"
    ));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.inventory.example", plaintext());

    let report = service
        .inventory(id, InventoryOptions::default(), &CancelFlag::new())
        .await
        .unwrap();
    let inventory = |name: &str| folder(&report, name).inventory.clone().unwrap();

    let inbox = inventory("INBOX");
    assert_eq!(inbox.state, "scanned");
    assert_eq!((inbox.messages, inbox.announced_bytes), (2, 1234));
    assert_eq!((inbox.uid_validity, inbox.uid_next), (Some(42), Some(8)));
    assert_eq!(inbox.read_only_confirmed, Some(true));
    assert_eq!((inbox.undescribed, inbox.messages_without_size), (0, 0));

    // A parent that only groups folders is never opened (IM-8).
    assert_eq!(inventory("Projects").state, "not_selectable");

    // One folder the server would not open: recorded, and the scan went on (LG-2).
    let locked = inventory("Projects/Alpha");
    assert_eq!(locked.state, "failed");
    assert!(locked.error.as_deref().unwrap().contains("locked by another process"));

    // The server did not confirm read-only; that is reported, not assumed.
    let empty = inventory("été");
    assert_eq!((empty.state, empty.messages), ("scanned", 0));
    assert_eq!(empty.read_only_confirmed, Some(false));

    // A listed message the server then did not describe, and one without a size.
    let odd = inventory("Deleted Items");
    assert_eq!((odd.messages, odd.undescribed, odd.messages_without_size), (1, 1, 1));
    assert_eq!(odd.announced_bytes, 0);

    let totals = report.totals.unwrap();
    assert_eq!((totals.folders_scanned, totals.folders_failed), (3, 1));
    assert_eq!((totals.messages, totals.announced_bytes), (3, 1234));
    assert!(!report.complete, "a failed folder makes the inventory incomplete");
    assert!(!report.cancelled);

    // AC-4, A22: EXAMINE and UID FETCH only.
    assert!(report.commands.read_only);
    let sent: Vec<(&str, u64)> = report
        .commands
        .sent
        .iter()
        .map(|entry| (entry.command.as_str(), entry.count))
        .collect();
    assert_eq!(
        sent,
        [
            ("LOGIN", 1),
            ("LIST", 1),
            ("EXAMINE", 4),
            ("UID FETCH", 4),
            ("LOGOUT", 1)
        ]
    );
    assert_no_canary(&report);
    let seen = server.finish().await;
    assert!(
        !seen
            .verbs()
            .iter()
            .any(|verb| verb == "SELECT" || verb.contains("STORE"))
    );
}

#[tokio::test]
async fn an_inventory_reports_progress_per_folder_and_stops_where_it_is_asked_to() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!("{SIGNED_IN}{MAILBOX}{INBOX_SCAN}"));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.progress.example", plaintext());
    let cancel = CancelFlag::new();
    let mut seen = Vec::new();

    // Asked to stop as soon as the first folder is counted.
    let report = service
        .inventory_with_progress(id, InventoryOptions::default(), &cancel, &mut |progress| {
            if progress.stage == "counted" {
                cancel.cancel();
            }
            let state = progress.folder.inventory.as_ref().map(|inventory| inventory.state);
            seen.push((progress.position, progress.total, progress.stage, state));
        })
        .await
        .unwrap();
    assert_eq!(
        seen,
        [
            (1, 5, "counting", None),
            (1, 5, "counted", Some("scanned")),
            (2, 5, "counted", Some("not_selectable")),
            (3, 5, "counted", Some("cancelled")),
            (4, 5, "counted", Some("cancelled")),
            (5, 5, "counted", Some("cancelled")),
        ]
    );
    assert!(report.cancelled && !report.complete);
    assert_eq!(report.totals.unwrap().messages, 2);
    assert_eq!(
        server.finish().await.verbs(),
        ["LOGIN", "LIST", "EXAMINE", "UID FETCH", "UID FETCH", "LOGOUT"]
    );
}

#[tokio::test]
async fn a_cancelled_inventory_opens_no_folder_and_says_so() {
    let fixture = Fixture::new();
    let (dial, server) = scripted(&format!("{SIGNED_IN}{MAILBOX}"));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.cancel.example", plaintext());
    let cancel = CancelFlag::new();
    cancel.cancel();

    let report = service
        .inventory(id, InventoryOptions::default(), &cancel)
        .await
        .unwrap();
    assert!(report.cancelled && !report.complete);
    let states: Vec<&str> = report
        .folders
        .iter()
        .map(|folder| folder.inventory.as_ref().unwrap().state)
        .collect();
    assert_eq!(
        states,
        ["cancelled", "not_selectable", "cancelled", "cancelled", "cancelled"]
    );
    assert_eq!(report.totals.unwrap().folders_not_scanned, 4);
    assert_eq!(server.finish().await.verbs(), ["LOGIN", "LIST", "LOGOUT"]);
}

#[tokio::test]
async fn when_the_session_is_lost_the_remaining_folders_are_marked_as_not_reached() {
    let fixture = Fixture::new();
    let one = "S: * 1 FETCH (UID 3 FLAGS () INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 10)\n";
    let (dial, _server) = scripted(&format!(
        "{SIGNED_IN}{MAILBOX}\
         C: EXAMINE\nS: * 2 EXISTS\nS: * OK [UIDVALIDITY 42] valid\nS: {{tag}} OK [READ-ONLY] examined\n\
         C: FETCH\nS: * 1 FETCH (UID 3)\nS: * 2 FETCH (UID 7)\nS: {{tag}} OK done\n\
         C: FETCH\n{one}S: {{tag}} OK done\n\
         C: FETCH\n{}S: {{tag}} OK done\n\
         C: EXAMINE\nCLOSE\n",
        one.replace("* 1 FETCH (UID 3", "* 2 FETCH (UID 7")
    ));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.lost.example", plaintext());

    let report = service
        .inventory(id, InventoryOptions { batch_size: 1 }, &CancelFlag::new())
        .await
        .unwrap();
    let states: Vec<&str> = report
        .folders
        .iter()
        .map(|folder| folder.inventory.as_ref().unwrap().state)
        .collect();
    assert_eq!(
        states,
        ["scanned", "not_selectable", "failed", "not_reached", "not_reached"]
    );
    assert!(!report.complete);
    let totals = report.totals.unwrap();
    assert_eq!(
        (
            totals.folders_scanned,
            totals.folders_failed,
            totals.folders_not_scanned
        ),
        (1, 1, 2)
    );
    // With a batch of one, the two messages took two metadata commands.
    let fetches = report
        .commands
        .sent
        .iter()
        .find(|entry| entry.command == "UID FETCH")
        .unwrap();
    assert_eq!(fetches.count, 3);
}

#[tokio::test]
async fn a_folder_listing_that_fails_is_a_failure_at_that_phase() {
    let fixture = Fixture::new();
    let (dial, _server) = scripted(&format!("{SIGNED_IN}C: LIST\nS: {{tag}} NO not now\n"));
    let network = FakeNetwork::dialling([dial]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.nolist.example", plaintext());
    let Err(ConnectionError::Failed(failure)) = service.list_folders(id).await else {
        panic!("the listing should fail");
    };
    assert_eq!(failure.phase(), ConnectionPhase::FolderListing);
    assert_eq!(failure.cause().code(), "command_refused");
    assert!(failure.negotiated().is_some());
    assert!(failure.to_string().starts_with("Stopped while listing folders: "));
    let wrapped: mailsave_core::Error = ConnectionError::Failed(failure).into();
    assert!(matches!(wrapped, mailsave_core::Error::Connection(_)));
}

#[tokio::test]
async fn a_failed_connection_stops_the_folder_use_cases_with_the_phase() {
    let fixture = Fixture::new();
    let network = FakeNetwork::dialling([Dial::Refused, Dial::Refused]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.closed.example", plaintext());
    for result in [
        service.list_folders(id).await,
        service
            .inventory(id, InventoryOptions::default(), &CancelFlag::new())
            .await,
    ] {
        let Err(ConnectionError::Failed(failure)) = result else {
            panic!("a refused connection cannot list folders");
        };
        assert_eq!(failure.phase(), ConnectionPhase::Tcp);
        assert!(matches!(failure.cause(), ConnectionCause::Refused { .. }));
    }
    let missing: mailsave_core::Error =
        ConnectionError::Account(AccountServiceError::NoSuchAccount { reference: "x".into() }).into();
    assert!(matches!(missing, mailsave_core::Error::AccountService(_)));
}

// ----- TLS, against in-process servers -----------------------------------------------------------

/// A network on which every name leads to `server`, once per allowed attempt.
fn leading_to(server: &TestServer, attempts: usize) -> FakeNetwork {
    FakeNetwork::dialling((0..attempts).map(|_| Dial::Server(server.addr)))
}

#[tokio::test]
async fn a_trusted_modern_server_passes_and_the_report_records_what_was_negotiated() {
    let fixture = Fixture::new();
    let server = TestServer::start(Prelude::Implicit, modern(&pki().good)).await;
    let network = leading_to(&server, 1);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "localhost", strict(IMPLICIT));

    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded, "{:?}", report.failure);
    let security = report.security.as_ref().unwrap();
    assert_eq!((security.profile, security.transport), ("strict", "implicit_tls"));
    assert!(security.encrypted);
    assert_eq!(security.tls_version.as_deref(), Some("TLS 1.3"));
    assert_eq!(security.tls_library.as_deref(), Some("rustls"));
    assert!(security.cipher_suite.as_deref().unwrap().starts_with("TLS"));
    assert_eq!(
        security.certificate.as_ref().unwrap().sha256_fingerprint,
        pki().good.fingerprint().to_string()
    );
    assert!(!report.account.weak_security && report.account.exposure.is_none());
    assert!(report.phases[2].detail.as_deref().unwrap().starts_with("TLS 1.3 with "));
    assert_eq!(report.folder_count, Some(1));
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn with_starttls_the_greeting_is_consumed_by_the_upgrade_and_imap_carries_on_encrypted() {
    let fixture = Fixture::new();
    let server = TestServer::start(Prelude::StartTls, modern(&pki().good)).await;
    let network = leading_to(&server, 1);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "localhost", strict(TlsWrapping::StartTls));

    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded, "{:?}", report.failure);
    assert_eq!(report.security.as_ref().unwrap().transport, "starttls");
    let greeting = &report.phases[3];
    assert_eq!(greeting.outcome, "passed");
    assert!(greeting.detail.as_deref().unwrap().contains("before STARTTLS"));
    // The capabilities were asked for again over TLS, and the password
    // only ever travelled after the upgrade.
    let commands = server.commands();
    assert!(commands[0].starts_with("CAPABILITY"), "{commands:?}");
    assert!(commands.iter().any(|command| command.contains(CANARY)));
}

#[tokio::test]
async fn a_server_without_starttls_fails_at_tls_and_only_suggests_plaintext() {
    let fixture = Fixture::new();
    let server = TestServer::start(Prelude::StartTlsNotOffered, tls_support::ServerTls::None).await;
    let network = leading_to(&server, 1);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "localhost", strict(TlsWrapping::StartTls));

    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Tls, "starttls_not_offered");
    let suggestion = report.failure.as_ref().unwrap().suggestion.as_ref().unwrap();
    assert_eq!(suggestion.code, "plaintext");
    assert!(suggestion.text.contains("never switches"));
    assert_eq!(server.connections(), 1, "no second attempt without encryption");
    assert!(
        server.commands().is_empty(),
        "nothing was sent in the clear after the refusal"
    );
    assert_eq!(accounts.summary(id).unwrap().security_profile, "strict");
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_starts_tls_times_out_at_the_tls_phase() {
    let fixture = Fixture::new();
    // The other end stays open and silent.
    let (client, _held_open) = tokio::io::duplex(1024);
    let network = FakeNetwork::dialling([Dial::Stream(client)]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "mail.mute.example", strict(IMPLICIT));
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Tls, "tls_timed_out");
    assert!(report.failure.unwrap().message.contains("30 seconds"));
}

#[tokio::test]
async fn a_microsoft_account_passes_every_phase_up_to_sign_in_and_says_what_is_missing() {
    let fixture = Fixture::new();
    let server = TestServer::start(Prelude::Implicit, modern(&pki().good)).await;
    let network = leading_to(&server, 1);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = AccountId::new_random();
    accounts
        .create(
            NewAccount {
                id,
                display_name: "Work".to_owned(),
                email_label: None,
                host: "localhost".to_owned(),
                port: None,
                security: strict(IMPLICIT),
                username: "ada@example.com".to_owned(),
                auth: AuthMode::MicrosoftOAuth {
                    tenant_id: None,
                    client_id: None,
                },
                secret: SecretStorage::SessionOnly,
            },
            None,
        )
        .unwrap();

    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(
        &report,
        ConnectionPhase::Authentication,
        "microsoft_sign_in_not_available",
    );
    let failure = report.failure.as_ref().unwrap();
    assert!(failure.message.contains("cannot do that yet"), "{}", failure.message);
    assert!(failure.message.contains("later version"), "{}", failure.message);
    // No sign-in was attempted: only the goodbye reached the server.
    assert_eq!(server.commands(), ["LOGOUT"]);
}

/// A27: a certificate that fails its check stops the connection and is
/// shown; pinning it makes the connection work; another certificate later
/// stops it again. Never more than one attempt per test.
async fn pin_then_swap(bad: &tls_support::Leaf, expected_problem: &str) {
    let fixture = Fixture::new();
    let server = TestServer::start(Prelude::Implicit, modern(bad)).await;
    let renewed = TestServer::start(Prelude::Implicit, modern(&pki().renewed)).await;
    let network = FakeNetwork::dialling([
        Dial::Server(server.addr),
        Dial::Server(server.addr),
        Dial::Server(server.addr),
        Dial::Server(renewed.addr),
        Dial::Server(renewed.addr),
    ]);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "localhost", strict(IMPLICIT));
    let fingerprint = bad.fingerprint();

    // 1. The check fails; the report shows the certificate and why.
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Tls, "certificate_rejected");
    let failure = report.failure.as_ref().unwrap();
    assert!(
        failure.certificate_problems.contains(&expected_problem),
        "{:?}",
        failure.certificate_problems
    );
    let shown = failure.certificate.as_ref().expect("the certificate is shown");
    assert_eq!(shown.sha256_fingerprint, fingerprint.to_string());
    assert!(shown.subject.contains("localhost"));
    assert!(!shown.issuer.is_empty() && !shown.not_before.is_empty() && !shown.not_after.is_empty());
    assert_eq!(failure.suggestion.as_ref().unwrap().code, "pin_certificate");
    assert_eq!(server.connections(), 1);
    assert!(
        server.commands().is_empty(),
        "no IMAP command, so no password, was sent"
    );

    // 2. The pinning step looks at the certificate without credentials.
    let inspection = service.inspect_certificate(id).await.unwrap();
    assert!(!inspection.accepted);
    assert_eq!(
        inspection.pinnable_fingerprint.as_deref(),
        Some(&*fingerprint.to_string())
    );
    assert_eq!(
        inspection.certificate.as_ref().unwrap().sha256_fingerprint,
        fingerprint.to_string()
    );
    assert!(server.commands().is_empty());
    assert_eq!(
        accounts.summary(id).unwrap().security_profile,
        "strict",
        "looking pins nothing"
    );

    // 3. The person accepts it; the connection now works and says how.
    accounts.pin_certificate(id, fingerprint).unwrap();
    let report = service.test_connection(id).await.unwrap();
    assert!(report.succeeded, "{:?}", report.failure);
    assert_eq!(report.account.security_profile, "pinned");
    assert_eq!(report.security.as_ref().unwrap().profile, "pinned");

    // 4. The server presents another certificate, even a perfectly valid
    //    one: the connection stops and nothing is sent.
    let report = service.test_connection(id).await.unwrap();
    assert_failed_at(&report, ConnectionPhase::Tls, "certificate_changed");
    let failure = report.failure.as_ref().unwrap();
    assert_eq!(failure.suggestion.as_ref().unwrap().code, "review_changed_certificate");
    assert_eq!(failure.pinned_fingerprint.as_deref(), Some(&*fingerprint.to_string()));
    assert_eq!(
        failure.certificate.as_ref().unwrap().sha256_fingerprint,
        pki().renewed.fingerprint().to_string()
    );
    assert_eq!(renewed.connections(), 1);
    assert!(renewed.commands().is_empty());

    // 5. The pinning step offers the new certificate for review.
    let inspection = service.inspect_certificate(id).await.unwrap();
    assert_eq!(
        inspection.pinnable_fingerprint.as_deref(),
        Some(&*pki().renewed.fingerprint().to_string())
    );
    assert_eq!(network.attempts(), 5);
}

#[tokio::test]
async fn a_self_signed_certificate_is_shown_pinned_and_a_swap_stops_the_connection() {
    pin_then_swap(&pki().self_signed, "self_signed").await;
}

#[tokio::test]
async fn an_expired_certificate_is_shown_pinned_and_a_swap_stops_the_connection() {
    pin_then_swap(&pki().expired, "expired").await;
}

#[tokio::test]
async fn an_accepted_certificate_leaves_nothing_to_pin() {
    let fixture = Fixture::new();
    let server = TestServer::start(Prelude::Implicit, modern(&pki().good)).await;
    let network = leading_to(&server, 2);
    let tls = tls();
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "localhost", strict(IMPLICIT));
    let inspection = service.inspect_certificate(id).await.unwrap();
    assert!(inspection.accepted);
    assert!(inspection.failure.is_none() && inspection.pinnable_fingerprint.is_none());
    assert_eq!(
        inspection.certificate.unwrap().sha256_fingerprint,
        pki().good.fingerprint().to_string()
    );
    assert!(server.commands().is_empty());

    // A plaintext account has no certificate at all.
    let plain = TestServer::start(Prelude::Plain, tls_support::ServerTls::None).await;
    let network = leading_to(&plain, 1);
    services!(fixture, network, tls => accounts, service);
    let id = add(&accounts, "localhost", plaintext());
    let inspection = service.inspect_certificate(id).await.unwrap();
    assert!(inspection.accepted && inspection.certificate.is_none());
}

#[cfg(feature = "legacy-tls")]
mod legacy {
    use super::*;
    use openssl::ssl::SslVersion;
    use tls_support::legacy;
    use tls_support::openssl_servers::{Old, openssl_server, rsa_pki};

    fn tls10_server() -> tls_support::ServerTls {
        openssl_server(
            &rsa_pki().good,
            Old {
                only: Some(SslVersion::TLS1),
                ..Old::default()
            },
        )
    }

    /// A25 and SEC-1: Strict against a TLS 1.0 server fails naming Legacy
    /// TLS after exactly one connection; nothing weaker is tried. After
    /// the person opts in, it works and the report records the profile.
    #[tokio::test]
    async fn a_tls_1_0_server_is_named_by_strict_in_one_attempt_and_reached_after_opting_in() {
        let fixture = Fixture::new();
        let server = TestServer::start(Prelude::Implicit, tls10_server()).await;
        let network = leading_to(&server, 2);
        let tls = tls();
        services!(fixture, network, tls => accounts, service);
        let id = add(&accounts, "localhost", strict(IMPLICIT));

        let report = service.test_connection(id).await.unwrap();
        assert_failed_at(&report, ConnectionPhase::Tls, "tls_version_too_old");
        let failure = report.failure.as_ref().unwrap();
        assert!(failure.message.contains("Legacy TLS"), "{}", failure.message);
        let suggestion = failure.suggestion.as_ref().unwrap();
        assert_eq!(suggestion.code, "legacy_tls");
        assert!(suggestion.text.contains("never switches"));
        assert_eq!(server.connections(), 1, "exactly one connection attempt");
        assert_eq!(network.attempts(), 1);
        assert!(server.commands().is_empty());
        assert_eq!(
            accounts.summary(id).unwrap().security_profile,
            "strict",
            "the profile is untouched"
        );

        // The person opts in (the acknowledgement is theirs to give).
        let account = accounts.account(id).unwrap();
        accounts
            .edit(
                NewAccount {
                    id,
                    display_name: account.display_name().to_owned(),
                    email_label: None,
                    host: account.host().to_string(),
                    port: Some(account.port()),
                    security: legacy(IMPLICIT, CertificateCheck::TrustStore),
                    username: account.username().to_owned(),
                    auth: AuthMode::Password,
                    secret: SecretStorage::SessionOnly,
                },
                None,
            )
            .unwrap();
        let report = service.test_connection(id).await.unwrap();
        assert!(report.succeeded, "{:?}", report.failure);
        assert_eq!(report.account.security_profile, "legacy_tls");
        assert!(report.account.weak_security);
        assert!(report.account.exposure.unwrap().contains("known to be breakable"));
        let security = report.security.as_ref().unwrap();
        assert_eq!(security.profile, "legacy_tls");
        assert_eq!(security.tls_version.as_deref(), Some("TLS 1.0"));
        assert_eq!(security.tls_library.as_deref(), Some("OpenSSL"));
        assert_eq!(server.connections(), 2);
    }

    #[tokio::test]
    async fn the_diagnostic_reports_what_an_old_server_offers_and_sends_no_credentials() {
        let fixture = Fixture::new();
        let server = TestServer::start(Prelude::Implicit, tls10_server()).await;
        let network = leading_to(&server, 1);
        let tls = tls();
        services!(fixture, network, tls => accounts, service);
        let id = add(&accounts, "localhost", strict(IMPLICIT));

        let diagnosis = service.diagnose_legacy_tls(id).await.unwrap();
        assert_eq!(diagnosis.tls_version, "TLS 1.0");
        assert!(diagnosis.needs_legacy_tls);
        assert!(!diagnosis.cipher_suite.is_empty());
        assert!(diagnosis.certificate_problems.is_empty());
        assert_eq!(
            diagnosis.certificate.as_ref().unwrap().sha256_fingerprint,
            rsa_pki().good.fingerprint().to_string()
        );
        assert_eq!(diagnosis.account.security_profile, "strict");
        assert_eq!(
            accounts.summary(id).unwrap().security_profile,
            "strict",
            "nothing was changed"
        );
        // Give the server a moment to notice the closed connection.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            server.commands().is_empty(),
            "no IMAP command and no credentials were sent"
        );
        assert_eq!(server.connections(), 1);
        assert_no_canary(&diagnosis);
    }

    #[tokio::test]
    async fn the_diagnostic_reports_a_bad_certificate_and_fails_cleanly_when_nothing_answers() {
        let fixture = Fixture::new();
        let server = TestServer::start(
            Prelude::StartTls,
            openssl_server(&rsa_pki().self_signed, Old::default()),
        )
        .await;
        let network = FakeNetwork::dialling([Dial::Server(server.addr), Dial::Refused]);
        let tls = tls();
        services!(fixture, network, tls => accounts, service);
        // A plaintext account on port 143: the port decides on STARTTLS.
        let id = add(&accounts, "localhost", plaintext());
        let diagnosis = service.diagnose_legacy_tls(id).await.unwrap();
        assert!(!diagnosis.needs_legacy_tls);
        assert_eq!(diagnosis.certificate_problems, ["self_signed"]);

        let Err(ConnectionError::Failed(failure)) = service.diagnose_legacy_tls(id).await else {
            panic!("a refused connection cannot be diagnosed");
        };
        assert_eq!(failure.phase(), ConnectionPhase::Tcp);
    }

    #[tokio::test]
    async fn a_diagnostic_handshake_that_fails_is_a_tls_failure_without_a_suggestion() {
        let fixture = Fixture::new();
        // The server does not speak TLS at all.
        let server = TestServer::start(Prelude::Plain, tls_support::ServerTls::None).await;
        let network = leading_to(&server, 1);
        let tls = tls();
        services!(fixture, network, tls => accounts, service);
        let id = add(&accounts, "localhost", strict(IMPLICIT));
        let Err(ConnectionError::Failed(failure)) = service.diagnose_legacy_tls(id).await else {
            panic!("a plain server cannot complete a handshake");
        };
        assert_eq!(failure.phase(), ConnectionPhase::Tls);
        assert_eq!(failure.suggestion(), ProfileSuggestion::NoProfileHelps);
    }

    #[tokio::test(start_paused = true)]
    async fn a_diagnostic_handshake_that_never_answers_times_out() {
        let fixture = Fixture::new();
        let (client, _held_open) = tokio::io::duplex(1024);
        let network = FakeNetwork::dialling([Dial::Stream(client)]);
        let tls = tls();
        services!(fixture, network, tls => accounts, service);
        let id = add(&accounts, "mail.mute.example", strict(IMPLICIT));
        let Err(ConnectionError::Failed(failure)) = service.diagnose_legacy_tls(id).await else {
            panic!("a silent server cannot be diagnosed");
        };
        assert!(matches!(failure.cause(), ConnectionCause::TlsTimedOut { seconds: 30 }));
    }
}
