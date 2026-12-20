//! The IMAP adapter against a real server: a local, throwaway Dovecot.
//!
//! These tests need that server, so they are marked `#[ignore]` and a plain
//! `cargo test` reports them as ignored, not as passed. Start the server
//! with `tests/servers/dovecot/start.sh` and run them with `--ignored`:
//!
//! ```text
//! tests/servers/dovecot/start.sh
//! MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test imap_dovecot -- --ignored
//! ```
//!
//! CI does exactly that in its `mail-server` job. Only that local server is
//! ever contacted, with the synthetic users the start script creates and
//! synthetic mail.
//!
//! The adapter under test cannot write to a mailbox, so the tests seed their
//! mail with a few raw IMAP lines over a plain socket (`Seeder`). Each test
//! seeds its own folders and skips seeding when they exist, so the tests can
//! run in parallel and be re-run against the same server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mailsave_core::archive::{DateOrigin, FolderWireName, SpecialUse};
use mailsave_core::clock::Timestamp;
use mailsave_core::ids::SourceUid;
use mailsave_core::imap::utf7;
use mailsave_core::imap::{
    AuthMechanism, Credentials, FailureScope, FolderListing, FolderRole, ImapConnection, ImapError, MailboxReader,
    MechanismChoice, NameEncoding, NamespaceKind, ReadOnlySession, RemoteFolder, RoleSource, ServerDate,
    SessionOptions, SignIn, fetch_with_seen_check, scan_folder,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufStream};
use tokio::net::TcpStream;

const ALICE: Credentials<'static> = Credentials::Password {
    username: "alice",
    password: "alice-synthetic-pass",
};
const BOB: Credentials<'static> = Credentials::Password {
    username: "bob",
    password: "bob-synthetic-pass",
};
/// The test server is on loopback without TLS; say so, so that the
/// automatic choice is the one a plaintext profile would make.
const AUTO: MechanismChoice = MechanismChoice::Auto { link_encrypted: false };

/// The server's address. A test that was asked for without a server fails
/// with the reason; it never passes without having run.
fn server() -> String {
    match std::env::var("MAILSAVE_TEST_DOVECOT") {
        Ok(address) if !address.is_empty() => address,
        _ => panic!("set MAILSAVE_TEST_DOVECOT=host:port (see tests/servers/dovecot/start.sh)"),
    }
}

fn uid(n: u32) -> SourceUid {
    SourceUid::new(n).unwrap()
}

fn utc(text: &str) -> Timestamp {
    Timestamp::parse_rfc3339(text).unwrap()
}

async fn connect(address: &str, options: SessionOptions) -> ImapConnection {
    let stream = TcpStream::connect(address)
        .await
        .expect("the test Dovecot is not reachable");
    ImapConnection::open(Box::new(stream), options).await.unwrap()
}

async fn sign_in(address: &str, credentials: &Credentials<'_>, options: SessionOptions) -> ReadOnlySession {
    let mut connection = connect(address, options).await;
    connection.authenticate(credentials, AUTO).await.unwrap();
    connection.into_read_only_session().unwrap()
}

fn folder<'a>(listing: &'a FolderListing, display_name: &str) -> &'a RemoteFolder {
    listing
        .folders
        .iter()
        .find(|folder| folder.display_name == display_name)
        .unwrap_or_else(|| {
            let names: Vec<&str> = listing
                .folders
                .iter()
                .map(|folder| folder.display_name.as_str())
                .collect();
            panic!("no folder {display_name:?} among {names:?}")
        })
}

fn has_folder(listing: &FolderListing, display_name: &str) -> bool {
    listing.folders.iter().any(|folder| folder.display_name == display_name)
}

/// The flags without `\Recent`, which is session state and comes and goes.
fn lasting_flags(flags: &mailsave_core::archive::Flags) -> Vec<String> {
    flags.to_vec().into_iter().filter(|flag| flag != "\\Recent").collect()
}

/// A few lines of raw IMAP for putting test mail on the server. Not the
/// adapter under test: it only exists because that adapter cannot write.
struct Seeder {
    stream: BufStream<TcpStream>,
    next_tag: u32,
}

impl Seeder {
    async fn connect(address: &str, credentials: &Credentials<'_>) -> Self {
        let Credentials::Password { username, password } = credentials else {
            panic!("password credentials")
        };
        let stream = BufStream::new(TcpStream::connect(address).await.unwrap());
        let mut seeder = Self { stream, next_tag: 0 };
        // Dovecot's first connection after a start may send a placeholder
        // line before the greeting; reading up to the first tagged line of
        // the LOGIN takes care of both.
        seeder.command(&format!("LOGIN {username} {password}")).await;
        seeder
    }

