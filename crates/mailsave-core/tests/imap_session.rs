//! The IMAP session types against the scripted fake server: sign-in,
//! capabilities, parameter validation, per-message and per-folder failures,
//! limits, timeouts and the redaction of secrets.
//!
//! The quirks corpus has its own file (`imap_quirks_corpus.rs`). The tests
//! here use inline scripts for behaviour that is not a server quirk.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "common/imap_fake.rs"]
mod imap_fake;

use std::time::Duration;

use imap_fake::FakeServer;
use mailsave_core::archive::FolderWireName;
use mailsave_core::ids::{SourceEpoch, SourceUid};
use mailsave_core::imap::{
    AuthMechanism, Credentials, FailureScope, GreetingMode, ImapConnection, ImapError, MailboxReader, MechanismChoice,
    MessageProblem, NamespaceKind, Quirk, ReadOnlySession, SessionOptions, SignIn, TimeoutKind,
};

const PASSWORD: Credentials<'static> = Credentials::Password {
    username: "spike",
    password: "spike-pass",
};
const AUTO: MechanismChoice = MechanismChoice::Auto { link_encrypted: true };

/// The start of most scripts: greeting with capabilities, then LOGIN.
const SIGNED_IN: &str = "S: * OK [CAPABILITY IMAP4rev1] fake ready\nC: LOGIN\nS: {tag} OK [CAPABILITY IMAP4rev1] in\n";

/// `SIGNED_IN` followed by a successful EXAMINE of a folder with messages.
const EXAMINED: &str = "S: * OK [CAPABILITY IMAP4rev1] fake ready\n\
    C: LOGIN\nS: {tag} OK [CAPABILITY IMAP4rev1] in\n\
    C: EXAMINE\nS: * 5 EXISTS\nS: * OK [UIDVALIDITY 42] valid\nS: {tag} OK [READ-ONLY] examined\n";

fn uid(n: u32) -> SourceUid {
    SourceUid::new(n).unwrap()
}

fn name(text: &str) -> FolderWireName {
    FolderWireName::new(text).unwrap()
}

async fn open(script: &str, options: SessionOptions) -> (ImapConnection, FakeServer) {
    let (stream, server) = imap_fake::spawn_text(script);
    (ImapConnection::open(Box::new(stream), options).await.unwrap(), server)
}

/// A signed-in session on a script that begins with `SIGNED_IN`.
async fn session_with(rest: &str, options: SessionOptions) -> (ReadOnlySession, FakeServer) {
    let (mut connection, server) = open(&format!("{SIGNED_IN}{rest}"), options).await;
    connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    (connection.into_read_only_session().unwrap(), server)
}

async fn session(rest: &str) -> (ReadOnlySession, FakeServer) {
    session_with(rest, SessionOptions::default()).await
}

/// A session with INBOX open, on a script that begins with `EXAMINED`.
async fn examined_with(rest: &str, options: SessionOptions) -> (ReadOnlySession, FakeServer) {
    let (mut connection, server) = open(&format!("{EXAMINED}{rest}"), options).await;
    connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    let mut session = connection.into_read_only_session().unwrap();
    session.examine(&name("INBOX")).await.unwrap();
    (session, server)
}

async fn examined(rest: &str) -> (ReadOnlySession, FakeServer) {
    examined_with(rest, SessionOptions::default()).await
}

// ----- Opening and capabilities -----------------------------------------------------------------

#[tokio::test]
async fn after_starttls_the_greeting_is_not_expected_and_capabilities_are_requested() {
    let script = "C: CAPABILITY\nS: * CAPABILITY IMAP4rev1 AUTH=PLAIN\nS: {tag} OK done\n";
    let options = SessionOptions {
        greeting: GreetingMode::AlreadyConsumed,
        ..SessionOptions::default()
    };
    let (connection, _server) = open(script, options).await;
    assert_eq!(connection.greeting().text, "");
    assert!(!connection.greeting().preauthenticated);
    assert!(connection.capabilities().has_auth("PLAIN"));
    assert_eq!(connection.audit().verbs(), ["CAPABILITY"]);
    assert!(connection.transcript().is_none());
}

#[tokio::test]
async fn a_server_without_capability_support_still_gets_a_login() {
    let script = "S: * OK ancient server ready\n\
        C: CAPABILITY\nS: {tag} BAD command unknown\n\
        C: LOGIN\nS: {tag} OK welcome\n\
        C: CAPABILITY\nS: {tag} BAD command unknown\n";
    let (mut connection, _server) = open(script, SessionOptions::default()).await;
    assert!(connection.capabilities().is_empty());
    assert_eq!(
        connection.authenticate(&PASSWORD, AUTO).await.unwrap(),
        SignIn::Mechanism(AuthMechanism::Login)
    );
    assert_eq!(
        connection.take_quirks().quirks,
        [
            Quirk::CapabilityUnavailable {
                text: "command unknown".into()
            },
            Quirk::CapabilityUnavailable {
                text: "command unknown".into()
            },
        ]
    );
    // With no capabilities nothing optional is attempted: just LIST.
    let mut session = connection.into_read_only_session().unwrap();
    assert!(session.capabilities().is_empty());
    let listing = session.list_folders().await.unwrap();
    assert_eq!(listing.namespaces, None);
    assert_eq!(session.audit().verbs(), ["CAPABILITY", "LOGIN", "CAPABILITY", "LIST"]);
}

