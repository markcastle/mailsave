//! Backup against a real mail server: the local, throwaway Dovecot of
//! `tests/servers/dovecot` (acceptance tests A02, A07, A21 and A22 for
//! backup).
//!
//! These tests need that server, so they are marked `#[ignore]`: a plain
//! `cargo test` reports them as ignored, never as passed. Run them with:
//!
//! ```text
//! sudo tests/servers/dovecot/start.sh
//! MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test backup_dovecot -- --ignored
//! ```
//!
//! What makes them evidence and not a mirror of the code under test:
//!
//! - The mailbox is put on the server by `common/corpus.rs` with a few
//!   lines of raw IMAP that share nothing with MailSave's adapter, and the
//!   "truth" an archive is compared with is read back the same way.
//! - Archived messages are read from the archive's `.eml` files with
//!   `std::fs` and hashed with the `sha2` crate directly.
//! - That MailSave only read is checked from the server's side: Dovecot
//!   writes every session's commands to a log, and the tests read the logs
//!   of exactly the sessions MailSave opened.
//!
//! Only the loopback server is contacted, with synthetic users and mail.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "common/corpus.rs"]
mod corpus;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use corpus::{CorpusFolder, RawImap, Truth, as_dovecot_stores, commands_in, session_logs};
use mailsave_core::accounts::{Account, AccountServiceError, AuthMode, NewAccount, SecretStorage};
use mailsave_core::archive::{ArchiveReader, FsArchiveReader, SourcePresence};
use mailsave_core::backup::{
    AccountConnector, BackupLimits, BackupOptions, BackupOutcome, BackupReport, BackupRequest, BackupService,
    FolderSelection, NoEvents, RetryPolicy, Runtime, StopSignal, SystemTime,
};
use mailsave_core::clock::{Clock, SystemClock};
use mailsave_core::connection::{ConnectOptions, Connector, SecretSource, SystemNetwork};
use mailsave_core::credentials::Secret;
use mailsave_core::ids::AccountId;
use mailsave_core::jobs::JobState;
use mailsave_core::persistence::AppDatabase;
use mailsave_core::security::{PlaintextAcknowledgement, SecurityProfile};
use mailsave_core::tls::TlsBackends;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const IGNORED: &str = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then \
                       MAILSAVE_TEST_DOVECOT=127.0.0.1:11143";
const SEED: u64 = 0x4d61_696c_5361_7665;

fn server() -> String {
    std::env::var("MAILSAVE_TEST_DOVECOT")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| panic!("{IGNORED}"))
}

fn run_dir() -> PathBuf {
    PathBuf::from(std::env::var("MAILSAVE_TEST_DOVECOT_DIR").unwrap_or_else(|_| "/tmp/mailsave-test-dovecot".into()))
}

fn password(user: &str) -> String {
    format!("{user}-synthetic-pass")
}

/// A saved account for `user` on `address`, on the Plaintext profile: the
/// test server has no TLS, and TLS has its own tests.
fn account(user: &str, address: &str) -> Account {
    let (host, port) = address.rsplit_once(':').unwrap();
    Account::new(NewAccount {
        id: AccountId::new_random(),
        display_name: user.to_owned(),
        email_label: None,
        host: host.to_owned(),
        port: Some(port.parse().unwrap()),
        security: SecurityProfile::Plaintext {
            acknowledgement: PlaintextAcknowledgement::given_by_user(SystemClock.now()),
        },
        username: user.to_owned(),
        auth: AuthMode::Password,
        secret: SecretStorage::SessionOnly,
    })
    .unwrap()
}

struct Password(String);

impl SecretSource for Password {
    fn secret_for(&self, _account: &Account) -> Result<Secret, AccountServiceError> {
        Ok(Secret::new(self.0.clone()))
    }
}

struct World {
    dir: tempfile::TempDir,
    database: AppDatabase,
    account: Account,
    user: &'static str,
    connect: ConnectOptions,
    options: BackupOptions,
}

impl World {
    fn new(user: &'static str, address: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let database = AppDatabase::open(&dir.path().join("data"), Box::new(SystemClock)).unwrap();
        Self {
            dir,
            database,
            account: account(user, address),
            user,
            connect: ConnectOptions::default(),
            options: BackupOptions::default(),
        }
    }

    fn archive(&self) -> PathBuf {
        self.dir.path().join("Backup.mailarc")
    }

