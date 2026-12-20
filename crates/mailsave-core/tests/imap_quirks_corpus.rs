//! The quirks corpus, replayed against the IMAP adapter (specification
//! LG-10).
//!
//! Every file in `tests/fixtures/quirks/` is a recorded or synthetic piece
//! of odd server behaviour. Each has a test here that states what section
//! 8.2 of the specification demands in that situation: the message bytes
//! are exact, one bad response fails one message or folder and never the
//! session, and every tolerance is recorded as a quirk.
//!
//! `every_corpus_file_has_a_test` fails when a file is added without a test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "common/imap_fake.rs"]
mod imap_fake;

use imap_fake::{FakeServer, Script};
use mailsave_core::archive::{DateOrigin, FolderWireName, SpecialUse};
use mailsave_core::clock::Timestamp;
use mailsave_core::ids::{SourceEpoch, SourceUid};
use mailsave_core::imap::{
    AuthMechanism, Credentials, FailureScope, FolderListing, FolderRole, ImapConnection, ImapError, MailboxReader,
    MechanismChoice, MessageProblem, NameEncoding, NamespaceKind, Quirk, ReadOnlySession, RemoteFolder, RoleSource,
    ServerDate, SessionOptions, SignIn, scan_folder,
};

/// Corpus files whose tests live elsewhere, with where.
const TESTED_ELSEWHERE: &[(&str, &str)] = &[
    // APPEND is a write, which the read-only session cannot send. These are
    // tested at the driver level in src/imap/driver_tests.rs.
    (
        "18-appenduid-zero.imap",
        "driver_tests::corpus_18_an_appenduid_of_zero_is_never_taken_for_a_uid",
    ),
    (
        "19-tagged-ok-broken-code.imap",
        "driver_tests::corpus_19_an_unparsable_tagged_ok_still_completes_the_command",
    ),
    (
        "20-appenduid-normal.imap",
        "driver_tests::corpus_20_a_correct_appenduid_is_read_from_the_tagged_ok",
    ),
];

/// Corpus files tested in this file. Kept as a list so that the check below
/// can compare it with the directory.
const TESTED_HERE: &[&str] = &[
    "01-wrong-rfc822-size.imap",
    "02-invalid-internaldate.imap",
    "03-internaldate-nil.imap",
    "04-unknown-response-code.imap",
    "05-unknown-untagged-response.imap",
    "06-missing-space-in-fetch.imap",
    "07-list-8bit-quoted-name.imap",
    "08-list-8bit-atom-name.imap",
    "09-list-invalid-mutf7.imap",
    "10-fetch-nul-in-literal.imap",
    "11-fetch-hostile-literal-bytes.imap",
    "12-bare-lf-response-lines.imap",
    "13-huge-literal-announcement.imap",
    "14-dovecot-waiting-greeting.imap",
    "15-namespace-dovecot.imap",
    "16-body-nil.imap",
    "17-list-nil-delimiter-noselect.imap",
    "21-list-raw-utf8-name.imap",
    "22-authenticate-xoauth2.imap",
    "23-uidvalidity-zero.imap",
    "24-xlist-roles.imap",
    "25-fetch-response-without-uid.imap",
    "26-inventory-one-bad-response.imap",
    "27-logindisabled.imap",
    "28-authenticate-cram-md5.imap",
    "29-preauth-greeting.imap",
    "30-xoauth2-refused.imap",
    "31-list-literal-duplicate-and-root.imap",
    "32-dovecot-special-use-list.imap",
    "33-bye-during-fetch.imap",
];

const PASSWORD: Credentials<'static> = Credentials::Password {
    username: "spike",
    password: "spike-pass",
};
const AUTO: MechanismChoice = MechanismChoice::Auto { link_encrypted: true };

fn uid(n: u32) -> SourceUid {
    SourceUid::new(n).unwrap()
}

fn inbox() -> FolderWireName {
    FolderWireName::new("INBOX").unwrap()
}

fn now() -> Timestamp {
    Timestamp::parse_rfc3339("2026-12-19T10:00:00Z").unwrap()
}

async fn open_with(script: Script, options: SessionOptions) -> (ImapConnection, FakeServer) {
    let (stream, server) = imap_fake::spawn(script);
    let connection = ImapConnection::open(Box::new(stream), options).await.unwrap();
    (connection, server)
}