    /// Sends one command and returns its untagged response lines. Panics
    /// unless the server answers OK.
    async fn command(&mut self, text: &str) -> Vec<String> {
        self.send(text.as_bytes()).await
    }

    async fn send(&mut self, command: &[u8]) -> Vec<String> {
        self.next_tag += 1;
        let tag = format!("S{}", self.next_tag);
        self.stream.write_all(format!("{tag} ").as_bytes()).await.unwrap();
        self.stream.write_all(command).await.unwrap();
        self.stream.write_all(b"\r\n").await.unwrap();
        self.stream.flush().await.unwrap();
        let mut untagged = Vec::new();
        loop {
            let mut line = Vec::new();
            assert!(
                self.stream.read_until(b'\n', &mut line).await.unwrap() > 0,
                "the server closed the connection"
            );
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            if let Some(status) = line.strip_prefix(&format!("{tag} ")) {
                assert!(status.starts_with("OK"), "seeding failed: {line}");
                return untagged;
            }
            untagged.push(line);
        }
    }

    /// True if a folder with this wire name exists.
    async fn exists(&mut self, wire_name: &str) -> bool {
        !self.command(&format!("LIST \"\" \"{wire_name}\"")).await.is_empty()
    }

    async fn create(&mut self, wire_name: &str) {
        self.command(&format!("CREATE \"{wire_name}\"")).await;
    }

    /// Appends a message with a non-synchronising literal (Dovecot
    /// advertises LITERAL+).
    async fn append(&mut self, wire_name: &str, flags: &str, date: &str, message: &[u8]) {
        let mut command =
            format!("APPEND \"{wire_name}\" ({flags}) \"{date}\" {{{}+}}\r\n", message.len()).into_bytes();
        command.extend_from_slice(message);
        self.send(&command).await;
    }

    async fn logout(mut self) {
        self.command("LOGOUT").await;
    }
}

fn wire(text: &str) -> String {
    String::from_utf8(utf7::encode(text)).unwrap()
}

// ----- Acceptance test A01 -----------------------------------------------------------------

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn a01_two_accounts_on_one_server_each_list_their_own_folders() {
    let address = server();
    for (credentials, own) in [(&ALICE, "A01 Alice Only"), (&BOB, "A01 Bob Only")] {
        let mut seeder = Seeder::connect(&address, credentials).await;
        if !seeder.exists(own).await {
            seeder.create(own).await;
        }
        seeder.logout().await;
    }

    let mut alice = sign_in(&address, &ALICE, SessionOptions::default()).await;
    let mut bob = sign_in(&address, &BOB, SessionOptions::default()).await;
    let alice_folders = alice.list_folders().await.unwrap();
    let bob_folders = bob.list_folders().await.unwrap();

    assert!(has_folder(&alice_folders, "A01 Alice Only"));
    assert!(!has_folder(&alice_folders, "A01 Bob Only"));
    assert!(has_folder(&bob_folders, "A01 Bob Only"));
    assert!(!has_folder(&bob_folders, "A01 Alice Only"));
    // Both see their own INBOX and special folders.
    for listing in [&alice_folders, &bob_folders] {
        assert!(has_folder(listing, "INBOX"));
        assert_eq!(
            folder(listing, "Sent").role.map(|role| role.role),
            Some(SpecialUse::Sent)
        );
    }

    // The two sessions are independent: one logging out leaves the other usable.
    alice.logout().await.unwrap();
    bob.keepalive().await.unwrap();
    bob.logout().await.unwrap();
    for session in [&alice, &bob] {
        assert!(session.audit().source_violations().is_empty());
    }
    // Dovecot sends the capabilities with the sign-in's OK, so none are asked for.
    assert_eq!(alice.audit().verbs(), ["AUTHENTICATE", "NAMESPACE", "LIST", "LOGOUT"]);
    assert_eq!(
        bob.audit().verbs(),
        ["AUTHENTICATE", "NAMESPACE", "LIST", "NOOP", "LOGOUT"]
    );
}

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn a01_one_accounts_password_does_not_open_the_other_account() {
    let address = server();
    let crossed = Credentials::Password {
        username: "alice",
        password: "bob-synthetic-pass",
    };
    for choice in [
        AUTO,
        MechanismChoice::Only(AuthMechanism::Plain),
        MechanismChoice::Only(AuthMechanism::Login),
    ] {
        let mut connection = connect(&address, SessionOptions::default()).await;
        let error = connection.authenticate(&crossed, choice).await.unwrap_err();
        assert!(matches!(error, ImapError::AuthenticationFailed { .. }), "{error:?}");
        assert_eq!(error.scope(), FailureScope::Session);
        assert!(!format!("{error} {error:?}").contains("bob-synthetic-pass"));
        assert!(matches!(
            connection.into_read_only_session(),
            Err(ImapError::NotAuthenticated)
        ));
    }
}