#[tokio::test]
async fn capabilities_sent_as_untagged_data_during_sign_in_are_used() {
    let script = "S: * OK [CAPABILITY IMAP4rev1] ready\n\
        C: LOGIN\nS: * CAPABILITY IMAP4rev1 UIDPLUS XLIST\nS: {tag} OK in\n";
    let (mut connection, server) = open(script, SessionOptions::default()).await;
    assert!(!connection.capabilities().has("UIDPLUS"));
    connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    assert!(connection.capabilities().has("UIDPLUS"));
    assert_eq!(connection.audit().verbs(), ["LOGIN"]);
    drop(connection);
    assert_eq!(server.finish().await.client_lines, ["M0001 LOGIN spike spike-pass"]);
}

// ----- Sign-in ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_refused_login_reports_the_servers_words_and_leaves_the_connection_closable() {
    let script =
        "S: * OK [CAPABILITY IMAP4rev1] ready\nC: LOGIN\nS: {tag} NO [AUTHENTICATIONFAILED] Authentication failed.\n";
    let (mut connection, server) = open(script, SessionOptions::default()).await;
    let credentials = Credentials::Password {
        username: "spike",
        password: "canary-wrong-password",
    };
    let error = connection.authenticate(&credentials, AUTO).await.unwrap_err();
    match &error {
        ImapError::AuthenticationFailed {
            mechanism: "LOGIN",
            response,
        } => assert_eq!(response, "Authentication failed."),
        other => panic!("{other:?}"),
    }
    assert!(error.to_string().contains("Check the user name and password"));
    assert!(!format!("{error} {error:?}").contains("canary"));
    connection.logout().await.unwrap();
    assert_eq!(connection.audit().verbs(), ["LOGIN", "LOGOUT"]);
    assert!(matches!(
        connection.into_read_only_session(),
        Err(ImapError::NotAuthenticated)
    ));
    drop(server);
}

#[tokio::test]
async fn signing_in_twice_is_refused() {
    let (mut connection, _server) = open(SIGNED_IN, SessionOptions::default()).await;
    connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    let error = connection.authenticate(&PASSWORD, AUTO).await.unwrap_err();
    assert!(
        matches!(error, ImapError::InvalidParameter { what: "sign-in", .. }),
        "{error:?}"
    );
    assert_eq!(connection.audit().verbs(), ["LOGIN"]);
}

#[tokio::test]
async fn credentials_that_could_inject_commands_are_refused_and_nothing_is_sent() {
    let (mut connection, server) = open(
        "S: * OK [CAPABILITY IMAP4rev1 AUTH=PLAIN AUTH=XOAUTH2] ready\n",
        SessionOptions::default(),
    )
    .await;
    let bad = [
        Credentials::Password {
            username: "spike\r\nM9 DELETE INBOX",
            password: "canary-p",
        },
        Credentials::Password {
            username: "spike",
            password: "canary-p\r\nM9 DELETE INBOX",
        },
        Credentials::Password {
            username: "spi\0ke",
            password: "canary-p",
        },
        Credentials::Password {
            username: "",
            password: "canary-p",
        },
        Credentials::OAuthToken {
            username: "spike\x01auth=Bearer other",
            access_token: "canary-t",
        },
        Credentials::OAuthToken {
            username: "spike",
            access_token: "canary-t\n",
        },
    ];
    for credentials in bad {
        let error = connection.authenticate(&credentials, AUTO).await.unwrap_err();
        assert!(matches!(error, ImapError::InvalidParameter { .. }), "{error:?}");
        assert_eq!(error.scope(), FailureScope::Request);
        assert!(!format!("{error} {error:?}").contains("canary"));
    }
    // A mechanism that does not fit the credentials is refused as well.
    let forced = MechanismChoice::Only(AuthMechanism::XOAuth2);
    assert!(matches!(
        connection.authenticate(&PASSWORD, forced).await,
        Err(ImapError::InvalidParameter { .. })
    ));
    assert!(connection.audit().entries().is_empty());
    drop(connection);
    assert!(server.finish().await.client_lines.is_empty());
}

