//! Tests of the driver against the scripted fake server.
//!
//! These use the driver directly, below the session types, so they can send
//! commands the read-only session has no method for. That is how the
//! `APPEND` cases of the quirks corpus (18, 19, 20) are covered before the
//! writing side exists, and how the source guard is shown to refuse
//! commands the session could never build.

use std::pin::Pin;
use std::task::{Context, Poll};

use imap_types::flag::Flag;
use imap_types::sequence::SequenceSet;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::*;
use crate::imap::fake_server::{self, FakeServer};
use crate::imap::quirk::QuirkReport;

const GREETING: &str = "S: * OK [CAPABILITY IMAP4rev1] fake ready\n";

fn script(rest: &str) -> String {
    format!("{GREETING}{rest}")
}

async fn connect_with(text: &str, options: SessionOptions) -> (Driver, FakeServer) {
    let (stream, server) = fake_server::spawn_text(text);
    let mut driver = Driver::new(Box::new(stream), options);
    driver.read_greeting().await.unwrap();
    (driver, server)
}

async fn connect(text: &str) -> (Driver, FakeServer) {
    connect_with(text, SessionOptions::default()).await
}

async fn connect_corpus(name: &str) -> (Driver, FakeServer) {
    let (stream, server) = fake_server::spawn(fake_server::load(name));
    let mut driver = Driver::new(Box::new(stream), SessionOptions::default());
    driver.read_greeting().await.unwrap();
    (driver, server)
}

fn quirks(driver: &mut Driver) -> QuirkReport {
    driver.quirks().take()
}

/// LOGIN then the APPEND that corpus cases 18 to 20 expect.
async fn login_and_append(driver: &mut Driver) -> Exchange {
    let login = CommandBody::login("user", "synthetic-pass").unwrap();
    assert_eq!(
        driver.run(login, Wait::Total).await.unwrap().completion.kind,
        CompletionKind::Ok
    );
    let append = CommandBody::append("INBOX", vec![Flag::Seen], None, &b"Subject: q\r\n\r\nbody"[..]).unwrap();
    driver.run(append, Wait::Total).await.unwrap()
}

#[tokio::test]
async fn corpus_20_a_correct_appenduid_is_read_from_the_tagged_ok() {
    let (mut driver, server) = connect_corpus("20-appenduid-normal.imap").await;
    let exchange = login_and_append(&mut driver).await;
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    match exchange.completion.code {
        Some(Code::AppendUid { uid_validity, uid }) => {
            assert_eq!((uid_validity.get(), uid.get()), (42, 7));
        }
        other => panic!("expected APPENDUID, got {other:?}"),
    }
    assert!(quirks(&mut driver).quirks.is_empty());
    drop(driver);
    assert_eq!(server.finish().await.steps_left, 0);
}

#[tokio::test]
async fn corpus_18_an_appenduid_of_zero_is_never_taken_for_a_uid() {
    let (mut driver, _server) = connect_corpus("18-appenduid-zero.imap").await;
    let exchange = login_and_append(&mut driver).await;
    // The command succeeded, but the code is not a typed APPENDUID: the
    // writer must treat the destination UID as unknown, not as zero.
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    match exchange.completion.code {
        Some(Code::Other(other)) => assert!(other.inner().starts_with(b"APPENDUID")),
        other => panic!("expected an untyped code, got {other:?}"),
    }
    // The session is still usable.
    assert_eq!(
        driver
            .run(CommandBody::Noop, Wait::Total)
            .await
            .unwrap()
            .completion
            .kind,
        CompletionKind::Ok
    );
}

#[tokio::test]
async fn corpus_19_an_unparsable_tagged_ok_still_completes_the_command() {
    let (mut driver, _server) = connect_corpus("19-tagged-ok-broken-code.imap").await;
    let exchange = login_and_append(&mut driver).await;
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    // No code is read from a line that did not parse.
    assert!(exchange.completion.code.is_none());
    assert_eq!(exchange.completion.text, "[APPENDUID 42 7 Append completed");
    let report = quirks(&mut driver);
    assert!(
        matches!(&report.quirks[..], [Quirk::CompletionRecovered { during: "APPEND", excerpt }] if excerpt.contains("APPENDUID 42 7")),
        "{report:?}"
    );
    // The session is still usable.
    assert_eq!(
        driver
            .run(CommandBody::Noop, Wait::Total)
            .await
            .unwrap()
            .completion
            .kind,
        CompletionKind::Ok
    );
}