// ----- Sign-in mechanisms ---------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn every_password_mechanism_signs_in_and_capabilities_are_read_before_and_after() {
    let address = server();
    let cases = [
        // On a plaintext link CRAM-MD5 is preferred when offered (SEC-8).
        (AUTO, AuthMechanism::CramMd5),
        (MechanismChoice::Auto { link_encrypted: true }, AuthMechanism::Plain),
        (MechanismChoice::Only(AuthMechanism::Login), AuthMechanism::Login),
        (MechanismChoice::Only(AuthMechanism::Plain), AuthMechanism::Plain),
        (MechanismChoice::Only(AuthMechanism::CramMd5), AuthMechanism::CramMd5),
    ];
    for (choice, expected) in cases {
        let mut connection = connect(&address, SessionOptions::default()).await;
        // IM-1: before sign-in the server offers mechanisms but not yet the
        // mailbox extensions.
        assert!(connection.capabilities().has_auth("PLAIN"));
        assert!(connection.capabilities().has_auth("CRAM-MD5"));
        assert!(!connection.capabilities().login_disabled());
        assert!(!connection.capabilities().has("NAMESPACE"));
        assert_eq!(
            connection.authenticate(&ALICE, choice).await.unwrap(),
            SignIn::Mechanism(expected)
        );
        // After sign-in the list was read again and is longer.
        assert!(connection.capabilities().has("NAMESPACE"));
        assert!(connection.capabilities().has("UIDPLUS"));
        assert!(connection.capabilities().has("SPECIAL-USE"));
        let mut session = connection.into_read_only_session().unwrap();
        session.keepalive().await.unwrap();
        session.logout().await.unwrap();
    }
}

// ----- Inventory ------------------------------------------------------------------------------

/// A message with 8-bit bytes in a header and no final line ending.
const EIGHT_BIT: &[u8] =
    b"From: b@example.test\r\nSubject: caf\xe9 \xff\xfe \xc3\xa9\r\nDate: Mon, 15 Mar 2021 08:00:00 -0500\r\n\r\nno final newline";

fn plain_message() -> Vec<u8> {
    b"From: a@example.test\r\nTo: alice@example.test\r\nSubject: plain\r\nDate: Sat, 01 Feb 2020 12:34:56 +0100\r\n\r\nHello.\r\n"
        .to_vec()
}

/// A 200 KiB message of CRLF lines.
fn large_message() -> Vec<u8> {
    let mut message = b"From: c@example.test\r\nSubject: large\r\n\r\n".to_vec();
    let line = [b"0123456789abcdef".repeat(4).as_slice(), b"\r\n"].concat();
    while message.len() < 200 * 1024 {
        message.extend_from_slice(&line);
    }
    message
}

const UNICODE_FOLDER: &str = "Inv/Entwürfe 日本語 ☺";

/// Seeds alice's `Inv` tree once: nested, empty and Unicode-named folders,
/// and four messages with different flags and dates in `Inv/Mail`.
///
/// Several tests need the tree and run in parallel, each on its own thread
/// with its own runtime. The `OnceLock` makes the first one seed while the
/// others wait, so two of them never create the same folder at once.
async fn seed_inventory(address: &str) {
    static SEEDED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    let address = address.to_owned();
    SEEDED.get_or_init(move || {
        let seeding = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(seed_inventory_now(&address));
        });
        seeding.join().expect("seeding the test mailbox failed");
    });
}