#[tokio::test]
async fn an_oauth_token_is_not_sent_to_a_server_without_xoauth2() {
    let (mut connection, server) = open(
        "S: * OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] ready\n",
        SessionOptions::default(),
    )
    .await;
    let token = Credentials::OAuthToken {
        username: "spike@example.test",
        access_token: "canary-token",
    };
    let error = connection.authenticate(&token, AUTO).await.unwrap_err();
    match &error {
        ImapError::NoUsableMechanism { offered } => assert_eq!(offered, "PLAIN"),
        other => panic!("{other:?}"),
    }
    drop(connection);
    assert!(server.finish().await.client_lines.is_empty());
}

/// Acceptance test A17 at this layer: a canary password and token appear
/// nowhere a person or a log could see them, and do reach the server.
#[tokio::test]
async fn canary_secrets_reach_the_server_and_nothing_else() {
    // A password with a quote, a backslash, a space and non-ASCII text is
    // the hardest case: the library sends it as a literal.
    let password = "canary \"pass\\word\" ä☺";
    let script = "S: * OK [CAPABILITY IMAP4rev1] ready\n\
        C+: LOGIN\nS: {tag} OK [CAPABILITY IMAP4rev1 AUTH=PLAIN AUTH=XOAUTH2] in\n\
        C: EXAMINE\nS: {tag} NO [NONEXISTENT] no such folder\n";
    let options = SessionOptions {
        capture_transcript: true,
        ..SessionOptions::default()
    };
    let (mut connection, server) = open(script, options.clone()).await;
    let credentials = Credentials::Password {
        username: "canary-user",
        password,
    };
    connection.authenticate(&credentials, AUTO).await.unwrap();
    let mut session = connection.into_read_only_session().unwrap();
    let error = session.examine(&name("Missing")).await.unwrap_err();
    session.logout().await.unwrap();

    let mut visible = session.transcript().unwrap().to_text();
    visible.push_str(&format!(
        "{error} {error:?} {session:?} {:?} {:?}",
        session.take_quirks(),
        session.audit()
    ));
    assert!(!visible.contains("canary"), "{visible}");
    assert!(visible.contains("M0001 LOGIN <credentials removed>"), "{visible}");
    drop(session);
    let report = server.finish().await;
    assert!(
        report.client_sent(password),
        "the password must reach the server intact: {:?}",
        report.client_lines
    );

    // The same for each SASL mechanism, where the secret travels in base64.
    for (credentials, mechanism, base64_of_secret_message) in [
        (
            Credentials::Password {
                username: "canary-user",
                password: "canary-secret",
            },
            "PLAIN",
            "AGNhbmFyeS11c2VyAGNhbmFyeS1zZWNyZXQ=",
        ),
        (
            Credentials::OAuthToken {
                username: "canary-user",
                access_token: "canary-secret",
            },
            "XOAUTH2",
            "dXNlcj1jYW5hcnktdXNlcgFhdXRoPUJlYXJlciBjYW5hcnktc2VjcmV0AQE=",
        ),
    ] {
        let script = format!(
            "S: * OK [CAPABILITY IMAP4rev1 AUTH=PLAIN AUTH=XOAUTH2] ready\n\
             C: AUTHENTICATE {mechanism}\nS: + \nCL: response\nS: {{tag}} NO rejected\n"
        );
        let (mut connection, server) = open(&script, options.clone()).await;
        let error = connection.authenticate(&credentials, AUTO).await.unwrap_err();
        let mut visible = connection.transcript().unwrap().to_text();
        visible.push_str(&format!("{error} {error:?} {connection:?} {credentials:?}"));
        assert!(!visible.contains("canary-secret"), "{visible}");
        assert!(!visible.contains(base64_of_secret_message), "{visible}");
        assert!(
            visible.contains(&format!("AUTHENTICATE {mechanism} <credentials removed>")),
            "{visible}"
        );
        drop(connection);
        assert_eq!(server.finish().await.client_lines[1], base64_of_secret_message);
    }
}

// ----- Parameters and state -------------------------------------------------------------------------

#[tokio::test]
async fn folder_names_with_line_breaks_or_nul_are_refused_and_nothing_is_sent() {
    let (mut session, server) = session("").await;
    for bad in [&b"INBOX\r\nM9 DELETE INBOX"[..], b"a\nb", b"a\rb", b"a\0b"] {
        let folder = FolderWireName::new(bad.to_vec()).unwrap();
        for error in [
            session.examine(&folder).await.unwrap_err(),
            session.folder_status(&folder).await.unwrap_err(),
        ] {
            assert!(
                matches!(
                    error,
                    ImapError::InvalidParameter {
                        what: "folder name",
                        ..
                    }
                ),
                "{error:?}"
            );
        }
    }
    assert_eq!(session.audit().verbs(), ["LOGIN"]);
    drop(session);
    assert_eq!(server.finish().await.verbs(), ["LOGIN"]);
}