/// Opens the named corpus file and signs in with the password.
async fn session_with(name: &str, options: SessionOptions) -> (ReadOnlySession, FakeServer, Script) {
    let script = imap_fake::load(name);
    let (mut connection, server) = open_with(script.clone(), options).await;
    connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    (connection.into_read_only_session().unwrap(), server, script)
}

async fn session(name: &str) -> (ReadOnlySession, FakeServer, Script) {
    session_with(name, SessionOptions::default()).await
}

/// The common part of every `fetch` scenario: open INBOX and fetch UID 1.
async fn fetch_first(session: &mut ReadOnlySession) -> Result<mailsave_core::imap::FetchedMessage, ImapError> {
    let examined = session.examine(&inbox()).await.unwrap();
    assert_eq!(examined.exists, Some(1));
    assert_eq!(examined.uid_validity, Some(SourceEpoch::new(42)));
    assert!(examined.read_only);
    session.fetch_message(uid(1)).await
}

/// Asserts the session survived: a NOOP completes, and only reading
/// commands were sent.
async fn assert_alive_and_read_only(mut session: ReadOnlySession, server: FakeServer) {
    session.keepalive().await.unwrap();
    assert!(session.audit().source_violations().is_empty());
    session.logout().await.unwrap();
    drop(session);
    let report = server.finish().await;
    assert_eq!(report.steps_left, 0, "the script was not played to the end");
    for verb in report.verbs() {
        assert!(
            mailsave_core::imap::is_source_safe(verb.trim_start_matches("UID ")),
            "{verb} was sent"
        );
    }
}

fn folder<'a>(listing: &'a FolderListing, display_name: &str) -> &'a RemoteFolder {
    listing
        .folders
        .iter()
        .find(|folder| folder.display_name == display_name)
        .unwrap_or_else(|| panic!("no folder {display_name:?} in {:?}", listing.folders))
}

fn names(listing: &FolderListing) -> Vec<&str> {
    listing
        .folders
        .iter()
        .map(|folder| folder.display_name.as_str())
        .collect()
}

#[test]
fn every_corpus_file_has_a_test() {
    let mut covered: Vec<String> = TESTED_HERE.iter().map(ToString::to_string).collect();
    covered.extend(TESTED_ELSEWHERE.iter().map(|(name, _)| (*name).to_owned()));
    covered.sort();
    assert_eq!(
        covered,
        imap_fake::corpus_files(),
        "every file in tests/fixtures/quirks needs a test (LG-10): add one and list the file here"
    );
}