async fn seed_inventory_now(address: &str) {
    let mut seeder = Seeder::connect(address, &ALICE).await;
    if !seeder.exists("Inv/Mail").await {
        seeder.create("Inv").await;
        seeder.create("Inv/Empty").await;
        seeder.create("Inv/Nested/Deep/Deeper").await;
        seeder.create(&wire(UNICODE_FOLDER)).await;
        seeder.create("Inv/Mail").await;
        let mail = "Inv/Mail";
        seeder
            .append(
                mail,
                "\\Seen \\Answered $Forwarded",
                "01-Feb-2020 12:34:56 +0100",
                &plain_message(),
            )
            .await;
        seeder
            .append(mail, "\\Flagged MyKeyword", "15-Mar-2021 08:00:00 -0500", EIGHT_BIT)
            .await;
        seeder
            .append(mail, "", "31-Dec-1999 23:59:59 +0000", &large_message())
            .await;
        seeder
            .append(
                mail,
                "\\Deleted \\Draft",
                "29-Feb-2024 00:00:00 +0530",
                &plain_message(),
            )
            .await;
    }
    seeder.logout().await;
}

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn the_folder_tree_is_listed_with_names_delimiters_roles_and_selectability() {
    let address = server();
    seed_inventory(&address).await;
    let mut session = sign_in(&address, &ALICE, SessionOptions::default()).await;
    let listing = session.list_folders().await.unwrap();

    // NAMESPACE: one personal namespace with an empty prefix.
    let namespaces = listing.namespaces.as_ref().unwrap();
    assert_eq!(namespaces.personal.len(), 1);
    assert_eq!(
        (
            namespaces.personal[0].prefix.as_slice(),
            namespaces.personal[0].delimiter
        ),
        (&b""[..], Some('/'))
    );

    // Dovecot puts SPECIAL-USE attributes on the plain LIST response.
    let declared = |role| {
        Some(FolderRole {
            role,
            source: RoleSource::SpecialUse,
        })
    };
    assert_eq!(folder(&listing, "Drafts").role, declared(SpecialUse::Drafts));
    assert_eq!(folder(&listing, "Sent").role, declared(SpecialUse::Sent));
    assert_eq!(folder(&listing, "Trash").role, declared(SpecialUse::Trash));
    assert_eq!(folder(&listing, "Junk").role, declared(SpecialUse::Junk));
    assert_eq!(folder(&listing, "INBOX").role, None);

    for name in ["Inv", "Inv/Empty", "Inv/Mail", "Inv/Nested/Deep/Deeper", UNICODE_FOLDER] {
        let listed = folder(&listing, name);
        assert_eq!(listed.delimiter, Some('/'), "{name}");
        assert_eq!(listed.namespace, NamespaceKind::Personal, "{name}");
        assert_eq!(listed.name_encoding, NameEncoding::ModifiedUtf7, "{name}");
        assert!(listed.selectable, "{name}");
    }
    assert!(folder(&listing, "Inv").attributes.contains("\\HasChildren"));
    assert!(folder(&listing, "Inv/Empty").attributes.contains("\\HasNoChildren"));

    // The Unicode name is kept as the exact modified UTF-7 the server sent,
    // and that is the same encoding this crate produces.
    let unicode = folder(&listing, UNICODE_FOLDER);
    assert_eq!(unicode.wire_name.as_bytes(), utf7::encode(UNICODE_FOLDER).as_slice());
    assert!(unicode.wire_name.as_bytes().is_ascii());

    // Intermediate folders that were never created are listed as parents
    // that cannot be opened (IM-8).
    let parent = folder(&listing, "Inv/Nested");
    assert!(!parent.selectable);
    assert!(parent.attributes.contains("\\Noselect"));
    let error = session.examine(&parent.wire_name.clone()).await.unwrap_err();
    assert!(matches!(error, ImapError::FolderUnavailable { .. }), "{error:?}");
    assert_eq!(error.scope(), FailureScope::Folder);

    // Every listed selectable folder opens by its wire name, read-only.
    for listed in listing.folders.iter().filter(|folder| folder.selectable) {
        let examined = session.examine(&listed.wire_name).await.unwrap();
        assert!(examined.read_only, "{}", listed.display_name);
        assert!(examined.uid_validity.is_some(), "{}", listed.display_name);
    }
    assert!(session.take_quirks().quirks.is_empty());
    session.logout().await.unwrap();
    assert!(session.audit().source_violations().is_empty());
}

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn the_inventory_and_bodies_are_exact_and_reading_them_changes_nothing() {
    let address = server();
    seed_inventory(&address).await;
    let mail = FolderWireName::new("Inv/Mail").unwrap();
    let empty = FolderWireName::new("Inv/Empty").unwrap();
    let mut session = sign_in(&address, &ALICE, SessionOptions::default()).await;

    // An empty folder.
    let examined = session.examine(&empty).await.unwrap();
    assert_eq!(examined.exists, Some(0));
    let inventory = scan_folder(&mut session, 100).await.unwrap();
    assert!(inventory.messages.is_empty() && inventory.undescribed.is_empty());

    // STATUS without opening, then EXAMINE: they agree.
    let status = session.folder_status(&mail).await.unwrap();
    let examined = session.examine(&mail).await.unwrap();
    assert_eq!(status.messages, Some(4));
    assert_eq!(examined.exists, Some(4));
    assert_eq!(status.uid_validity, examined.uid_validity);
    assert_eq!(status.uid_next, Some(5));
    assert_eq!(examined.uid_next, Some(5));
    assert!(examined.read_only);
    let epoch = examined.uid_validity.unwrap();
    assert_ne!(epoch.get(), 0);

    // The inventory, in batches of three to exercise more than one batch.
    assert_eq!(session.list_uids().await.unwrap(), [uid(1), uid(2), uid(3), uid(4)]);
    let before = scan_folder(&mut session, 3).await.unwrap();
    assert!(before.undescribed.is_empty());
    let expected: [(&[&str], &str, Vec<u8>); 4] = [
        (
            &["$Forwarded", "\\Answered", "\\Seen"],
            "2020-02-01T11:34:56Z",
            plain_message(),
        ),
        (&["MyKeyword", "\\Flagged"], "2021-03-15T13:00:00Z", EIGHT_BIT.to_vec()),
        (&[], "1999-12-31T23:59:59Z", large_message()),
        (&["\\Deleted", "\\Draft"], "2024-02-28T18:30:00Z", plain_message()),
    ];
    assert_eq!(before.messages.len(), 4);
    for (metadata, (flags, date, bytes)) in before.messages.iter().zip(&expected) {
        assert_eq!(lasting_flags(&metadata.flags), *flags, "UID {}", metadata.uid);
        assert_eq!(
            metadata.server_date,
            ServerDate::Valid(utc(date)),
            "UID {}",
            metadata.uid
        );
        assert_eq!(
            metadata.announced_size,
            Some(bytes.len() as u64),
            "UID {}",
            metadata.uid
        );
        assert!(!metadata.recovered);
    }

    // LG-8: the first message that was unread, checked before and after.
    let (message, check) = fetch_with_seen_check(&mut session, uid(2)).await.unwrap();
    assert_eq!(message.bytes, EIGHT_BIT);
    assert!(!check.seen_before && !check.seen_after);
    assert!(!check.server_ignored_peek());

    // Every body, byte for byte (LG-3), with the metadata sent alongside.
    for (index, (flags, date, bytes)) in expected.iter().enumerate() {
        let number = u32::try_from(index + 1).unwrap();
        let message = session.fetch_message(uid(number)).await.unwrap();
        assert_eq!(message.bytes, *bytes, "UID {number}");
        assert_eq!(message.metadata.uid, uid(number));
        assert_eq!(lasting_flags(&message.metadata.flags), *flags);
        let internal = message.internal_date(utc("2026-12-19T10:00:00Z"));
        assert_eq!((internal.at, internal.origin), (utc(date), DateOrigin::Server));
        let occurrence = message.to_new_occurrence(epoch, utc("2026-12-19T10:00:00Z"));
        assert_eq!((occurrence.source.epoch, occurrence.source.uid), (epoch, uid(number)));
    }

    // A UID that does not exist fails that message only.
    let missing = session.fetch_message(uid(999)).await.unwrap_err();
    assert_eq!(missing.scope(), FailureScope::Message);
    assert!(session.fetch_metadata(&[uid(999)]).await.unwrap().is_empty());

    // After a full inventory and every body fetched, no message gained \Seen.
    let after = scan_folder(&mut session, 100).await.unwrap();
    for (earlier, later) in before.messages.iter().zip(&after.messages) {
        assert_eq!(
            lasting_flags(&earlier.flags),
            lasting_flags(&later.flags),
            "UID {}",
            earlier.uid
        );
        assert_eq!(earlier.is_seen(), later.is_seen());
    }
    assert!(session.take_quirks().quirks.is_empty());
    session.logout().await.unwrap();

    // The audit shows only reading commands (A22 at this layer).
    assert!(session.audit().source_violations().is_empty());
    let mut verbs = session.audit().verbs();
    verbs.sort();
    verbs.dedup();
    assert_eq!(verbs, ["AUTHENTICATE", "EXAMINE", "LOGOUT", "STATUS", "UID FETCH"]);

    // A fresh session sees the same: the unread messages are still unread.
    let mut fresh = sign_in(&address, &ALICE, SessionOptions::default()).await;
    fresh.examine(&mail).await.unwrap();
    let seen: Vec<bool> = scan_folder(&mut fresh, 100)
        .await
        .unwrap()
        .messages
        .iter()
        .map(|m| m.is_seen())
        .collect();
    assert_eq!(seen, [true, false, false, false]);
    fresh.logout().await.unwrap();
}

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn a_message_over_the_ceiling_fails_visibly_and_the_session_continues() {
    let address = server();
    seed_inventory(&address).await;
    let options = SessionOptions {
        max_message_bytes: 100 * 1024,
        ..SessionOptions::default()
    };
    let mut session = sign_in(&address, &ALICE, options).await;
    session
        .examine(&FolderWireName::new("Inv/Mail").unwrap())
        .await
        .unwrap();

    // The 200 KiB message is over the 100 KiB ceiling. The response limit
    // has 64 KiB of slack for framing, so here the message arrives and is
    // refused by its size; either way it is never returned truncated.
    let error = session.fetch_message(uid(3)).await.unwrap_err();
    match error {
        ImapError::MessageTooLarge {
            uid: refused,
            limit_bytes,
        } => {
            assert_eq!((refused, limit_bytes), (uid(3), 100 * 1024));
        }
        other => panic!("{other:?}"),
    }
    // The next message on the same session is fine (LG-2, RL-4).
    assert_eq!(session.fetch_message(uid(1)).await.unwrap().bytes, plain_message());
    session.logout().await.unwrap();
}

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn a_response_over_the_library_limit_is_discarded_and_the_session_continues() {
    let address = server();
    seed_inventory(&address).await;
    // 1 KiB ceiling: the 200 KiB response exceeds even the framing slack,
    // so the library discards it while it arrives.
    let options = SessionOptions {
        max_message_bytes: 1024,
        ..SessionOptions::default()
    };
    let mut session = sign_in(&address, &ALICE, options).await;
    session
        .examine(&FolderWireName::new("Inv/Mail").unwrap())
        .await
        .unwrap();
    let error = session.fetch_message(uid(3)).await.unwrap_err();
    assert!(
        matches!(error, ImapError::MessageTooLarge { limit_bytes: 1024, .. }),
        "{error:?}"
    );
    assert_eq!(error.scope(), FailureScope::Message);
    assert_eq!(session.fetch_message(uid(1)).await.unwrap().bytes, plain_message());
    session.logout().await.unwrap();
}