#[test]
fn a_completion_is_recovered_only_for_our_tag_and_a_status_word() {
    let recovered = recover_completion(b"M0003 no [oops not allowed\r\n", "M0003").unwrap();
    assert_eq!(recovered.kind, CompletionKind::No);
    assert_eq!(recovered.text, "[oops not allowed");
    assert_eq!(
        recover_completion(b"M0003 BAD\n", "M0003").unwrap().kind,
        CompletionKind::Bad
    );
    assert_eq!(recover_completion(b"M0003 OK", "M0003").unwrap().text, "");
    // Another tag, a tag that merely starts the same, untagged data, and a
    // word that is not a status.
    assert!(recover_completion(b"M0004 OK done\r\n", "M0003").is_none());
    assert!(recover_completion(b"M00033 OK done\r\n", "M0003").is_none());
    assert!(recover_completion(b"* OK [broken\r\n", "M0003").is_none());
    assert!(recover_completion(b"M0003 MAYBE done\r\n", "M0003").is_none());
    assert!(recover_completion(b"M0003", "M0003").is_none());
}

#[tokio::test]
async fn a_source_session_refuses_every_changing_command_before_sending_it() {
    let (mut driver, server) = connect(&script("")).await;
    driver.restrict_to_source_commands();
    let all = SequenceSet::try_from("1:*").unwrap();
    let forbidden: Vec<CommandBody<'static>> = vec![
        CommandBody::select("INBOX").unwrap(),
        CommandBody::create("New").unwrap(),
        CommandBody::delete("Old").unwrap(),
        CommandBody::Close,
        CommandBody::Expunge,
        CommandBody::ExpungeUid {
            sequence_set: all.clone(),
        },
        CommandBody::append("INBOX", vec![], None, &b"x"[..]).unwrap(),
        CommandBody::store(
            all.clone(),
            imap_types::flag::StoreType::Add,
            imap_types::flag::StoreResponse::Silent,
            vec![Flag::Seen],
            true,
        )
        .unwrap(),
        CommandBody::copy(all.clone(), "Other", true).unwrap(),
        CommandBody::r#move(all.clone(), "Other", true).unwrap(),
    ];
    for body in forbidden {
        let verb = body.name();
        match driver.run(body, Wait::Total).await {
            Err(ImapError::ForbiddenOnSource { verb: refused }) => assert_eq!(refused, verb),
            other => panic!("{verb} was not refused: {other:?}"),
        }
    }
    // A FETCH that would set \Seen: BODY[] without PEEK, RFC822, RFC822.TEXT.
    for item in [
        MessageDataItemName::BodyExt {
            section: None,
            partial: None,
            peek: false,
        },
        MessageDataItemName::Rfc822,
        MessageDataItemName::Rfc822Text,
    ] {
        let body = CommandBody::fetch(all.clone(), vec![MessageDataItemName::Uid, item], true).unwrap();
        assert!(matches!(
            driver.run(body, Wait::Total).await,
            Err(ImapError::ForbiddenOnSource { verb: "FETCH" })
        ));
    }
    let raw = RawCommand {
        verb: "XDELETE",
        arguments: "everything",
    };
    assert!(matches!(
        driver.run_raw(raw, Wait::Total).await,
        Err(ImapError::ForbiddenOnSource { verb: "XDELETE" })
    ));

    // A reading FETCH, including the FAST macro, is allowed.
    let peek = MessageDataItemName::BodyExt {
        section: None,
        partial: None,
        peek: true,
    };
    let body = CommandBody::fetch(all.clone(), vec![peek], true).unwrap();
    assert_eq!(
        driver.run(body, Wait::Total).await.unwrap().completion.kind,
        CompletionKind::Ok
    );
    let fast = CommandBody::fetch(all, imap_types::fetch::Macro::Fast, false).unwrap();
    assert_eq!(
        driver.run(fast, Wait::Total).await.unwrap().completion.kind,
        CompletionKind::Ok
    );

    // Nothing that was refused reached the audit or the wire.
    assert_eq!(driver.audit().verbs(), ["UID FETCH", "FETCH"]);
    assert!(driver.audit().source_violations().is_empty());
    drop(driver);
    assert_eq!(server.finish().await.verbs(), ["UID FETCH", "FETCH"]);
}