#[tokio::test]
async fn case_01_wrong_size_is_tolerated_and_the_fetched_bytes_win() {
    let (mut session, server, script) = session("01-wrong-rfc822-size.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert_eq!(message.metadata.announced_size, Some(9999));
    assert!(!message.metadata.recovered);
    // LG-4: the mismatch is recorded.
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::SizeMismatch {
            uid: uid(1),
            announced: 9999,
            actual: 42
        }]
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_02_invalid_internaldate_fails_nothing_and_the_substitution_is_recorded() {
    let (mut session, server, script) = session("02-invalid-internaldate.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert!(message.metadata.recovered);
    assert_eq!(message.metadata.server_date, ServerDate::Invalid);
    // LG-5: no Date header in this message, so the fetch time is used and
    // the origin says so.
    let date = message.internal_date(now());
    assert_eq!((date.at, date.origin), (now(), DateOrigin::FetchTime));
    let quirks = session.take_quirks().quirks;
    assert!(matches!(&quirks[0], Quirk::FetchRecovered { uid: Some(1), excerpt } if !excerpt.contains("example.test")));
    assert_eq!(
        quirks[1],
        Quirk::InternalDateUnusable {
            uid: uid(1),
            reported: ServerDate::Invalid
        }
    );
    assert_eq!(quirks.len(), 2);
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_03_internaldate_nil_fails_nothing_and_the_substitution_is_recorded() {
    let (mut session, server, script) = session("03-internaldate-nil.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert_eq!(message.metadata.server_date, ServerDate::Nil);
    assert_eq!(message.metadata.announced_size, Some(30));
    assert_eq!(message.internal_date(now()).origin, DateOrigin::FetchTime);
    let quirks = session.take_quirks().quirks;
    assert!(matches!(quirks[0], Quirk::FetchRecovered { uid: Some(1), .. }));
    assert_eq!(
        quirks[1],
        Quirk::InternalDateUnusable {
            uid: uid(1),
            reported: ServerDate::Nil
        }
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_04_unknown_response_codes_are_ignored() {
    let (mut session, server, script) = session("04-unknown-response-code.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert_eq!(
        message.metadata.server_date,
        ServerDate::Valid(Timestamp::parse_rfc3339("2020-02-01T11:34:56Z").unwrap())
    );
    assert_eq!(message.internal_date(now()).origin, DateOrigin::Server);
    assert!(session.take_quirks().quirks.is_empty());
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_05_unknown_untagged_responses_are_recorded_and_the_fetch_succeeds() {
    let (mut session, server, script) = session("05-unknown-untagged-response.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    let quirks = session.take_quirks().quirks;
    assert_eq!(
        quirks,
        [
            Quirk::UnrecognisedResponse {
                during: "FETCH",
                excerpt: "* XSERVERINFO load=0.5 (busy)".into()
            },
            Quirk::UnrecognisedResponse {
                during: "FETCH",
                excerpt: "* 1 XWEIRD foo bar".into()
            },
        ]
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_06_a_missing_space_between_fetch_items_is_recovered() {
    let (mut session, server, script) = session("06-missing-space-in-fetch.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert!(message.metadata.recovered);
    assert!(message.metadata.is_seen());
    assert_eq!(
        message.metadata.server_date,
        ServerDate::Valid(Timestamp::parse_rfc3339("2020-02-01T11:34:56Z").unwrap())
    );
    assert!(matches!(
        &session.take_quirks().quirks[..],
        [Quirk::FetchRecovered { uid: Some(1), .. }]
    ));
    assert_alive_and_read_only(session, server).await;
}

/// Cases 07 and 08: the folder with the Latin-1 name keeps its bytes, gets
/// a lossy display name, and can be opened by those exact bytes.
async fn latin1_folder_name(name: &str) {
    let (mut session, server, _) = session(name).await;
    let listing = session.list_folders().await.unwrap();
    // The other folders on the same listing are unaffected (LG-2).
    assert_eq!(names(&listing), ["INBOX", "Sent", "Caf\u{fffd}"]);
    let cafe = folder(&listing, "Caf\u{fffd}");
    assert_eq!(cafe.wire_name.as_bytes(), b"Caf\xe9");
    assert_eq!(cafe.name_encoding, NameEncoding::Undecodable);
    assert_eq!(cafe.delimiter, Some('/'));
    assert!(cafe.selectable);
    assert!(cafe.attributes.contains("\\HasNoChildren"));
    assert!(
        matches!(&session.take_quirks().quirks[..], [Quirk::FolderLineRecovered { excerpt }] if excerpt.contains("Caf\\xe9"))
    );

    // LG-6: source access uses the wire bytes, here as a literal.
    session.examine(&cafe.wire_name.clone()).await.unwrap();
    session.logout().await.unwrap();
    drop(session);
    let report = server.finish().await;
    assert!(
        report.client_sent("EXAMINE {4}Caf\u{fffd}"),
        "{:?}",
        report.client_lines
    );
}

#[tokio::test]
async fn case_07_a_latin1_folder_name_in_a_quoted_string_keeps_its_bytes() {
    latin1_folder_name("07-list-8bit-quoted-name.imap").await;
}

#[tokio::test]
async fn case_08_a_latin1_folder_name_as_an_atom_keeps_its_bytes() {
    latin1_folder_name("08-list-8bit-atom-name.imap").await;
}

#[tokio::test]
async fn case_09_names_that_are_not_valid_modified_utf7_keep_their_bytes() {
    let (mut session, server, _) = session("09-list-invalid-mutf7.imap").await;
    let listing = session.list_folders().await.unwrap();
    assert_eq!(names(&listing), ["&AOk", "Bad&-x&Jjo!-", "日本語"]);
    assert_eq!(folder(&listing, "&AOk").name_encoding, NameEncoding::Undecodable);
    assert_eq!(folder(&listing, "&AOk").wire_name.as_bytes(), b"&AOk");
    assert_eq!(
        folder(&listing, "Bad&-x&Jjo!-").name_encoding,
        NameEncoding::Undecodable
    );
    assert_eq!(folder(&listing, "日本語").name_encoding, NameEncoding::ModifiedUtf7);
    assert_eq!(folder(&listing, "日本語").wire_name.as_bytes(), b"&ZeVnLIqe-");
    // The strict parser accepts these lines, so there is nothing to record.
    assert!(session.take_quirks().quirks.is_empty());
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_10_a_nul_byte_in_the_message_is_preserved() {
    let (mut session, server, script) = session("10-fetch-nul-in-literal.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    let expected = script.expect_body.unwrap();
    assert!(expected.contains(&0));
    assert_eq!(message.bytes, expected);
    assert!(message.metadata.recovered);
    assert_eq!(message.metadata.announced_size, Some(33));
    assert!(matches!(
        &session.take_quirks().quirks[..],
        [Quirk::FetchRecovered { uid: Some(1), .. }]
    ));
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_11_hostile_message_bytes_are_preserved_exactly() {
    let (mut session, server, script) = session("11-fetch-hostile-literal-bytes.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert!(!message.bytes.ends_with(b"\n"));
    assert!(session.take_quirks().quirks.is_empty());
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_12_lf_only_protocol_lines_are_accepted() {
    let (mut session, server, script) = session("12-bare-lf-response-lines.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert!(session.take_quirks().quirks.is_empty());
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_12_lf_only_lines_still_work_with_relaxation_switched_off() {
    // Without `crlf_relaxed` the library rejects every LF-only line. The
    // tolerant parser recovers the message and the driver recognises the
    // completion by its tag (ADR 0001, items 2 and 3).
    let strict = SessionOptions {
        crlf_relaxed: false,
        ..SessionOptions::default()
    };
    let (mut session, server, script) = session_with("12-bare-lf-response-lines.imap", strict).await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert!(message.metadata.recovered);
    let quirks = session.take_quirks().quirks;
    assert!(
        matches!(quirks[0], Quirk::CompletionRecovered { during: "FETCH", .. }),
        "{quirks:?}"
    );
    assert!(
        matches!(quirks[1], Quirk::FetchRecovered { uid: Some(1), .. }),
        "{quirks:?}"
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_13_a_huge_literal_announcement_followed_by_a_hang_up_is_a_clean_error() {
    let (mut session, server, _) = session("13-huge-literal-announcement.imap").await;
    let error = fetch_first(&mut session).await.unwrap_err();
    // 400 MB were announced and a few bytes sent. Nothing of that size was
    // allocated; the error is the end of the stream.
    assert!(
        matches!(error, ImapError::ConnectionClosed { during: "FETCH" }),
        "{error:?}"
    );
    assert_eq!(error.scope(), FailureScope::Session);
    assert!(matches!(session.keepalive().await, Err(ImapError::SessionUnusable)));
    drop(session);
    assert_eq!(server.finish().await.steps_left, 0);
}

#[tokio::test]
async fn case_14_the_real_capabilities_after_a_placeholder_greeting_are_used() {
    let script = imap_fake::load("14-dovecot-waiting-greeting.imap");
    let (mut connection, server) = open_with(script.clone(), SessionOptions::default()).await;
    assert_eq!(
        connection.greeting().text,
        "Waiting for authentication process to respond.."
    );
    // IM-1: the greeting had no capability list, so one was requested, and
    // the untagged OK that followed the placeholder was understood.
    assert!(connection.capabilities().has("UIDPLUS"));
    connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    let mut session = connection.into_read_only_session().unwrap();
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert_eq!(
        session.audit().verbs(),
        ["CAPABILITY", "LOGIN", "CAPABILITY", "EXAMINE", "UID FETCH"]
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_15_the_dovecot_namespace_response_is_understood() {
    let (mut session, server, _) = session("15-namespace-dovecot.imap").await;
    let listing = session.list_folders().await.unwrap();
    let namespaces = listing.namespaces.unwrap();
    assert_eq!(namespaces.personal.len(), 1);
    assert_eq!(namespaces.personal[0].prefix, b"");
    assert_eq!(namespaces.personal[0].delimiter, Some('/'));
    assert!(namespaces.other_users.is_empty());
    assert!(namespaces.shared.is_empty());
    assert!(session.take_quirks().quirks.is_empty());
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_16_a_nil_body_fails_that_message_only() {
    let (mut session, server, _) = session("16-body-nil.imap").await;
    let error = fetch_first(&mut session).await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::MessageUnavailable {
                problem: MessageProblem::BodyNil,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(error.scope(), FailureScope::Message);
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_17_a_flat_hierarchy_and_a_noselect_parent_are_recorded() {
    let (mut session, server, _) = session("17-list-nil-delimiter-noselect.imap").await;
    let listing = session.list_folders().await.unwrap();
    assert_eq!(listing.namespaces, None);
    let archive = folder(&listing, "Archive");
    assert_eq!(archive.delimiter, None);
    // IM-8: a non-selectable parent is listed but must not be fetched.
    assert!(!archive.selectable);
    assert!(archive.attributes.contains("\\Noselect"));
    assert!(archive.attributes.contains("\\HasChildren"));
    // It looks like an archive folder by name, but cannot hold mail.
    assert_eq!(archive.role, None);
    let inbox = folder(&listing, "INBOX");
    assert!(inbox.selectable);
    assert!(inbox.attributes.contains("\\XVendorFlag"));
    assert_eq!(inbox.namespace, NamespaceKind::Personal);
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_21_a_raw_utf8_folder_name_keeps_its_bytes_and_is_flagged() {
    let (mut session, server, _) = session("21-list-raw-utf8-name.imap").await;
    let listing = session.list_folders().await.unwrap();
    let cafe = folder(&listing, "Café");
    assert_eq!(cafe.wire_name.as_bytes(), "Café".as_bytes());
    assert_eq!(cafe.name_encoding, NameEncoding::RawUtf8);
    assert_eq!(
        folder(&listing, "Sent").role.map(|role| role.source),
        Some(RoleSource::NameHeuristic)
    );
    assert!(matches!(
        &session.take_quirks().quirks[..],
        [Quirk::FolderLineRecovered { .. }]
    ));
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_22_xoauth2_sends_the_documented_message_without_an_initial_response() {
    let script = imap_fake::load("22-authenticate-xoauth2.imap");
    let (mut connection, server) = open_with(script, SessionOptions::default()).await;
    let token = Credentials::OAuthToken {
        username: "spike@example.test",
        access_token: "synthetic-token",
    };
    let signed_in = connection.authenticate(&token, AUTO).await.unwrap();
    assert_eq!(signed_in, SignIn::Mechanism(AuthMechanism::XOAuth2));
    let session = connection.into_read_only_session().unwrap();
    assert_eq!(session.audit().verbs(), ["AUTHENTICATE", "CAPABILITY"]);
    drop(session);
    let report = server.finish().await;
    assert_eq!(report.client_lines[0], "M0001 AUTHENTICATE XOAUTH2");
    // base64 of "user=spike@example.test\x01auth=Bearer synthetic-token\x01\x01"
    assert_eq!(
        report.client_lines[1],
        "dXNlcj1zcGlrZUBleGFtcGxlLnRlc3QBYXV0aD1CZWFyZXIgc3ludGhldGljLXRva2VuAQE="
    );
}

#[tokio::test]
async fn case_23_a_uidvalidity_of_zero_is_kept_as_sent_and_recorded() {
    let (mut session, server, _) = session("23-uidvalidity-zero.imap").await;
    let examined = session.examine(&inbox()).await.unwrap();
    assert_eq!(examined.exists, Some(3));
    assert_eq!(examined.uid_validity, Some(SourceEpoch::new(0)));
    assert_eq!(examined.uid_next, Some(0));
    assert!(examined.read_only);
    assert_eq!(
        session.take_quirks().quirks,
        [
            Quirk::UnrecognisedResponse {
                during: "EXAMINE",
                excerpt: "* XVENDOR something nobody defined".into()
            },
            Quirk::MailboxNumberRecovered {
                name: "UIDVALIDITY",
                value: 0
            },
            Quirk::MailboxNumberRecovered {
                name: "UIDNEXT",
                value: 0
            },
        ]
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_24_roles_fall_back_to_xlist_and_then_to_well_known_names() {
    let (mut session, server, _) = session("24-xlist-roles.imap").await;
    let listing = session.list_folders().await.unwrap();
    let role = |name: &str| folder(&listing, name).role;
    let xlist = |role| {
        Some(FolderRole {
            role,
            source: RoleSource::Xlist,
        })
    };
    assert_eq!(role("[Gmail]/Sent Mail"), xlist(SpecialUse::Sent));
    assert_eq!(role("[Gmail]/Spam"), xlist(SpecialUse::Junk));
    assert_eq!(role("[Gmail]/All Mail"), xlist(SpecialUse::All));
    assert_eq!(role("[Gmail]/Starred"), xlist(SpecialUse::Flagged));
    assert_eq!(role("INBOX"), None);
    assert_eq!(role("[Gmail]"), None);
    // XLIST named no trash folder; the well-known name is a suggestion.
    assert_eq!(
        role("Trash"),
        Some(FolderRole {
            role: SpecialUse::Trash,
            source: RoleSource::NameHeuristic
        })
    );
    assert_eq!(folder(&listing, "Trash").to_new_folder().special_use, None);
    assert_eq!(
        folder(&listing, "[Gmail]/Spam").to_new_folder().special_use,
        Some(SpecialUse::Junk)
    );
    // The XLIST line nobody could read is recorded and costs nothing else.
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::FolderLineUnreadable {
            excerpt: "* XLIST garbage that is not a list line".into()
        }]
    );
    assert_eq!(session.audit().verbs(), ["LOGIN", "CAPABILITY", "LIST", "XLIST"]);
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_25_a_single_fetch_response_without_a_uid_is_accepted_and_recorded() {
    let (mut session, server, script) = session("25-fetch-response-without-uid.imap").await;
    let message = fetch_first(&mut session).await.unwrap();
    assert_eq!(message.bytes, script.expect_body.unwrap());
    assert_eq!(message.metadata.uid, uid(1));
    assert_eq!(message.metadata.flags.to_vec(), ["\\Answered"]);
    assert_eq!(message.metadata.server_date, ServerDate::Missing);
    assert_eq!(message.metadata.announced_size, None);
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::FetchWithoutUid { requested: uid(1) }]
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_26_one_unreadable_response_fails_one_message_of_the_inventory() {
    let (mut session, server, _) = session("26-inventory-one-bad-response.imap").await;
    let examined = session.examine(&inbox()).await.unwrap();
    assert_eq!((examined.exists, examined.uid_next), (Some(4), Some(9)));
    let inventory = scan_folder(&mut session, SessionOptions::DEFAULT_INVENTORY_BATCH)
        .await
        .unwrap();

    // LG-2: UID 5's response was unreadable; it is reported, and the other
    // three messages are unaffected. UID 77 was never asked for.
    assert_eq!(inventory.undescribed, [uid(5)]);
    let uids: Vec<u32> = inventory.messages.iter().map(|message| message.uid.get()).collect();
    assert_eq!(uids, [2, 3, 8]);

    let [second, third, eighth] = &inventory.messages[..] else {
        panic!("three messages expected")
    };
    assert_eq!(second.flags.to_vec(), ["$Forwarded", "\\Seen"]);
    assert_eq!(
        second.server_date,
        ServerDate::Valid(Timestamp::parse_rfc3339("2020-02-01T11:34:56Z").unwrap())
    );
    assert_eq!(second.announced_size, Some(1200));
    assert!(!second.recovered);

    assert_eq!(third.flags.to_vec(), ["\\Recent"]);
    assert_eq!(third.server_date, ServerDate::Nil);
    assert!(third.recovered);

    // Unknown system flags and keywords are kept exactly as spelled.
    assert_eq!(
        eighth.flags.to_vec(),
        ["\\Flagged", "\\XUnknownSystemFlag", "odd-keyword"]
    );
    assert_eq!(
        eighth.server_date,
        ServerDate::Valid(Timestamp::parse_rfc3339("2021-03-01T05:00:00Z").unwrap())
    );
    assert_eq!(eighth.announced_size, Some(4_000_000_000));

    let quirks = session.take_quirks().quirks;
    assert_eq!(quirks.len(), 3, "{quirks:?}");
    assert!(matches!(quirks[0], Quirk::FetchRecovered { uid: Some(3), .. }));
    assert!(matches!(&quirks[1], Quirk::FetchUnreadable { excerpt } if excerpt.starts_with("* 3 FETCH UID 5")));
    assert_eq!(
        quirks[2],
        Quirk::InternalDateUnusable {
            uid: uid(3),
            reported: ServerDate::Nil
        }
    );
    assert_eq!(
        session.audit().verbs(),
        ["LOGIN", "CAPABILITY", "EXAMINE", "UID FETCH", "UID FETCH"]
    );
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_27_logindisabled_is_reported_and_no_password_is_sent() {
    let script = imap_fake::load("27-logindisabled.imap");
    let (mut connection, server) = open_with(script, SessionOptions::default()).await;
    assert!(connection.capabilities().login_disabled());
    let error = connection
        .authenticate(&PASSWORD, MechanismChoice::Auto { link_encrypted: false })
        .await
        .unwrap_err();
    assert!(matches!(error, ImapError::LoginDisabled), "{error:?}");
    assert!(error.to_string().contains("LOGINDISABLED"));
    // Forcing LOGIN does not get round the server's rule either.
    let forced = connection
        .authenticate(&PASSWORD, MechanismChoice::Only(AuthMechanism::Login))
        .await
        .unwrap_err();
    assert!(matches!(forced, ImapError::LoginDisabled));
    assert!(matches!(
        connection.into_read_only_session(),
        Err(ImapError::NotAuthenticated)
    ));
    let report = server.finish().await;
    assert!(
        report.client_lines.is_empty(),
        "nothing may be sent: {:?}",
        report.client_lines
    );
}

#[tokio::test]
async fn case_28_cram_md5_answers_the_challenge_and_never_sends_the_password() {
    let script = imap_fake::load("28-authenticate-cram-md5.imap");
    let (mut connection, server) = open_with(script, SessionOptions::default()).await;
    let credentials = Credentials::Password {
        username: "tim",
        password: "tanstaaftanstaaf",
    };
    let signed_in = connection
        .authenticate(&credentials, MechanismChoice::Auto { link_encrypted: false })
        .await
        .unwrap();
    assert_eq!(signed_in, SignIn::Mechanism(AuthMechanism::CramMd5));
    // IM-1: the capabilities in the tagged OK replace the earlier ones, so
    // no CAPABILITY command is needed.
    assert!(connection.capabilities().has("NAMESPACE"));
    assert!(!connection.capabilities().login_disabled());
    assert_eq!(connection.audit().verbs(), ["AUTHENTICATE"]);
    drop(connection);
    let report = server.finish().await;
    assert_eq!(report.client_lines[0], "M0001 AUTHENTICATE CRAM-MD5");
    assert_eq!(
        report.client_lines[1],
        "dGltIGI5MTNhNjAyYzdlZGE3YTQ5NWI0ZTZlNzMzNGQzODkw"
    );
    assert!(!report.client_sent("tanstaaf"));
}

#[tokio::test]
async fn case_29_a_preauth_greeting_needs_no_credentials() {
    let script = imap_fake::load("29-preauth-greeting.imap");
    let (mut connection, server) = open_with(script, SessionOptions::default()).await;
    assert!(connection.greeting().preauthenticated);
    assert!(connection.capabilities().has("UIDPLUS"));
    let signed_in = connection.authenticate(&PASSWORD, AUTO).await.unwrap();
    assert_eq!(signed_in, SignIn::PreAuthenticated);
    assert_eq!(connection.take_quirks().quirks, [Quirk::PreAuthenticated]);
    let mut session = connection.into_read_only_session().unwrap();
    let examined = session.examine(&inbox()).await.unwrap();
    assert_eq!(examined.uid_validity, Some(SourceEpoch::new(7)));
    // An empty folder is not asked for its UIDs.
    assert!(session.list_uids().await.unwrap().is_empty());
    assert_eq!(session.audit().verbs(), ["CAPABILITY", "EXAMINE"]);
    drop(session);
    let report = server.finish().await;
    assert!(
        !report.client_sent("spike"),
        "no credentials may be sent: {:?}",
        report.client_lines
    );
}

#[tokio::test]
async fn case_30_a_refused_xoauth2_token_is_reported_without_the_token() {
    let script = imap_fake::load("30-xoauth2-refused.imap");
    let (mut connection, server) = open_with(script, SessionOptions::default()).await;
    let token = Credentials::OAuthToken {
        username: "spike@example.test",
        access_token: "canary-token-30",
    };
    let error = connection.authenticate(&token, AUTO).await.unwrap_err();
    match &error {
        ImapError::AuthenticationFailed {
            mechanism: "XOAUTH2",
            response,
        } => {
            assert_eq!(response, "Invalid credentials (Failure)");
        }
        other => panic!("{other:?}"),
    }
    assert!(!format!("{error} {error:?}").contains("canary"));
    assert_eq!(error.scope(), FailureScope::Session);
    drop(connection);
    let report = server.finish().await;
    assert_eq!(report.steps_left, 0);
    // The error challenge was answered with an empty response.
    assert_eq!(report.client_lines[2], "");
}

#[tokio::test]
async fn case_31_literal_names_duplicates_lower_case_inbox_and_the_root_are_handled() {
    let (mut session, server, _) = session("31-list-literal-duplicate-and-root.imap").await;
    let listing = session.list_folders().await.unwrap();
    assert_eq!(names(&listing), ["INBOX", "INBOX.He said \"hi\"", "INBOX.Sent"]);
    // IM-6: "inbox" is INBOX.
    assert_eq!(folder(&listing, "INBOX").wire_name.as_bytes(), b"INBOX");
    // The first of two lines for the same folder wins.
    assert!(!folder(&listing, "INBOX.Sent").attributes.contains("\\Marked"));
    // Directly under INBOX counts as top level for the name heuristic.
    assert_eq!(
        folder(&listing, "INBOX.Sent").role.map(|role| role.role),
        Some(SpecialUse::Sent)
    );
    // The empty root name cannot identify a folder.
    assert_eq!(
        session.take_quirks().quirks,
        [Quirk::FolderSkipped { excerpt: String::new() }]
    );

    // The name with quotes goes back to the server intact.
    let quoted = folder(&listing, "INBOX.He said \"hi\"").wire_name.clone();
    session.examine(&quoted).await.unwrap();
    session.logout().await.unwrap();
    drop(session);
    let report = server.finish().await;
    assert!(
        report.client_sent(r#"EXAMINE "INBOX.He said \"hi\"""#),
        "{:?}",
        report.client_lines
    );
}

#[tokio::test]
async fn case_32_dovecot_special_use_attributes_on_plain_list_give_the_roles() {
    let script = imap_fake::load("32-dovecot-special-use-list.imap");
    let (mut connection, server) = open_with(script, SessionOptions::default()).await;
    // The link is encrypted for this choice, so PLAIN is preferred to the
    // CRAM-MD5 the server also offers.
    assert_eq!(
        connection.authenticate(&PASSWORD, AUTO).await.unwrap(),
        SignIn::Mechanism(AuthMechanism::Plain)
    );
    assert!(connection.capabilities().has("SPECIAL-USE"));
    let mut session = connection.into_read_only_session().unwrap();
    let listing = session.list_folders().await.unwrap();
    let declared = |role| {
        Some(FolderRole {
            role,
            source: RoleSource::SpecialUse,
        })
    };
    assert_eq!(folder(&listing, "Drafts").role, declared(SpecialUse::Drafts));
    assert_eq!(folder(&listing, "Junk").role, declared(SpecialUse::Junk));
    assert_eq!(folder(&listing, "Sent").role, declared(SpecialUse::Sent));
    assert_eq!(folder(&listing, "Trash").role, declared(SpecialUse::Trash));
    assert_eq!(folder(&listing, "INBOX").role, None);
    let nested = folder(&listing, "Projects/Entwürfe");
    assert_eq!(nested.wire_name.as_bytes(), b"Projects/Entw&APw-rfe");
    assert_eq!(nested.name_encoding, NameEncoding::ModifiedUtf7);
    assert_eq!(nested.delimiter, Some('/'));
    assert_eq!(nested.namespace, NamespaceKind::Personal);
    assert!(nested.selectable);
    // "Projects" was never created itself: a parent that cannot be opened.
    assert!(!folder(&listing, "Projects").selectable);
    assert!(folder(&listing, "Projects/2026").selectable);
    assert!(session.take_quirks().quirks.is_empty());
    // The capabilities came with the tagged OK, so none were requested.
    assert_eq!(session.audit().verbs(), ["AUTHENTICATE", "NAMESPACE", "LIST"]);
    assert_alive_and_read_only(session, server).await;
}

#[tokio::test]
async fn case_33_a_bye_in_the_middle_of_a_fetch_is_reported_with_its_text() {
    let (mut session, server, _) = session("33-bye-during-fetch.imap").await;
    let error = fetch_first(&mut session).await.unwrap_err();
    match &error {
        ImapError::ServerBye { during: "FETCH", text } => assert_eq!(text, "Server shutting down for maintenance"),
        other => panic!("{other:?}"),
    }
    assert_eq!(error.scope(), FailureScope::Session);
    drop(session);
    assert_eq!(server.finish().await.steps_left, 0);
}