#[tokio::test]
async fn message_operations_need_an_open_folder() {
    let script = "C: EXAMINE\nS: {tag} NO [NONEXISTENT] Mailbox doesn't exist: Gone\n";
    let (mut session, _server) = session(script).await;
    assert!(matches!(session.list_uids().await, Err(ImapError::NoFolderExamined)));
    assert!(matches!(
        session.fetch_metadata(&[uid(1)]).await,
        Err(ImapError::NoFolderExamined)
    ));
    assert!(matches!(
        session.fetch_message(uid(1)).await,
        Err(ImapError::NoFolderExamined)
    ));

    // A refused EXAMINE fails that folder only and leaves none open.
    let error = session.examine(&name("Gone")).await.unwrap_err();
    match &error {
        ImapError::FolderUnavailable { folder, text } => {
            assert_eq!(
                (folder.as_str(), text.as_str()),
                ("Gone", "Mailbox doesn't exist: Gone")
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(error.scope(), FailureScope::Folder);
    assert!(matches!(session.list_uids().await, Err(ImapError::NoFolderExamined)));
    session.keepalive().await.unwrap();
}

#[tokio::test]
async fn a_folder_that_fails_to_open_closes_the_one_that_was_open() {
    let script = "C: EXAMINE\nS: {tag} NO not this one\n";
    let (mut session, _server) = examined(script).await;
    assert!(session.examine(&name("Other")).await.is_err());
    assert!(matches!(
        session.fetch_message(uid(1)).await,
        Err(ImapError::NoFolderExamined)
    ));
}

// ----- Listing --------------------------------------------------------------------------------------

#[tokio::test]
async fn a_refused_or_garbled_listing_is_reported_per_folder() {
    let script = "C: LIST\nS: {tag} NO listing is not possible right now\n\
        C: LIST\n\
        S: * LIST (\\HasNoChildren) \"/\" INBOX\n\
        S: * LIST \\HasNoChildren \"/\" Broken\n\
        S: * XGARBAGE nobody knows\n\
        S: * LIST (\\HasNoChildren) \"/\" Good\n\
        S: {tag} OK done\n";
    let (mut session, _server) = session(script).await;
    let error = session.list_folders().await.unwrap_err();
    assert!(matches!(&error, ImapError::CommandRefused { verb: "LIST", text } if text.contains("not possible")));
    assert_eq!(error.scope(), FailureScope::Folder);

    let listing = session.list_folders().await.unwrap();
    let names: Vec<&str> = listing
        .folders
        .iter()
        .map(|folder| folder.display_name.as_str())
        .collect();
    assert_eq!(names, ["INBOX", "Good"]);
    assert_eq!(
        session.take_quirks().quirks,
        [
            Quirk::FolderLineUnreadable {
                excerpt: "* LIST \\\\HasNoChildren \"/\" Broken".into()
            },
            Quirk::UnrecognisedResponse {
                during: "LIST",
                excerpt: "* XGARBAGE nobody knows".into()
            },
        ]
    );
}

#[tokio::test]
async fn namespaces_classify_folders_and_a_refused_namespace_is_tolerated() {
    let greeting = "S: * OK [CAPABILITY IMAP4rev1 NAMESPACE XLIST] ready\nC: LOGIN\nS: {tag} OK [CAPABILITY IMAP4rev1 NAMESPACE XLIST] in\n";
    let script = format!(
        "{greeting}\
         C: NAMESPACE\n\
         S: * NAMESPACE ((\"INBOX.\" \".\")) ((\"user.\" \".\")) ((\"shared.\" \".\"))\n\
         S: * XODD stray line\n\
         S: {{tag}} OK done\n\
         C: LIST\n\
         S: * LIST () \".\" INBOX\n\
         S: * LIST () \".\" INBOX.Work\n\
         S: * LIST () \".\" user.bob.Work\n\
         S: * LIST () \".\" shared.Team\n\
         S: {{tag}} OK done\n\
         C: XLIST\nS: {{tag}} NO xlist is switched off\n\
         C: NAMESPACE\nS: {{tag}} NO not today\n\
         C: LIST\nS: * LIST () \".\" INBOX\nS: {{tag}} OK done\n\
         C: XLIST\nS: {{tag}} OK nothing\n"
    );
    let (mut connection, _server) = open(&script, SessionOptions::default()).await;
    connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    let mut session = connection.into_read_only_session().unwrap();

    let listing = session.list_folders().await.unwrap();
    let kinds: Vec<NamespaceKind> = listing.folders.iter().map(|folder| folder.namespace).collect();
    assert_eq!(
        kinds,
        [
            NamespaceKind::Personal,
            NamespaceKind::Personal,
            NamespaceKind::OtherUsers,
            NamespaceKind::Shared
        ]
    );
    let namespaces = listing.namespaces.unwrap();
    assert_eq!(namespaces.other_users[0].prefix, b"user.");
    assert_eq!(namespaces.shared[0].delimiter, Some('.'));
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::UnrecognisedResponse {
            during: "NAMESPACE",
            excerpt: "* XODD stray line".into()
        }]
    );

    // Second listing: NAMESPACE is refused. Everything counts as personal.
    let listing = session.list_folders().await.unwrap();
    assert_eq!(listing.namespaces, None);
    assert_eq!(listing.folders[0].namespace, NamespaceKind::Personal);
    assert_eq!(session.take_quirks().quirks, [Quirk::NamespaceUnavailable]);
    assert!(session.audit().source_violations().is_empty());
}

// ----- STATUS ---------------------------------------------------------------------------------------

#[tokio::test]
async fn status_reports_counts_or_fails_that_folder() {
    let script = "C: STATUS Sent (MESSAGES UIDNEXT UIDVALIDITY)\n\
        S: * STATUS Sent (MESSAGES 12 UIDNEXT 40 UIDVALIDITY 7 UNSEEN 3)\n\
        S: * XODD stray\n\
        S: {tag} OK done\n\
        C: STATUS\nS: {tag} NO no such mailbox\n\
        C: STATUS\nS: {tag} OK but nothing was sent\n";
    let (mut session, _server) = session(script).await;
    let status = session.folder_status(&name("Sent")).await.unwrap();
    assert_eq!((status.messages, status.uid_next), (Some(12), Some(40)));
    assert_eq!(status.uid_validity, Some(SourceEpoch::new(7)));
    assert_eq!(session.take_quirks().quirks.len(), 1);

    let refused = session.folder_status(&name("Gone")).await.unwrap_err();
    assert!(
        matches!(&refused, ImapError::FolderUnavailable { folder, .. } if folder == "Gone"),
        "{refused:?}"
    );

    let silent = session.folder_status(&name("Sent")).await.unwrap_err();
    assert!(
        matches!(&silent, ImapError::Protocol { verb: "STATUS", .. }),
        "{silent:?}"
    );
    assert_eq!(silent.scope(), FailureScope::Folder);
    assert!(silent.to_string().contains("no STATUS response"));
}

// ----- Inventory ------------------------------------------------------------------------------------

#[tokio::test]
async fn uid_lists_are_sorted_deduplicated_and_tolerant() {
    let script = "C: FETCH 1:* UID\n\
        S: * 1 FETCH (UID 9)\n\
        S: * 2 FETCH (UID 2 FLAGS (\\Seen))\n\
        S: * 3 FETCH (UID 9)\n\
        S: * 4 FETCH (UID 0)\n\
        S: * 5 FETCH (FLAGS (\\Seen))\n\
        S: * 6 FETCH (UID 4 INTERNALDATE NIL)\n\
        S: * 7 EXPUNGE\n\
        S: {tag} OK done\n\
        C: FETCH\nS: {tag} NO cannot fetch now\n";
    let (mut session, _server) = examined(script).await;
    assert_eq!(session.list_uids().await.unwrap(), [uid(2), uid(4), uid(9)]);
    // UID 0 is refused by the strict parser and has no identity; the NIL
    // date line is recovered for its UID.
    let quirks = session.take_quirks().quirks;
    assert!(
        quirks
            .iter()
            .any(|quirk| matches!(quirk, Quirk::FetchRecovered { uid: Some(4), .. })),
        "{quirks:?}"
    );

    let refused = session.list_uids().await.unwrap_err();
    assert!(matches!(refused, ImapError::CommandRefused { verb: "FETCH", .. }));
}

#[tokio::test]
async fn metadata_batches_use_ranges_ignore_strangers_and_keep_the_newest_answer() {
    let script = "C: FETCH 1:3,7,9:10 (UID FLAGS INTERNALDATE RFC822.SIZE)\n\
        S: * 1 FETCH (UID 1 FLAGS () INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 10)\n\
        S: * 7 FETCH (UID 7 FLAGS (\\Flagged) INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 70)\n\
        S: * 1 FETCH (UID 1 FLAGS (\\Seen))\n\
        S: * 50 FETCH (UID 500 FLAGS (\\Deleted))\n\
        S: {tag} OK done\n\
        C: FETCH\nS: {tag} BAD too long\n";
    let (mut session, server) = examined(script).await;
    // Unordered input with a duplicate.
    let wanted = [uid(10), uid(1), uid(2), uid(3), uid(7), uid(9), uid(3)];
    let found = session.fetch_metadata(&wanted).await.unwrap();
    let summary: Vec<(u32, bool)> = found
        .iter()
        .map(|message| (message.uid.get(), message.is_seen()))
        .collect();
    // UID 1 was described twice; the later answer (now read) is kept.
    assert_eq!(summary, [(1, true), (7, false)]);

    // An empty request sends nothing.
    assert!(session.fetch_metadata(&[]).await.unwrap().is_empty());
    let refused = session.fetch_metadata(&[uid(1)]).await.unwrap_err();
    assert!(matches!(&refused, ImapError::CommandRefused { verb: "FETCH", text } if text == "too long"));
    assert_eq!(session.audit().verbs(), ["LOGIN", "EXAMINE", "UID FETCH", "UID FETCH"]);
    drop(session);
    assert_eq!(server.finish().await.steps_left, 0);
}

// ----- Fetching one message -------------------------------------------------------------------------

#[tokio::test]
async fn fetch_failures_concern_one_message_and_say_why() {
    let fetch = "C: FETCH 3 (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])\n";
    let script = format!(
        "{fetch}S: {{tag}} OK nothing to send\n\
         {fetch}S: * 3 FETCH this is not a fetch response at all\nS: {{tag}} OK done\n\
         {fetch}S: * 4 FETCH (UID 4 BODY[] {{2}}\nSR: no\nS: )\nS: {{tag}} OK done\n\
         {fetch}S: * 1 FETCH (BODY[] {{1}}\nSR: a\nS: )\nS: * 2 FETCH (BODY[] {{1}}\nSR: b\nS: )\nS: {{tag}} OK done\n\
         {fetch}S: {{tag}} NO [SERVERBUG] message file is corrupt\n\
         {fetch}S: * 3 FETCH (UID 3 FLAGS (\\Seen))\nS: {{tag}} OK done\n\
         {fetch}S: * 3 FETCH (UID 3 BODY[] {{4}}\nSR: fine\nS: )\nS: {{tag}} OK done\n"
    );
    let (mut session, server) = examined(&script).await;
    let problem = |error: &ImapError| match error {
        ImapError::MessageUnavailable { uid: failed, problem } => {
            assert_eq!(*failed, uid(3));
            *problem
        }
        other => panic!("{other:?}"),
    };

    // The server said OK and sent nothing.
    assert_eq!(
        problem(&session.fetch_message(uid(3)).await.unwrap_err()),
        MessageProblem::NotReturned
    );
    // The response could not be read by either parser.
    let unreadable = session.fetch_message(uid(3)).await.unwrap_err();
    assert_eq!(problem(&unreadable), MessageProblem::Unreadable);
    assert_eq!(unreadable.scope(), FailureScope::Message);
    // A body for another UID is not this message.
    assert_eq!(
        problem(&session.fetch_message(uid(3)).await.unwrap_err()),
        MessageProblem::NotReturned
    );
    // Two bodies without a UID: it cannot be known which is meant.
    assert_eq!(
        problem(&session.fetch_message(uid(3)).await.unwrap_err()),
        MessageProblem::NotReturned
    );
    // The server refuses this message.
    let refused = session.fetch_message(uid(3)).await.unwrap_err();
    assert!(matches!(&refused, ImapError::MessageRefused { text, .. } if text == "message file is corrupt"));
    assert_eq!(refused.scope(), FailureScope::Message);
    // A response for the right UID but without a body.
    assert_eq!(
        problem(&session.fetch_message(uid(3)).await.unwrap_err()),
        MessageProblem::NotReturned
    );

    // After six failures the seventh message is fetched on the same session.
    assert_eq!(session.fetch_message(uid(3)).await.unwrap().bytes, b"fine");
    let quirks = session.take_quirks().quirks;
    assert_eq!(quirks.len(), 1, "{quirks:?}");
    assert!(matches!(&quirks[0], Quirk::FetchUnreadable { excerpt } if excerpt.contains("not a fetch response")));
    assert!(session.audit().source_violations().is_empty());
    drop(session);
    assert_eq!(server.finish().await.steps_left, 0);
}

#[tokio::test]
async fn a_message_over_the_ceiling_is_refused_whole_and_the_session_continues() {
    // 300 KiB announced and sent against a 1 KiB ceiling: the library drops
    // the response as it arrives. Then 20 KiB against the same ceiling: it
    // fits the response limit's framing allowance, arrives, and is refused
    // by its size. Neither is ever returned cut short.
    let huge = "x".repeat(300 * 1024);
    let medium = "y".repeat(20 * 1024);
    let script = format!(
        "C: FETCH\nS: * 1 FETCH (UID 1 BODY[] {{len:next}}\nSR: {huge}\nS: )\nS: {{tag}} OK done\n\
         C: FETCH\nS: * 2 FETCH (UID 2 BODY[] {{len:next}}\nSR: {medium}\nS: )\nS: {{tag}} OK done\n\
         C: FETCH\nS: * 3 FETCH (UID 3 BODY[] {{5}}\nSR: small\nS: )\nS: {{tag}} OK done\n"
    );
    let options = SessionOptions {
        max_message_bytes: 1024,
        ..SessionOptions::default()
    };
    let (mut session, _server) = examined_with(&script, options).await;
    assert_eq!(session.options().max_message_bytes, 1024);
    for number in [1, 2] {
        let error = session.fetch_message(uid(number)).await.unwrap_err();
        match &error {
            ImapError::MessageTooLarge {
                uid: refused,
                limit_bytes,
            } => assert_eq!((*refused, *limit_bytes), (uid(number), 1024)),
            other => panic!("{other:?}"),
        }
        assert_eq!(error.scope(), FailureScope::Message);
        assert!(error.to_string().contains("1024"));
    }
    assert_eq!(session.fetch_message(uid(3)).await.unwrap().bytes, b"small");
    let quirks = session.take_quirks().quirks;
    assert!(
        matches!(&quirks[..], [Quirk::OversizedResponse { during: "FETCH", .. }]),
        "{quirks:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_server_announcing_four_gigabytes_cannot_make_the_client_keep_them() {
    // The literal is announced at just under 4 GiB and the server then goes
    // quiet. The fetch ends with the idle timeout; nothing of the announced
    // size is allocated (the test would not survive it).
    let script = "C: FETCH\nS: * 1 FETCH (UID 1 BODY[] {4294967295}\nSR: only a few bytes\nHANG\n";
    let (mut session, _server) = examined(script).await;
    let error = session.fetch_message(uid(1)).await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::Timeout {
                during: "FETCH",
                seconds: 120,
                kind: TimeoutKind::Idle
            }
        ),
        "{error:?}"
    );
    assert_eq!(error.scope(), FailureScope::Session);
    assert!(matches!(session.keepalive().await, Err(ImapError::SessionUnusable)));
}