#[tokio::test]
async fn a_destination_session_changes_flags_only_by_uid_only_by_name_and_never_deleted() {
    use imap_types::flag::{StoreResponse, StoreType};
    let (mut driver, server) = connect(&script("")).await;
    driver.restrict_to_destination_commands();
    let one = SequenceSet::try_from("7").unwrap();
    let store = |kind, flags: Vec<Flag<'static>>, uid| {
        CommandBody::store(one.clone(), kind, StoreResponse::Silent, flags, uid).unwrap()
    };
    let forbidden = [
        // Without UID: a sequence number may mean another message.
        store(StoreType::Add, vec![Flag::Seen], false),
        // Replacing the whole list would wipe flags nobody named.
        store(StoreType::Replace, vec![Flag::Seen], true),
        // \Deleted is never set and never cleared.
        store(StoreType::Add, vec![Flag::Deleted], true),
        store(StoreType::Remove, vec![Flag::Seen, Flag::Deleted], true),
    ];
    for body in forbidden {
        assert!(matches!(
            driver.run(body, Wait::Total).await,
            Err(ImapError::ForbiddenOnDestination { verb: "STORE" })
        ));
    }
    for body in [
        CommandBody::Expunge,
        CommandBody::Close,
        CommandBody::delete("Old").unwrap(),
        CommandBody::copy(one.clone(), "Other", true).unwrap(),
    ] {
        let verb = body.name();
        match driver.run(body, Wait::Total).await {
            Err(ImapError::ForbiddenOnDestination { verb: refused }) => assert_eq!(refused, verb),
            other => panic!("{verb} was not refused: {other:?}"),
        }
    }
    // What flag sync does send goes through.
    for body in [
        CommandBody::select("INBOX").unwrap(),
        store(StoreType::Add, vec![Flag::Seen], true),
        store(StoreType::Remove, vec![Flag::Flagged], true),
    ] {
        assert_eq!(
            driver.run(body, Wait::Total).await.unwrap().completion.kind,
            CompletionKind::Ok
        );
    }
    assert_eq!(driver.audit().verbs(), ["SELECT", "UID STORE", "UID STORE"]);
    drop(driver);
    assert_eq!(server.finish().await.verbs(), ["SELECT", "UID STORE", "UID STORE"]);
}

#[tokio::test]
async fn the_audit_records_what_is_sent_including_uid_forms_and_violations() {
    let (mut driver, _server) = connect(&script("")).await;
    let all = SequenceSet::try_from("1:*").unwrap();
    driver
        .run(CommandBody::select("INBOX").unwrap(), Wait::Total)
        .await
        .unwrap();
    driver
        .run(CommandBody::ExpungeUid { sequence_set: all }, Wait::Total)
        .await
        .unwrap();
    driver.run(CommandBody::Noop, Wait::Total).await.unwrap();
    assert_eq!(driver.audit().verbs(), ["SELECT", "UID EXPUNGE", "NOOP"]);
    let violations: Vec<String> = driver
        .audit()
        .source_violations()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(violations, ["SELECT", "UID EXPUNGE"]);
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_times_out_and_the_connection_is_then_unusable() {
    let (mut driver, _server) = connect(&script("C: NOOP\nHANG\n")).await;
    let started = Instant::now();
    let error = driver.run(CommandBody::Noop, Wait::Total).await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::Timeout {
                during: "NOOP",
                seconds: 30,
                kind: TimeoutKind::Total
            }
        ),
        "{error:?}"
    );
    assert_eq!(started.elapsed(), Duration::from_secs(30));
    // What the server might still send is unknown, so nothing more is sent.
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));
    let raw = RawCommand {
        verb: "XLIST",
        arguments: "\"\" \"*\"",
    };
    assert!(matches!(
        driver.run_raw(raw, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));
    assert_eq!(driver.audit().verbs(), ["NOOP"]);
}