// ----- Transcript -----------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
async fn the_transcript_of_a_real_session_has_no_password_and_no_message_content() {
    let address = server();
    seed_inventory(&address).await;
    let options = SessionOptions {
        capture_transcript: true,
        ..SessionOptions::default()
    };
    for choice in [
        AUTO,
        MechanismChoice::Only(AuthMechanism::Login),
        MechanismChoice::Only(AuthMechanism::Plain),
    ] {
        let mut connection = connect(&address, options.clone()).await;
        connection.authenticate(&ALICE, choice).await.unwrap();
        let mut session = connection.into_read_only_session().unwrap();
        session.list_folders().await.unwrap();
        session
            .examine(&FolderWireName::new("Inv/Mail").unwrap())
            .await
            .unwrap();
        session.fetch_message(uid(1)).await.unwrap();
        session.logout().await.unwrap();

        let transcript = session.transcript().unwrap().to_text();
        assert!(transcript.contains("<credentials removed>"), "{transcript}");
        assert!(transcript.contains("EXAMINE"), "{transcript}");
        assert!(transcript.contains("bytes removed>"), "{transcript}");
        for secret in [
            "alice-synthetic-pass",
            // base64 of "\0alice\0alice-synthetic-pass" (AUTHENTICATE PLAIN).
            "AGFsaWNlAGFsaWNlLXN5bnRoZXRpYy1wYXNz",
            // Content of the fetched message.
            "a@example.test",
            "Subject: plain",
            "Hello.",
        ] {
            assert!(
                !transcript.contains(secret),
                "{secret} leaked into the transcript:\n{transcript}"
            );
        }
    }
}