// ----- Timeouts, keepalive, logout ------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn metadata_commands_time_out_after_the_configured_time() {
    let options = SessionOptions {
        metadata_timeout: Duration::from_secs(12),
        ..SessionOptions::default()
    };
    let (mut session, _server) = session_with("C: EXAMINE\nHANG\n", options).await;
    let error = session.examine(&name("INBOX")).await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::Timeout {
                during: "EXAMINE",
                seconds: 12,
                kind: TimeoutKind::Total
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("12 seconds"));
    // No folder is open after an EXAMINE that never completed, and the
    // connection is not used again.
    assert!(matches!(session.list_uids().await, Err(ImapError::NoFolderExamined)));
    assert!(matches!(session.keepalive().await, Err(ImapError::SessionUnusable)));
    assert!(matches!(session.logout().await, Err(ImapError::SessionUnusable)));
}

#[tokio::test(start_paused = true)]
async fn a_slow_but_steady_listing_is_not_cut_off_by_the_metadata_timeout() {
    // Four folders with 20 s between them: 80 s in total, which is more
    // than the 30 s metadata timeout, but never 30 s of silence. A listing
    // grows with the mailbox, so only silence counts against it.
    let script = "C: LIST\n\
        WAIT 20\nS: * LIST () \"/\" One\n\
        WAIT 20\nS: * LIST () \"/\" Two\n\
        WAIT 20\nS: * LIST () \"/\" Three\n\
        WAIT 20\nS: * LIST () \"/\" Four\nS: {tag} OK done\n\
        C: LIST\nWAIT 31\nS: {tag} OK too late\n";
    let (mut session, _server) = session(script).await;
    let started = tokio::time::Instant::now();
    let listing = session.list_folders().await.unwrap();
    assert_eq!(listing.folders.len(), 4);
    assert_eq!(started.elapsed(), Duration::from_secs(80));
    assert_eq!(session.idle_for(), Duration::ZERO);

    // 31 s of silence does end it.
    let error = session.list_folders().await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::Timeout {
                during: "LIST",
                seconds: 30,
                kind: TimeoutKind::Idle
            }
        ),
        "{error:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_short_answer_that_trickles_in_is_cut_off_at_the_total_limit() {
    // The same pace on a command with one short answer: the limit is on the
    // whole command, so it ends at 30 s although the server never went
    // quiet for that long.
    let script = "C: EXAMINE\nWAIT 20\nS: * 1 EXISTS\nWAIT 20\nS: {tag} OK examined\n";
    let (mut session, _server) = session(script).await;
    let started = tokio::time::Instant::now();
    let error = session.examine(&name("INBOX")).await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::Timeout {
                during: "EXAMINE",
                seconds: 30,
                kind: TimeoutKind::Total
            }
        ),
        "{error:?}"
    );
    assert_eq!(started.elapsed(), Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn a_body_that_keeps_arriving_is_not_cut_off_however_long_it_takes() {
    // 100 s between the pieces of a message, five minutes in total: within
    // the 120 s idle limit for body transfer every time (RL-5).
    let script = "C: FETCH\nWAIT 100\nS: * 1 FETCH (UID 1 BODY[] {10}\nWAIT 100\nSR: 01234\nWAIT 100\nSR: 56789\nS: )\nS: {tag} OK done\n";
    let (mut session, _server) = examined(script).await;
    let started = tokio::time::Instant::now();
    assert_eq!(session.fetch_message(uid(1)).await.unwrap().bytes, b"0123456789");
    assert_eq!(started.elapsed(), Duration::from_secs(300));
}

#[tokio::test]
async fn keepalive_reports_a_refusal_and_records_stray_lines() {
    let script = "C: NOOP\nS: * 6 EXISTS\nS: * XODD stray\nS: {tag} OK still here\nC: NOOP\nS: {tag} BAD go away\n";
    let (mut session, _server) = session(script).await;
    session.keepalive().await.unwrap();
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::UnrecognisedResponse {
            during: "NOOP",
            excerpt: "* XODD stray".into()
        }]
    );
    let refused = session.keepalive().await.unwrap_err();
    assert!(matches!(&refused, ImapError::CommandRefused { verb: "NOOP", text } if text == "go away"));
}