    async fn backup(&self) -> BackupOutcome {
        let tls = TlsBackends::new().unwrap();
        let connector = Connector::new(&SystemNetwork, &tls, self.connect.clone());
        let secrets = Password(password(self.user));
        let mut source = AccountConnector::new(&connector, self.account.clone(), &secrets);
        let service =
            BackupService::new(&self.database, &self.dir.path().join("data"), &SystemClock).with_options(self.options);
        service
            .backup(
                &self.account,
                &BackupRequest {
                    archive_path: self.archive(),
                    selection: FolderSelection::AllSelectable,
                    limits: BackupLimits::default(),
                },
                Runtime {
                    connector: &mut source,
                    time: &mut SystemTime::new(),
                    stop: &StopSignal::new(),
                },
                &mut NoEvents,
            )
            .await
            .unwrap()
    }
}

fn completed(outcome: &BackupOutcome) -> &BackupReport {
    assert_eq!(
        outcome.job.state,
        JobState::Completed,
        "{:?}",
        outcome.job.error_message
    );
    outcome.report.as_ref().unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the server holds, folder by folder (by wire name), read raw.
fn truth_of(raw: &mut RawImap, corpus: &[CorpusFolder]) -> BTreeMap<String, Vec<Truth>> {
    corpus
        .iter()
        .map(|folder| (folder.display_name.to_owned(), raw.truth(folder.wire_name)))
        .collect()
}

/// Compares the archive with the server's truth: every occurrence, exact
/// bytes (by SHA-256 and byte for byte, read from the `.eml` file itself),
/// flags and multiplicity. Returns how many occurrences were compared.
fn assert_archive_holds(archive: &Path, truth: &BTreeMap<String, Vec<Truth>>) -> usize {
    let reader = FsArchiveReader::open(archive).unwrap();
    let account = reader.accounts().unwrap().remove(0);
    let folders = reader.folders(account.id()).unwrap();
    let mut compared = 0;
    for (name, expected) in truth {
        let folder = folders
            .iter()
            .find(|folder| &folder.display_name == name)
            .unwrap_or_else(|| panic!("the archive has no folder \"{name}\""));
        let present: Vec<_> = reader
            .messages(folder.id, None, 1_000_000)
            .unwrap()
            .into_iter()
            .filter(|message| message.source_presence == SourcePresence::Present)
            .collect();
        assert_eq!(present.len(), expected.len(), "occurrences in \"{name}\"");
        let mut local_uids: Vec<u32> = present.iter().map(|message| message.local_uid.get()).collect();
        local_uids.dedup();
        assert_eq!(
            local_uids.len(),
            present.len(),
            "every occurrence has its own local UID"
        );
        for wanted in expected {
            let stored = present
                .iter()
                .find(|message| message.source.uid.get() == wanted.uid)
                .unwrap_or_else(|| panic!("UID {} of \"{name}\" is not archived", wanted.uid));
            let hash = stored.object_hash.to_hex();
            assert_eq!(
                hash,
                sha256_hex(&wanted.bytes),
                "SHA-256 of UID {} in \"{name}\"",
                wanted.uid
            );
            // The file itself, read without MailSave.
            let file = archive.join("objects").join(&hash[..2]).join(format!("{hash}.eml"));
            let bytes = std::fs::read(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
            assert!(bytes == wanted.bytes, "bytes of UID {} in \"{name}\"", wanted.uid);
            let mut flags: Vec<String> = stored
                .flags
                .iter()
                .filter(|flag| !flag.eq_ignore_ascii_case("\\Recent"))
                .map(str::to_owned)
                .collect();
            flags.sort();
            assert_eq!(flags, wanted.flags, "flags of UID {} in \"{name}\"", wanted.uid);
            compared += 1;
        }
    }
    compared
}

/// A22 from the server's side: every command in the given session logs is
/// a reading command. Returns the commands with their lines.
fn assert_sessions_only_read(logs: &[PathBuf]) -> Vec<(String, String)> {
    assert!(!logs.is_empty(), "MailSave's sessions left no log on the server");
    let mut all = Vec::new();
    for log in logs {
        for (verb, line) in commands_in(log) {
            assert!(
                corpus::READING_COMMANDS.contains(&verb.as_str()),
                "MailSave sent {verb} ({line}), which is not a reading command; see {}",
                log.display()
            );
            all.push((verb, line));
        }
    }
    all
}

fn new_logs(before: &[PathBuf], user: &str) -> Vec<PathBuf> {
    session_logs(&run_dir(), user)
        .into_iter()
        .filter(|log| !before.contains(log))
        .collect()
}

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn a02_a21_a22_the_synthetic_mailbox_is_backed_up_exactly_and_reruns_record_only_changes() {
    const USER: &str = "carol";
    let address = server();
    let corpus = corpus::corpus(SEED);
    let total: usize = corpus.iter().map(|folder| folder.messages.len()).sum();
    assert!(
        total > 1000,
        "A02 asks for more than 1,000 messages; the corpus has {total}"
    );

    // Put the corpus on the server and read the truth back, without MailSave.
    let mut raw = RawImap::sign_in(&address, USER, &password(USER));
    raw.empty_the_account();
    raw.load(&corpus);
    let truth = truth_of(&mut raw, &corpus);

    // The corpus arrived as sent, apart from the rewrites Dovecot is known for.
    let mut rewritten = 0;
    for folder in &corpus {
        let on_server = &truth[folder.display_name];
        assert_eq!(on_server.len(), folder.messages.len(), "{}", folder.display_name);
        for (sent, stored) in folder.messages.iter().zip(on_server) {
            if sent.server_rewrites {
                rewritten += 1;
                assert!(
                    stored.bytes != sent.bytes,
                    "Dovecot was expected to rewrite this message"
                );
                assert!(
                    stored.bytes == as_dovecot_stores(&sent.bytes),
                    "bare LF to CRLF, NUL to 0x80"
                );
            } else {
                assert!(
                    stored.bytes == sent.bytes,
                    "a message in {} changed on the server",
                    folder.display_name
                );
            }
            let mut flags: Vec<String> = sent.flags.iter().map(|flag| (*flag).to_owned()).collect();
            flags.sort();
            assert_eq!(stored.flags, flags);
            assert_eq!(stored.internal_date, corpus::imap_date(sent.internal_date));
        }
    }
    assert_eq!(rewritten, 2, "the bare-LF message and the NUL message");

    // ---- A02: the first backup ----
    let world = World::new(USER, &address);
    let logs_before = session_logs(&run_dir(), USER);
    let outcome = world.backup().await;
    let report = completed(&outcome);
    assert_eq!(report.totals.stored as usize, total);
    assert_eq!(report.totals.discovered as usize, total);
    assert_eq!((report.totals.failed, report.totals.vanished), (0, 0));
    assert!(report.archive_complete);
    assert!(report.commands.read_only);
    let verification = report.verification.as_ref().unwrap();
    assert_eq!(verification.messages_checked as usize, total);
    assert_eq!(verification.messages_intact as usize, total);
    assert_eq!(report.security_profile, "plaintext");
    assert!(!report.recommendations.is_empty(), "SEC-6 after a Plaintext transfer");
    println!(
        "first backup: {total} messages, {} bytes in {} s",
        report.totals.bytes_stored, report.seconds_elapsed
    );

    assert_eq!(assert_archive_holds(&world.archive(), &truth), total);

    // Folder structure, names and dates.
    let reader = FsArchiveReader::open(&world.archive()).unwrap();
    let archived_account = reader.accounts().unwrap().remove(0);
    let folders = reader.folders(archived_account.id()).unwrap();
    for folder in &corpus {
        let stored = folders
            .iter()
            .find(|candidate| candidate.display_name == folder.display_name)
            .unwrap_or_else(|| panic!("no archived folder {}", folder.display_name));
        assert_eq!(
            stored.wire_name.as_bytes(),
            folder.wire_name.as_bytes(),
            "the exact wire name is kept"
        );
        assert_eq!(stored.delimiter, Some('/'));
        let messages = reader.messages(stored.id, None, 1_000_000).unwrap();
        for (sent, archived) in folder.messages.iter().zip(&messages) {
            assert_eq!(archived.internal_date.at.unix_seconds(), sent.internal_date);
            assert_eq!(archived.internal_date.origin.as_str(), "server");
        }
    }
    let role = |name: &str| {
        folders
            .iter()
            .find(|folder| folder.display_name == name)
            .unwrap()
            .special_use
    };
    assert_eq!(role("Sent").map(|role| role.as_str()), Some("sent"));
    assert_eq!(role("Trash").map(|role| role.as_str()), Some("trash"));
    assert_eq!(role("Junk").map(|role| role.as_str()), Some("junk"));
    // Identical bytes are stored once: five newsletters, one object.
    let (objects, _) = reader.object_totals().unwrap();
    assert!((objects as usize) < total, "{objects} objects for {total} occurrences");
    assert!(reader.verify(&mut |_| {}).unwrap().is_clean());
    drop(reader);

    // A22, from the server's side.
    let first_logs = new_logs(&logs_before, USER);
    let commands = assert_sessions_only_read(&first_logs);
    assert!(
        commands
            .iter()
            .any(|(verb, line)| verb == "UID FETCH" && line.contains("BODY.PEEK[]"))
    );
    assert!(
        commands.iter().all(|(_, line)| !line.contains("BODY[]")),
        "only PEEK is ever asked for"
    );
    // Reading changed nothing on the server: not a flag, not a byte.
    assert!(truth_of(&mut raw, &corpus) == truth, "the backup changed the mailbox");

    // ---- A rerun with no changes stores nothing and fetches no message ----
    let logs_before = session_logs(&run_dir(), USER);
    let outcome = world.backup().await;
    let report = completed(&outcome);
    assert_eq!(report.totals.stored, 0);
    assert_eq!(report.totals.already_present as usize, total);
    assert_eq!(
        report.totals.flags_updated, 0,
        "a flag change that is only \\Recent is not one"
    );
    let commands = assert_sessions_only_read(&new_logs(&logs_before, USER));
    assert!(
        commands.iter().all(|(_, line)| !line.contains("BODY")),
        "no message was fetched again"
    );

    // ---- A21: add, flag and delete on the server, then rerun ----
    let inbox = &truth["INBOX"];
    let (flagged_uid, deleted_uid) = (inbox[10].uid, inbox[20].uid);
    let deleted_bytes = inbox[20].bytes.clone();
    raw.append(
        "INBOX",
        "",
        b"Subject: arrived later\r\n\r\nnew since the last backup\r\n",
    );
    raw.append("Gr&APwA3w-e", "\\Seen", b"Subject: auch neu\r\n\r\nnoch eine\r\n");
    raw.set_flags("INBOX", flagged_uid, "\\Seen \\Flagged $Later");
    raw.delete("INBOX", deleted_uid);
    let changed_truth = truth_of(&mut raw, &corpus);

    let logs_before = session_logs(&run_dir(), USER);
    let outcome = world.backup().await;
    let report = completed(&outcome);
    assert_eq!(report.totals.stored, 2, "only the two new messages");
    assert_eq!(
        report.totals.flags_updated, 1,
        "only the one message whose flags changed"
    );
    let inbox_report = report
        .folders
        .iter()
        .find(|folder| folder.display_name == "INBOX")
        .unwrap();
    assert_eq!(inbox_report.archived_but_gone_from_server, Some(1));
    let commands = assert_sessions_only_read(&new_logs(&logs_before, USER));
    assert_eq!(
        commands.iter().filter(|(_, line)| line.contains("BODY.PEEK[]")).count(),
        2,
        "exactly the two new messages were fetched"
    );
    assert_eq!(assert_archive_holds(&world.archive(), &changed_truth), total + 1);

    // RR-3: the message deleted on the server is still in the archive.
    let reader = FsArchiveReader::open(&world.archive()).unwrap();
    let archived_account = reader.accounts().unwrap().remove(0);
    let inbox_folder = reader
        .folders(archived_account.id())
        .unwrap()
        .into_iter()
        .find(|folder| folder.display_name == "INBOX")
        .unwrap();
    let all = reader.messages(inbox_folder.id, None, 1_000_000).unwrap();
    let gone: Vec<_> = all
        .iter()
        .filter(|message| message.source_presence == SourcePresence::Absent)
        .collect();
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].source.uid.get(), deleted_uid);
    assert!(reader.read_object(&gone[0].object_hash, 1 << 26).unwrap() == deleted_bytes);
    let flagged = all
        .iter()
        .find(|message| message.source.uid.get() == flagged_uid)
        .unwrap();
    assert!(flagged.flags.contains("$Later") && flagged.flags.contains("\\Flagged"));
    assert!(reader.verify(&mut |_| {}).unwrap().is_clean());
    assert_eq!(reader.runs().unwrap().len(), 3);
}