#[tokio::test(start_paused = true)]
async fn each_kind_of_wait_uses_its_own_limit() {
    let options = SessionOptions {
        metadata_timeout: Duration::from_secs(7),
        body_idle_timeout: Duration::from_secs(50),
        ..SessionOptions::default()
    };
    for (wait, seconds, kind) in [
        (Wait::ListingIdle, 7, TimeoutKind::Idle),
        (Wait::BodyIdle, 50, TimeoutKind::Idle),
        (Wait::Total, 7, TimeoutKind::Total),
    ] {
        let (mut driver, _server) = connect_with(&script("C: NOOP\nHANG\n"), options.clone()).await;
        let started = Instant::now();
        match driver.run(CommandBody::Noop, wait).await {
            Err(ImapError::Timeout {
                seconds: limit,
                kind: found,
                ..
            }) => assert_eq!((limit, found), (seconds, kind)),
            other => panic!("expected a timeout, got {other:?}"),
        }
        assert_eq!(started.elapsed(), Duration::from_secs(seconds));
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_times_out_the_greeting() {
    let (stream, _server) = fake_server::spawn_text("HANG\n");
    let mut driver = Driver::new(Box::new(stream), SessionOptions::default());
    let error = driver.read_greeting().await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::Timeout {
                during: "the greeting",
                seconds: 30,
                ..
            }
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_bye_greeting_and_a_non_imap_greeting_are_refused() {
    let (stream, _server) = fake_server::spawn_text("S: * BYE too many connections\n");
    let mut driver = Driver::new(Box::new(stream), SessionOptions::default());
    match driver.read_greeting().await {
        Err(ImapError::ServerRefused { text }) => assert_eq!(text, "too many connections"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));

    let (stream, _server) = fake_server::spawn_text("S: 220 mail.example.test ESMTP ready\n");
    let mut driver = Driver::new(Box::new(stream), SessionOptions::default());
    match driver.read_greeting().await {
        Err(ImapError::GreetingUnreadable { excerpt }) => assert_eq!(excerpt, "220 mail.example.test ESMTP ready"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_preauth_greeting_and_its_capabilities_are_reported() {
    let (stream, _server) = fake_server::spawn_text("S: * PREAUTH [CAPABILITY IMAP4rev1 UIDPLUS] already signed in\n");
    let mut driver = Driver::new(Box::new(stream), SessionOptions::default());
    let greeting = driver.read_greeting().await.unwrap();
    assert!(greeting.preauthenticated);
    assert_eq!(
        greeting.capabilities,
        Some(vec!["IMAP4REV1".to_owned(), "UIDPLUS".to_owned()])
    );
    assert_eq!(greeting.text, "already signed in");
}

#[tokio::test]
async fn the_server_hanging_up_is_reported_with_its_bye_if_it_sent_one() {
    let (mut driver, _server) = connect(&script("C: NOOP\nCLOSE\n")).await;
    let error = driver.run(CommandBody::Noop, Wait::Total).await.unwrap_err();
    assert!(
        matches!(error, ImapError::ConnectionClosed { during: "NOOP" }),
        "{error:?}"
    );

    let (mut driver, _server) = connect(&script("C: NOOP\nS: * BYE shutting down for maintenance\nCLOSE\n")).await;
    match driver.run(CommandBody::Noop, Wait::Total).await {
        Err(ImapError::ServerBye { during: "NOOP", text }) => assert_eq!(text, "shutting down for maintenance"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));
}

#[tokio::test]
async fn stray_responses_are_recorded_and_do_not_end_the_command() {
    let text = script(
        "C: NOOP\n\
         S: ZZ99 OK a completion nobody asked for\n\
         S: + a continuation nobody asked for\n\
         S: * 3 EXISTS\n\
         S: * NO [ALERT] disk nearly full\n\
         S: {tag} OK done\n",
    );
    let (mut driver, _server) = connect(&text).await;
    let exchange = driver.run(CommandBody::Noop, Wait::Total).await.unwrap();
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    assert!(matches!(exchange.data[..], [Data::Exists(3)]));
    assert_eq!(exchange.statuses.len(), 1);
    assert!(exchange.rejected.is_empty());
    let report = quirks(&mut driver);
    assert_eq!(report.quirks.len(), 2, "{report:?}");
    assert!(matches!(&report.quirks[0], Quirk::UnrecognisedResponse { excerpt, .. } if excerpt.contains("ZZ99")));
    assert!(
        matches!(&report.quirks[1], Quirk::UnrecognisedResponse { excerpt, .. } if excerpt.contains("continuation"))
    );
}

#[tokio::test]
async fn a_literal_refused_with_bad_completes_the_command_and_keeps_the_session() {
    // The mailbox name needs a literal; the server answers BAD instead of
    // "+", which is how RFC 3501 section 7.5 says a literal is refused.
    let text = script("C: EXAMINE\nS: {tag} BAD literals are not welcome here\n");
    let (mut driver, server) = connect(&text).await;
    let body = CommandBody::examine(&b"Caf\xe9"[..]).unwrap();
    let exchange = driver.run(body, Wait::Total).await.unwrap();
    assert_eq!(exchange.completion.kind, CompletionKind::Bad);
    assert_eq!(exchange.completion.text, "literals are not welcome here");
    // The literal's bytes were never sent, and the session is still in step.
    assert_eq!(
        driver
            .run(CommandBody::Noop, Wait::Total)
            .await
            .unwrap()
            .completion
            .kind,
        CompletionKind::Ok
    );
    drop(driver);
    let report = server.finish().await;
    assert_eq!(report.client_lines[0], "M0001 EXAMINE {4}");
    assert_eq!(report.verbs(), ["EXAMINE", "NOOP"]);
}

#[tokio::test]
async fn a_literal_refused_with_no_gives_up_the_connection_instead_of_stalling() {
    // The library only recognises BAD as a refused literal. After a NO it
    // would wait for ever to send the literal, so the driver ends the
    // session rather than let the next command time out.
    let text = script("C: EXAMINE\nS: {tag} NO no such mailbox\n");
    let (mut driver, _server) = connect(&text).await;
    let body = CommandBody::examine(&b"Caf\xe9"[..]).unwrap();
    let exchange = driver.run(body, Wait::Total).await.unwrap();
    assert_eq!(exchange.completion.kind, CompletionKind::No);
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));
}

#[tokio::test]
async fn a_recovered_completion_before_the_command_was_fully_sent_gives_up_the_connection() {
    // The refusal of the literal is itself unparsable. The library is still
    // waiting to send the literal, so the connection cannot be trusted.
    let text = script("C: EXAMINE\nS: {tag} NO [never closed\n");
    let (mut driver, _server) = connect(&text).await;
    let body = CommandBody::examine(&b"Caf\xe9"[..]).unwrap();
    let exchange = driver.run(body, Wait::Total).await.unwrap();
    assert_eq!(exchange.completion.kind, CompletionKind::No);
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));
}

#[tokio::test]
async fn a_name_that_needs_a_literal_is_sent_byte_for_byte() {
    let text = script("C+: EXAMINE\nS: * 0 EXISTS\nS: {tag} OK [READ-ONLY] done\n");
    let (mut driver, server) = connect(&text).await;
    let body = CommandBody::examine(&b"Caf\xe9 \"x\""[..]).unwrap();
    assert_eq!(
        driver.run(body, Wait::Total).await.unwrap().completion.kind,
        CompletionKind::Ok
    );
    drop(driver);
    let report = server.finish().await;
    // The fake server shows bytes that are not UTF-8 as U+FFFD.
    assert_eq!(report.client_lines, ["M0001 EXAMINE {8}Caf\u{fffd} \"x\""]);
}

#[tokio::test]
async fn a_raw_command_is_written_as_fixed_text_and_its_lines_come_back_rejected() {
    let text = script(
        "C: XLIST \"\" \"*\"\n\
         S: * XLIST (\\HasNoChildren \\Sent) \"/\" \"Sent Mail\"\n\
         S: {tag} OK xlist done\n",
    );
    let (mut driver, server) = connect(&text).await;
    let raw = RawCommand {
        verb: "XLIST",
        arguments: "\"\" \"*\"",
    };
    let exchange = driver.run_raw(raw, Wait::ListingIdle).await.unwrap();
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    assert_eq!(exchange.rejected.len(), 1);
    assert!(exchange.rejected[0].starts_with(b"* XLIST"));
    // The next library-built command still works: raw and typed commands
    // can be interleaved (ADR 0001, item 8, which had not been tried).
    assert_eq!(
        driver
            .run(CommandBody::Noop, Wait::Total)
            .await
            .unwrap()
            .completion
            .kind,
        CompletionKind::Ok
    );
    assert_eq!(driver.audit().verbs(), ["XLIST", "NOOP"]);
    drop(driver);
    assert_eq!(
        server.finish().await.client_lines,
        ["M0001 XLIST \"\" \"*\"", "M0002 NOOP"]
    );
}

#[tokio::test]
async fn an_oversized_response_is_discarded_without_being_kept_and_the_session_survives() {
    // A 300 KiB literal against a ceiling of 1 KiB (plus framing allowance).
    let literal = "x".repeat(300 * 1024);
    let text = script(&format!(
        "C: FETCH\nS: * 1 FETCH (UID 1 BODY[] {{len:next}}\nSR: {literal}\nS: )\nS: {{tag}} OK fetch done\n"
    ));
    let options = SessionOptions {
        max_message_bytes: 1024,
        ..SessionOptions::default()
    };
    let (mut driver, _server) = connect_with(&text, options).await;
    let peek = MessageDataItemName::BodyExt {
        section: None,
        partial: None,
        peek: true,
    };
    let body = CommandBody::fetch(1, vec![peek], true).unwrap();
    let exchange = driver.run(body, Wait::BodyIdle).await.unwrap();
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    assert_eq!(exchange.oversized, 1);
    assert!(exchange.data.is_empty());
    assert!(exchange.rejected.is_empty());
    let report = quirks(&mut driver);
    match &report.quirks[..] {
        [
            Quirk::OversizedResponse {
                during: "FETCH",
                limit_bytes,
                excerpt,
            },
        ] => {
            assert_eq!(*limit_bytes, 1024 + 64 * 1024);
            assert!(excerpt.starts_with("* 1 FETCH (UID 1 BODY[] {307200}"), "{excerpt}");
            assert!(!excerpt.contains("xxxx"), "{excerpt}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        driver
            .run(CommandBody::Noop, Wait::Total)
            .await
            .unwrap()
            .completion
            .kind,
        CompletionKind::Ok
    );
}

#[tokio::test]
async fn a_failing_sasl_responder_cancels_the_exchange_and_its_error_is_returned() {
    let text = script("C: AUTHENTICATE PLAIN\nS: + \nCL: the cancellation\nS: {tag} BAD authentication cancelled\n");
    let (mut driver, server) = connect(&text).await;
    let mut respond = |_challenge: &[u8]| -> Result<Vec<u8>, ImapError> {
        Err(ImapError::AuthenticationFailed {
            mechanism: "PLAIN",
            response: "responder gave up".into(),
        })
    };
    let error = driver
        .authenticate(AuthMechanism::Plain, &mut respond)
        .await
        .unwrap_err();
    assert!(matches!(error, ImapError::AuthenticationFailed { response, .. } if response == "responder gave up"));
    // The exchange was cancelled cleanly, so the connection is still good.
    assert_eq!(
        driver
            .run(CommandBody::Noop, Wait::Total)
            .await
            .unwrap()
            .completion
            .kind,
        CompletionKind::Ok
    );
    drop(driver);
    assert_eq!(server.finish().await.client_lines[1], "*");
}

#[tokio::test]
async fn an_unparsable_completion_during_authenticate_gives_up_the_connection() {
    let text = script("C: AUTHENTICATE PLAIN\nS: + \nCL: response\nS: {tag} OK [never closed\n");
    let (mut driver, _server) = connect(&text).await;
    let mut respond = |_challenge: &[u8]| -> Result<Vec<u8>, ImapError> { Ok(b"\0u\0p".to_vec()) };
    let exchange = driver.authenticate(AuthMechanism::Plain, &mut respond).await.unwrap();
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));
}

#[tokio::test]
async fn a_plain_text_challenge_counts_as_empty() {
    let text = script("C: AUTHENTICATE PLAIN\nS: + please go ahead!\nCL: response\nS: {tag} OK done\n");
    let (mut driver, _server) = connect(&text).await;
    let mut seen = Vec::new();
    let mut respond = |challenge: &[u8]| -> Result<Vec<u8>, ImapError> {
        seen.push(challenge.to_vec());
        Ok(b"x".to_vec())
    };
    driver.authenticate(AuthMechanism::Plain, &mut respond).await.unwrap();
    assert_eq!(seen, [Vec::<u8>::new()]);
}

#[tokio::test]
async fn sign_in_commands_never_reach_the_transcript() {
    let text = script(
        "C: LOGIN\nS: {tag} OK logged in\n\
         C: AUTHENTICATE PLAIN\nS: + \nCL: response\nS: {tag} OK done\n\
         C: NOOP\nS: {tag} OK noop\n",
    );
    let options = SessionOptions {
        capture_transcript: true,
        ..SessionOptions::default()
    };
    let (mut driver, _server) = connect_with(&text, options).await;
    // A password with a space is sent quoted; one with a quote may be sent
    // as a literal. Neither form may show up.
    let login = CommandBody::login("canary-user", "canary pass\"word").unwrap();
    driver.run(login, Wait::Total).await.unwrap();
    let mut respond = |_challenge: &[u8]| -> Result<Vec<u8>, ImapError> { Ok(b"\0canary-user\0canary-sasl".to_vec()) };
    driver.authenticate(AuthMechanism::Plain, &mut respond).await.unwrap();
    driver.run(CommandBody::Noop, Wait::Total).await.unwrap();

    let transcript = driver.transcript().unwrap().to_text();
    assert_eq!(
        transcript,
        "S: * OK [CAPABILITY IMAP4rev1] fake ready\n\
         C: M0001 LOGIN <credentials removed>\n\
         S: M0001 OK logged in\n\
         C: M0002 AUTHENTICATE PLAIN <credentials removed>\n\
         S: + \n\
         S: M0002 OK done\n\
         C: M0003 NOOP\n\
         S: M0003 OK noop\n"
    );
    // "canary" in any form: plain, or as the base64 of the SASL message.
    assert!(!transcript.contains("canary"));
    assert!(!transcript.contains("AGNhbmFyeS11c2VyAGNhbmFyeS1zYXNs"));
    // The driver's own Debug output shows no queued command either.
    assert!(!format!("{driver:?}").contains("canary"));
}

#[tokio::test]
async fn without_capture_there_is_no_transcript() {
    let (driver, _server) = connect(&script("")).await;
    assert!(driver.transcript().is_none());
    assert_eq!(driver.options(), &SessionOptions::default());
}

#[tokio::test(start_paused = true)]
async fn idle_time_counts_from_the_last_completed_command() {
    let (mut driver, _server) = connect(&script("")).await;
    tokio::time::advance(Duration::from_secs(90)).await;
    assert_eq!(driver.idle_for(), Duration::from_secs(90));
    driver.run(CommandBody::Noop, Wait::Total).await.unwrap();
    assert_eq!(driver.idle_for(), Duration::ZERO);
}

#[tokio::test]
async fn bare_lf_lines_are_rejected_only_when_relaxation_is_off() {
    let text = "SR: * OK ready\\r\\n\nC: NOOP\nSR: * 2 EXISTS\\n\nSR: {tag} OK done\\n\n";
    let strict = SessionOptions {
        crlf_relaxed: false,
        ..SessionOptions::default()
    };
    let (mut driver, _server) = connect_with(text, strict).await;
    let exchange = driver.run(CommandBody::Noop, Wait::Total).await.unwrap();
    // Both lines were rejected; the completion was recovered by its tag.
    assert_eq!(exchange.completion.kind, CompletionKind::Ok);
    assert_eq!(exchange.rejected, [b"* 2 EXISTS\n".to_vec()]);
    assert!(matches!(
        &quirks(&mut driver).quirks[..],
        [Quirk::CompletionRecovered { .. }]
    ));

    let (mut driver, _server) = connect(text).await;
    let exchange = driver.run(CommandBody::Noop, Wait::Total).await.unwrap();
    assert!(matches!(exchange.data[..], [Data::Exists(2)]));
    assert!(quirks(&mut driver).quirks.is_empty());
}

/// A stream whose reads and writes fail, or that accepts writes and never
/// finishes them.
struct BrokenStream {
    fail_writes: bool,
    stall_writes: bool,
}

impl AsyncRead for BrokenStream {
    fn poll_read(self: Pin<&mut Self>, _cx: &mut Context<'_>, _buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset by peer",
        )))
    }
}