#[tokio::test]
async fn logout_succeeds_however_the_server_says_goodbye() {
    for goodbye in [
        "C: LOGOUT\nS: * BYE see you\nS: {tag} OK logged out\n",
        // BYE and then the connection closes without the tagged OK.
        "C: LOGOUT\nS: * BYE see you\nCLOSE\n",
        // The connection just closes.
        "C: LOGOUT\nCLOSE\n",
    ] {
        let (mut session, server) = session(goodbye).await;
        session.logout().await.unwrap();
        // Afterwards the session's records are still readable, and nothing
        // more can be sent.
        assert_eq!(session.audit().verbs(), ["LOGIN", "LOGOUT"]);
        assert!(matches!(session.keepalive().await, Err(ImapError::SessionUnusable)));
        drop(session);
        assert_eq!(server.finish().await.verbs(), ["LOGIN", "LOGOUT"]);
    }
}

// ----- The crate-wide error -------------------------------------------------------------------------

#[test]
fn an_imap_error_converts_into_the_crate_error_with_the_same_message() {
    let error = ImapError::MessageTooLarge {
        uid: uid(7),
        limit_bytes: 64,
    };
    let message = error.to_string();
    let wrapped: mailsave_core::Error = error.into();
    assert_eq!(wrapped.to_string(), message);
    assert!(matches!(
        wrapped,
        mailsave_core::Error::Imap(ImapError::MessageTooLarge { .. })
    ));
}