/// What the proxy does to one connection.
#[derive(Debug, Clone, Copy)]
enum Fault {
    /// Pass everything through.
    None,
    /// After this many bytes from the server, close both directions.
    CutAfter(usize),
    /// After this many bytes from the server, pass nothing more and keep
    /// the connection open: a stall.
    StallAfter(usize),
    /// After this many bytes from the server, tell the client the stream
    /// has ended, while the server side stays open.
    TruncateAfter(usize),
}

/// A TCP proxy in front of the server that breaks connections on purpose.
struct FaultProxy {
    address: String,
    connections: Arc<AtomicUsize>,
}

impl FaultProxy {
    async fn start(upstream: String, faults: Vec<Fault>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let connections = Arc::new(AtomicUsize::new(0));
        tokio::spawn({
            let connections = connections.clone();
            async move {
                loop {
                    let Ok((client, _)) = listener.accept().await else {
                        break;
                    };
                    let index = connections.fetch_add(1, Ordering::SeqCst);
                    let fault = faults.get(index).copied().unwrap_or(Fault::None);
                    let upstream = upstream.clone();
                    tokio::spawn(async move {
                        let Ok(server) = TcpStream::connect(&upstream).await else {
                            return;
                        };
                        relay(client, server, fault).await;
                    });
                }
            }
        });
        Self { address, connections }
    }
}

