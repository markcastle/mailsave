//! The `mailsave` program end to end against a real mail server: the local,
//! throwaway Dovecot of `tests/servers/dovecot`.
//!
//! These tests need that server, so they are marked `#[ignore]`: a plain
//! `cargo test` reports them as ignored, never as passed. Run them with:
//!
//! ```text
//! tests/servers/dovecot/start.sh
//! MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_dovecot -- --ignored
//! ```
//!
//! CI does that in its `mail-server` job. Only that loopback server is
//! contacted, with the two synthetic users the start script creates. The
//! program under test cannot write to a mailbox, so the tests put their
//! mail there with a few lines of raw IMAP (`Seeder`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;

use serde_json::Value;
use support::{Mailsave, assert_read_only, commands_sent};

const IGNORED: &str = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then \
                       MAILSAVE_TEST_DOVECOT=127.0.0.1:11143";
const ALICE_PASSWORD: &str = "alice-synthetic-pass";
const BOB_PASSWORD: &str = "bob-synthetic-pass";

/// The server's host and port. A test that was asked for without a server
/// fails with the reason.
fn server() -> (String, String) {
    let address = std::env::var("MAILSAVE_TEST_DOVECOT")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| panic!("{IGNORED}"));
    let (host, port) = address.rsplit_once(':').expect("MAILSAVE_TEST_DOVECOT is host:port");
    (host.to_owned(), port.to_owned())
}

/// A few lines of raw IMAP for putting test mail on the server.
struct Seeder {
    stream: BufReader<TcpStream>,
    next_tag: u32,
}

impl Seeder {
    fn sign_in(user: &str, password: &str) -> Self {
        let (host, port) = server();
        let stream = TcpStream::connect(format!("{host}:{port}")).expect("the test Dovecot is not reachable");
        let mut seeder = Self {
            stream: BufReader::new(stream),
            next_tag: 0,
        };
        let answer = seeder.command(&format!("LOGIN {user} {password}"));
        assert!(answer.last().unwrap().contains(" OK"), "{answer:?}");
        seeder
    }

    fn send(&mut self, bytes: &[u8]) {
        self.stream.get_mut().write_all(bytes).unwrap();
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.stream.read_line(&mut line).unwrap();
        line.trim_end().to_owned()
    }

    /// Sends one command and returns every line up to its tagged answer.
    fn command(&mut self, text: &str) -> Vec<String> {
        self.next_tag += 1;
        let tag = format!("S{}", self.next_tag);
        self.send(format!("{tag} {text}\r\n").as_bytes());
        self.until(&tag)
    }

    fn until(&mut self, tag: &str) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            let line = self.line();
            let done = line.starts_with(&format!("{tag} "));
            lines.push(line);
            if done {
                return lines;
            }
        }
    }

    /// Makes sure `folder` exists and holds exactly these messages, adding
    /// them only when it is empty, so the tests can be run again against
    /// the same server.
    fn ensure(&mut self, folder: &str, messages: &[&str]) {
        self.command(&format!("CREATE \"{folder}\""));
        let status = self.command(&format!("STATUS \"{folder}\" (MESSAGES)"));
        if !status.iter().any(|line| line.contains("(MESSAGES 0)")) {
            return;
        }
        for message in messages {
            self.next_tag += 1;
            let tag = format!("S{}", self.next_tag);
            self.send(format!("{tag} APPEND \"{folder}\" {{{}}}\r\n", message.len()).as_bytes());
            let go_ahead = self.line();
            assert!(go_ahead.starts_with('+'), "{go_ahead}");
            self.send(message.as_bytes());
            self.send(b"\r\n");
            let answer = self.until(&tag);
            assert!(answer.last().unwrap().contains(" OK"), "{answer:?}");
        }
    }
}

fn message(subject: &str) -> String {
    format!(
        "From: sender@example.com\r\nTo: reader@example.com\r\nSubject: {subject}\r\n\
         Date: Sat, 19 Dec 2026 10:00:00 +0000\r\nMessage-ID: <{subject}@mailsave.test>\r\n\r\n\
         Synthetic test mail for {subject}.\r\n"
    )
}

/// Adds a Plaintext account for a synthetic user. The local Dovecot has no
/// TLS, so Plaintext is the only profile that reaches it.
fn add(mailsave: &Mailsave, name: &str, user: &str) {
    let (host, port) = server();
    let run = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        name,
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        user,
        "--security",
        "plaintext",
        "--accept-plaintext-risk",
        "--do-not-save-password",
    ]);
    assert_eq!(run.code, 0, "{run:?}");
}

fn folder<'a>(report: &'a Value, name: &str) -> Option<&'a Value> {
    report["report"]["folders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|folder| folder["displayName"] == name)
}

