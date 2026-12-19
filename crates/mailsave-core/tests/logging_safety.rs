//! The IMAP protocol library must never be able to put a password or a
//! message into a log.
//!
//! `imap-next` writes every protocol fragment it reads or sends, sign-in
//! commands and message bodies included, as `tracing` events at TRACE
//! level. MailSave closes that door at compile time: the workspace turns
//! on `tracing`'s `max_level_debug` and `release_max_level_debug`
//! features, which remove TRACE events from every crate of any program
//! that links `mailsave-core`. Whatever logger is set up later, and at
//! whatever level, the events do not exist.
//!
//! These tests fail if that protection is taken away:
//!
//! - the compile-time cap is below TRACE;
//! - a subscriber that asks for everything sees no TRACE event and no
//!   canary while a session signs in and fetches a message;
//! - `tracing`'s `log` and `log-always` features are off, so events are
//!   not forwarded to the `log` crate, where the desktop app's file logger
//!   would pick them up.
//!
//! The rule is written down in AGENTS.md under "Safety rules".

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "common/imap_fake.rs"]
mod imap_fake;

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use mailsave_core::archive::FolderWireName;
use mailsave_core::ids::SourceUid;
use mailsave_core::imap::{Credentials, ImapConnection, MailboxReader, MechanismChoice, SessionOptions};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

const PASSWORD_CANARY: &str = "canary-Pa55w0rd-trace-41c7";
const BODY_CANARY: &str = "canary-message-body-8e02";

/// A subscriber that wants every event at every level and keeps them all.
struct Everything(Arc<Mutex<Vec<(Level, String)>>>);

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for Everything {
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        let mut text = Text(format!("span {}", attributes.metadata().name()));
        attributes.record(&mut text);
        self.0.lock().unwrap().push((*attributes.metadata().level(), text.0));
        Id::from_u64(1)
    }
    fn record(&self, _span: &Id, _values: &Record<'_>) {}
    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut text = Text(event.metadata().target().to_owned());
        event.record(&mut text);
        self.0.lock().unwrap().push((*event.metadata().level(), text.0));
    }
    fn enter(&self, _span: &Id) {}
    fn exit(&self, _span: &Id) {}
}

#[test]
fn trace_events_are_compiled_out() {
    assert!(
        tracing::level_filters::STATIC_MAX_LEVEL < Level::TRACE,
        "tracing must be capped below TRACE at compile time (features max_level_debug and \
         release_max_level_debug in the workspace Cargo.toml): imap-next logs passwords and message \
         bodies at TRACE"
    );
}

#[test]
fn a_subscriber_that_asks_for_everything_sees_no_secret_and_no_trace_event() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tracing::subscriber::with_default(Everything(seen.clone()), || {
        // Proof that the subscriber works: this DEBUG event must arrive.
        tracing::debug!("control event");
        // And this TRACE event must not, because the level is compiled out.
        tracing::trace!(secret = PASSWORD_CANARY, "an event above the cap");
        runtime.block_on(async {
            let body = format!("Subject: x\r\n\r\n{BODY_CANARY}\r\n");
            let script = format!(
                "S: * OK [CAPABILITY IMAP4rev1] fake ready\n\
                 C+: LOGIN\nS: {{tag}} OK [CAPABILITY IMAP4rev1] in\n\
                 C: EXAMINE\nS: * 1 EXISTS\nS: * OK [UIDVALIDITY 1] valid\nS: {{tag}} OK [READ-ONLY] done\n\
                 C: FETCH\nS: * 1 FETCH (UID 1 BODY[] {{len:next}}\nSR: {}\nS: )\nS: {{tag}} OK done\n",
                body.replace('\r', "\\r").replace('\n', "\\n"),
            );
            let (stream, server) = imap_fake::spawn_text(&script);
            let mut connection = ImapConnection::open(Box::new(stream), SessionOptions::default())
                .await
                .unwrap();
            let credentials = Credentials::Password {
                username: "ada",
                password: PASSWORD_CANARY,
            };
            connection
                .authenticate(&credentials, MechanismChoice::Auto { link_encrypted: true })
                .await
                .unwrap();
            let mut session = connection.into_read_only_session().unwrap();
            session.examine(&FolderWireName::new("INBOX").unwrap()).await.unwrap();
            let message = session.fetch_message(SourceUid::new(1).unwrap()).await.unwrap();
            assert_eq!(message.bytes, body.as_bytes());
            drop(session);
            // The password and the body really crossed the wire.
            let report = server.finish().await;
            assert!(report.client_sent(PASSWORD_CANARY));
        });
    });
    let seen = seen.lock().unwrap();
    assert!(
        seen.iter()
            .any(|(level, text)| *level == Level::DEBUG && text.contains("control event")),
        "the capturing subscriber did not work: {seen:?}"
    );
    assert!(
        seen.iter().all(|(level, _)| *level != Level::TRACE),
        "a TRACE event reached a subscriber: {seen:?}"
    );
    for (_, text) in seen.iter() {
        assert!(!text.contains(PASSWORD_CANARY), "password in a tracing event: {text}");
        assert!(
            !text.contains(BODY_CANARY),
            "message content in a tracing event: {text}"
        );
    }
}

/// The dependencies `Cargo.lock` records for the `tracing` package.
fn tracing_dependencies(lock: &str) -> Vec<String> {
    let mut dependencies = Vec::new();
    let mut found = false;
    for package in lock.split("[[package]]") {
        if !package.lines().any(|line| line.trim() == "name = \"tracing\"") {
            continue;
        }
        found = true;
        let Some(start) = package.find("dependencies = [") else {
            continue;
        };
        let list = &package[start + "dependencies = [".len()..];
        let list = &list[..list.find(']').unwrap()];
        dependencies.extend(
            list.split(',')
                .map(|entry| entry.trim().trim_matches('"').to_owned())
                .filter(|entry| !entry.is_empty()),
        );
    }
    assert!(found, "the tracing package is not in Cargo.lock");
    dependencies
}

#[test]
fn tracing_is_not_bridged_to_the_log_crate_anywhere_in_the_workspace() {
    let lock_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let lock = std::fs::read_to_string(lock_path).unwrap();
    let dependencies = tracing_dependencies(&lock);
    // `log` is an optional dependency of `tracing`, pulled in only by its
    // `log` and `log-always` features. Cargo.lock covers every crate of
    // the workspace, the desktop app included, so this catches the feature
    // wherever it is switched on.
    assert!(
        !dependencies
            .iter()
            .any(|name| name == "log" || name.starts_with("log ")),
        "tracing's `log` or `log-always` feature is enabled somewhere in the workspace; it would forward \
         protocol events to the application log. Dependencies of tracing: {dependencies:?}"
    );
    assert!(dependencies.iter().any(|name| name.starts_with("tracing-core")));

    // The parser itself notices the dependency when it is there.
    let bridged =
        "[[package]]\nname = \"tracing\"\nversion = \"0.1.0\"\ndependencies = [\n \"log\",\n \"tracing-core\",\n]\n";
    assert_eq!(tracing_dependencies(bridged), ["log", "tracing-core"]);
}