async fn relay(client: TcpStream, server: TcpStream, fault: Fault) {
    let (mut from_client, mut to_client) = client.into_split();
    let (mut from_server, mut to_server) = server.into_split();
    let upward = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut from_client, &mut to_server).await;
    });
    let limit = match fault {
        Fault::None => usize::MAX,
        Fault::CutAfter(n) | Fault::StallAfter(n) | Fault::TruncateAfter(n) => n,
    };
    let mut passed = 0usize;
    let mut buffer = vec![0u8; 16 * 1024];
    while let Ok(read) = from_server.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        let allowed = read.min(limit - passed);
        if to_client.write_all(&buffer[..allowed]).await.is_err() {
            break;
        }
        passed += allowed;
        if passed >= limit {
            match fault {
                Fault::None | Fault::CutAfter(_) => break,
                Fault::TruncateAfter(_) => {
                    let _ = to_client.shutdown().await;
                    // Keep the server side open for a while, as a broken
                    // middlebox would.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    break;
                }
                Fault::StallAfter(_) => {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    break;
                }
            }
        }
    }
    upward.abort();
}

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn a07_a_connection_cut_stalled_and_truncated_mid_message_still_gives_exact_bytes_and_leaves_seen_alone() {
    const USER: &str = "erin";
    let address = server();
    // Thirty messages of about 20 KB, half of them unread.
    let messages: Vec<corpus::CorpusMessage> = (0..30)
        .map(|n| corpus::CorpusMessage {
            bytes: format!(
                "Subject: fault test {n}\r\nMessage-ID: <fault-{n}@example.test>\r\n\r\n{}\r\n",
                format!("{n:04} the quick brown fox jumps over the lazy dog\r\n").repeat(400)
            )
            .into_bytes(),
            flags: if n % 2 == 0 { vec!["\\Seen"] } else { vec![] },
            internal_date: 1_600_000_000 + n,
            server_rewrites: false,
        })
        .collect();
    let folders = vec![CorpusFolder {
        display_name: "INBOX",
        wire_name: "INBOX",
        messages,
    }];
    let mut raw = RawImap::sign_in(&address, USER, &password(USER));
    raw.empty_the_account();
    raw.load(&folders);
    let truth = truth_of(&mut raw, &folders);
    let unread_before = truth["INBOX"]
        .iter()
        .filter(|message| !message.flags.contains(&"\\Seen".to_owned()))
        .count();
    assert_eq!(unread_before, 15);

    // Connection 0 plans. Connection 1 is cut in the middle of a message
    // literal, connection 2 stalls in the middle of one, connection 3 ends
    // early in the middle of one. Connection 4 is left alone.
    let proxy = FaultProxy::start(
        address.clone(),
        vec![
            Fault::None,
            Fault::CutAfter(150_000),
            Fault::StallAfter(100_000),
            Fault::TruncateAfter(70_000),
        ],
    )
    .await;
    let mut world = World::new(USER, &proxy.address);
    // A stall is noticed after two seconds without a byte, not two minutes.
    world.connect.session.body_idle_timeout = Duration::from_secs(2);
    world.options.retry = RetryPolicy {
        base_delay: Duration::from_millis(50),
        ..RetryPolicy::default()
    };
    let logs_before = session_logs(&run_dir(), USER);
    let outcome = world.backup().await;
    let report = completed(&outcome);
    assert_eq!(report.totals.stored, 30);
    assert_eq!(report.totals.failed, 0);
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 5, "one to plan, four to run");
    assert_eq!(report.connection.connections, 4);
    assert_eq!(report.connection.retries, 3, "each fault cost one repeated read");
    println!("A07: {:?}", report.connection);

    // Correct bytes for every message, the three that were cut included.
    assert_eq!(assert_archive_holds(&world.archive(), &truth), 30);
    let reader = FsArchiveReader::open(&world.archive()).unwrap();
    assert!(reader.verify(&mut |_| {}).unwrap().is_clean());
    assert!(reader.verify(&mut |_| {}).unwrap().orphans.is_empty());

    // The source is exactly as it was: `\Seen` unchanged on every message.
    assert!(
        truth_of(&mut raw, &folders) == truth,
        "the server's flags or bytes changed"
    );
    assert_sessions_only_read(&new_logs(&logs_before, USER));
}