impl AsyncWrite for BrokenStream {
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        if self.stall_writes {
            Poll::Pending
        } else if self.fail_writes {
            Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed")))
        } else {
            Poll::Ready(Ok(buf.len()))
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn driver_on(stream: BrokenStream) -> Driver {
    // The greeting is declared consumed so that a command can be sent at once.
    let options = SessionOptions {
        greeting: GreetingMode::AlreadyConsumed,
        ..SessionOptions::default()
    };
    Driver::new(Box::new(stream), options)
}

#[tokio::test]
async fn read_and_write_errors_are_reported_with_the_command_and_break_the_connection() {
    let mut driver = driver_on(BrokenStream {
        fail_writes: false,
        stall_writes: false,
    });
    match driver.run(CommandBody::Noop, Wait::Total).await {
        Err(ImapError::Io { during: "NOOP", source }) => assert_eq!(source.kind(), std::io::ErrorKind::ConnectionReset),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));

    let mut driver = driver_on(BrokenStream {
        fail_writes: true,
        stall_writes: false,
    });
    match driver.run(CommandBody::Noop, Wait::Total).await {
        Err(ImapError::Io { during: "NOOP", source }) => assert_eq!(source.kind(), std::io::ErrorKind::BrokenPipe),
        other => panic!("{other:?}"),
    }
    let raw = RawCommand {
        verb: "XLIST",
        arguments: "\"\" \"*\"",
    };
    let mut driver = driver_on(BrokenStream {
        fail_writes: true,
        stall_writes: false,
    });
    assert!(matches!(
        driver.run_raw(raw, Wait::Total).await,
        Err(ImapError::Io { during: "XLIST", .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_write_that_never_finishes_times_out() {
    let mut driver = driver_on(BrokenStream {
        fail_writes: false,
        stall_writes: true,
    });
    let error = driver.run(CommandBody::Noop, Wait::Total).await.unwrap_err();
    assert!(
        matches!(
            error,
            ImapError::Timeout {
                during: "NOOP",
                seconds: 30,
                kind: TimeoutKind::Total
            }
        ),
        "{error:?}"
    );
    // Closing a stalled connection does not hang either.
    driver.close().await;
}

#[tokio::test(start_paused = true)]
async fn a_total_deadline_that_has_passed_stops_the_next_read_and_write() {
    let deadline = Deadline::Total {
        end: Instant::now(),
        limit: Duration::from_secs(30),
    };
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(deadline.allowance().is_none());
    let mut driver = driver_on(BrokenStream {
        fail_writes: false,
        stall_writes: false,
    });
    assert!(matches!(
        driver.read(&deadline, "NOOP").await,
        Err(ImapError::Timeout {
            kind: TimeoutKind::Total,
            ..
        })
    ));
    let mut driver = driver_on(BrokenStream {
        fail_writes: false,
        stall_writes: false,
    });
    assert!(matches!(
        driver.write(b"x", &deadline, "NOOP").await,
        Err(ImapError::Timeout { seconds: 30, .. })
    ));
    assert!(matches!(
        driver.run(CommandBody::Noop, Wait::Total).await,
        Err(ImapError::SessionUnusable)
    ));
    assert_eq!(
        Deadline::Idle {
            limit: Duration::from_secs(9)
        }
        .allowance(),
        Some(Duration::from_secs(9))
    );
}