// ----- Typed details ----------------------------------------------------------------------------------

#[tokio::test]
async fn examine_reads_what_it_needs_and_ignores_the_rest() {
    // A Dovecot-shaped EXAMINE answer, plus a status line whose text the
    // strict parser refuses (an 8-bit byte) but whose code is still wanted.
    let script = "C: EXAMINE\n\
        S: * FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\n\
        S: * OK [PERMANENTFLAGS ()] Read-only mailbox.\n\
        S: * 2 EXISTS\n\
        S: * 2 RECENT\n\
        S: * OK [UNSEEN 2] First unseen.\n\
        S: * OK [UIDVALIDITY 0] g\\xfcltig\n\
        S: * OK [UIDNEXT 3] Predicted next UID\n\
        S: {tag} OK examined without saying read-only\n\
        C: FETCH\n\
        S: * 1 FETCH (UID 1 FLAGS (\\Recent \\Seen custom) INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 5)\n\
        S: * 2 FETCH (UID 2 FLAGS () INTERNALDATE \"01-Jan-0001 00:00:00 +1400\" RFC822.SIZE 5)\n\
        S: {tag} OK done\n";
    let (mut session, _server) = session(script).await;
    let examined = session.examine(&name("INBOX")).await.unwrap();
    assert_eq!(examined.exists, Some(2));
    assert_eq!(examined.uid_validity, Some(SourceEpoch::new(0)));
    assert_eq!(examined.uid_next, Some(3));
    // The server did not confirm read-only; that is reported, not assumed.
    assert!(!examined.read_only);
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::MailboxNumberRecovered {
            name: "UIDVALIDITY",
            value: 0
        }]
    );

    let found = session.fetch_metadata(&[uid(1), uid(2)]).await.unwrap();
    // \Recent is kept as observed, in the strict path too.
    assert_eq!(found[0].flags.to_vec(), ["\\Recent", "\\Seen", "custom"]);
    // A date before the year 1 in UTC is valid IMAP but not a usable instant.
    assert_eq!(found[1].server_date, mailsave_core::imap::ServerDate::Invalid);
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::InternalDateUnusable {
            uid: uid(2),
            reported: mailsave_core::imap::ServerDate::Invalid
        }]
    );
}

#[tokio::test]
async fn a_folder_with_a_hundred_thousand_messages_is_listed() {
    // The UID list of a large folder: every response is reduced to its UID
    // as it arrives.
    let mut script = String::from("C: FETCH 1:* UID\n");
    for number in 1..=100_000u32 {
        script.push_str(&format!("S: * {number} FETCH (UID {})\n", number * 2));
    }
    script.push_str("S: {tag} OK done\n");
    let (mut session, _server) = examined(&script).await;
    let uids = session.list_uids().await.unwrap();
    assert_eq!(uids.len(), 100_000);
    assert_eq!((uids[0], uids[99_999]), (uid(2), uid(200_000)));
    assert!(uids.windows(2).all(|pair| pair[0] < pair[1]));
}