/// A01: two password accounts on one server, with separate credentials,
/// each list their own folders. Also A17 (the passwords are in no output
/// and no file) and A22 (read-only commands only) at this layer.
#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a01_two_accounts_on_one_server_each_list_their_own_folders() {
    let first = message("alice-one");
    let second = message("alice-two");
    let third = message("bob-one");
    Seeder::sign_in("alice", ALICE_PASSWORD).ensure("CLI-A01-Alice", &[&first, &second]);
    Seeder::sign_in("bob", BOB_PASSWORD).ensure("CLI-A01-Bob", &[&third]);

    let mailsave = Mailsave::new();
    add(&mailsave, "Alice", "alice");
    add(&mailsave, "Bob", "bob");

    let tested = mailsave.run_with_password(&["--json", "accounts", "test", "Alice"], ALICE_PASSWORD);
    assert_eq!(tested.code, 0, "{tested:?}");
    let report = tested.json();
    assert_eq!(report["report"]["succeeded"], true);
    assert_eq!(report["report"]["account"]["securityProfile"], "plaintext");
    assert!(report["report"]["folderCount"].as_u64().unwrap() >= 5);
    // On an unencrypted link the password itself is kept off the wire.
    assert_eq!(report["report"]["signIn"], "CRAM-MD5");
    assert!(
        report["report"]["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "SPECIAL-USE")
    );
    assert_read_only(&report["report"]);

    let alice = mailsave.run_with_password(&["--json", "folders", "Alice", "--inventory"], ALICE_PASSWORD);
    assert_eq!(alice.code, 0, "{alice:?}");
    let alice = alice.json();
    let bob = mailsave.run_with_password(&["--json", "folders", "Bob", "--inventory"], BOB_PASSWORD);
    assert_eq!(bob.code, 0, "{bob:?}");
    let bob = bob.json();

    // Each account sees its own folder and not the other's.
    let own = folder(&alice, "CLI-A01-Alice").expect("alice's folder");
    assert!(folder(&alice, "CLI-A01-Bob").is_none());
    assert!(folder(&bob, "CLI-A01-Alice").is_none());
    let others = folder(&bob, "CLI-A01-Bob").expect("bob's folder");

    assert_eq!(own["inventory"]["state"], "scanned");
    assert_eq!(own["inventory"]["messages"], 2);
    assert_eq!(own["inventory"]["announcedBytes"], (first.len() + second.len()) as u64);
    assert_eq!(own["inventory"]["readOnlyConfirmed"], true);
    assert!(own["inventory"]["uidValidity"].as_u64().unwrap() > 0);
    assert_eq!(own["wireNameHex"], "434c492d4130312d416c696365");
    assert_eq!(others["inventory"]["messages"], 1);
    assert_eq!(others["inventory"]["announcedBytes"], third.len() as u64);

    // The server's own special-use roles are reported as such.
    let sent = folder(&alice, "Sent").expect("the Sent folder");
    assert_eq!(sent["role"], "sent");
    assert_eq!(sent["roleSource"], "special_use");
    assert_eq!(folder(&alice, "INBOX").unwrap()["selectable"], true);
    assert_eq!(alice["report"]["complete"], true);
    assert_eq!(alice["report"]["security"]["encrypted"], false);

    for report in [&alice, &bob] {
        assert_read_only(&report["report"]);
        let sent = commands_sent(&report["report"]);
        assert!(sent.contains(&"EXAMINE".to_owned()), "{sent:?}");
        assert!(sent.contains(&"UID FETCH".to_owned()), "{sent:?}");
    }

    // The text form names the folder, its count and the profile.
    let text = mailsave.run_with_password(&["folders", "Alice", "--inventory"], ALICE_PASSWORD);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(text.stdout.contains("security profile: Plaintext"), "{text:?}");
    let line = text
        .stdout
        .lines()
        .find(|line| line.contains("CLI-A01-Alice"))
        .expect("the folder is listed");
    assert!(line.contains("2 messages"), "{line}");
    assert!(text.stdout.contains("all read-only"), "{text:?}");

    // One account's password does not open the other.
    let crossed = mailsave.run_with_password(&["--json", "accounts", "test", "Alice"], BOB_PASSWORD);
    assert_eq!(crossed.code, 2, "{crossed:?}");
    assert_eq!(crossed.json()["report"]["failure"]["code"], "authentication_failed");

    mailsave.assert_canary_nowhere(ALICE_PASSWORD);
    mailsave.assert_canary_nowhere(BOB_PASSWORD);
}

/// A26 against a real server with no encryption: refused under the
/// default profile, with Plaintext named as the only way; nothing is sent
/// in the clear until the person chooses and acknowledges it.
#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a26_a_server_without_encryption_is_refused_until_plaintext_is_chosen() {
    let (host, port) = server();
    let mailsave = Mailsave::new();
    let added = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "Alice",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "alice",
        "--connection",
        "starttls",
        "--do-not-save-password",
    ]);
    assert_eq!(added.code, 0, "{added:?}");

    let refused = mailsave.run_with_password(&["--json", "accounts", "test", "Alice"], ALICE_PASSWORD);
    assert_eq!(refused.code, 3, "{refused:?}");
    let report = refused.json();
    assert_eq!(report["report"]["failure"]["phase"], "tls");
    assert_eq!(report["report"]["failure"]["code"], "starttls_not_offered");
    assert_eq!(report["report"]["failure"]["suggestion"]["code"], "plaintext");
    assert_eq!(report["report"]["commands"], Value::Null, "no IMAP session was opened");

    let chosen = mailsave.run(&[
        "accounts",
        "edit",
        "Alice",
        "--security",
        "plaintext",
        "--accept-plaintext-risk",
    ]);
    assert_eq!(chosen.code, 0, "{chosen:?}");
    let passed = mailsave.run_with_password(&["--json", "accounts", "test", "Alice"], ALICE_PASSWORD);
    assert_eq!(passed.code, 0, "{passed:?}");
    let report = passed.json();
    assert_eq!(report["report"]["account"]["securityProfile"], "plaintext");
    assert_eq!(report["report"]["security"]["profile"], "plaintext");
    let listed = mailsave.run(&["accounts", "list"]);
    assert!(
        listed.stdout.contains("Alice  [PLAINTEXT: not encrypted]"),
        "{listed:?}"
    );
    assert!(listed.stdout.contains("Last test: passed"), "{listed:?}");

    mailsave.assert_canary_nowhere(ALICE_PASSWORD);
}
