//! What the desktop command tests share: a fixed clock, a recorder of
//! every response for the fixtures and the canary check (A17), an event
//! collector, synthetic mail and a plaintext test account.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mailsave_app::accounts::{self, AccountForm, ConnectionChoice, Password, PasswordStorage, SecurityChoice};
use mailsave_app::backup::{JobEvent, JobSink};
use mailsave_app::engine::{ClockSource, Engine};
use mailsave_app::error::AppError;
use mailsave_core::clock::{Clock, Timestamp};
use serde::Serialize;
use serde_json::Value;

use crate::mini_imap::MiniMessage;

pub const CANARY: &str = "canary-Pa55w0rd-backup-5e0c";

/// 19 December 2026, 10:00 UTC: every time the job records are stamped with.
pub const FIXED_TIME: i64 = 1_797_674_400;
pub const FIXED_STAMP: &str = "2026-12-19T10:00:00Z";
/// What the temporary folder becomes in the fixtures.
pub const FIXED_FOLDER: &str = "/home/ada/Mail";

pub struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(FIXED_TIME).unwrap()
    }
}

pub fn fixed_clock() -> ClockSource {
    Arc::new(|| Box::new(FixedClock))
}

pub fn wait<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// Every job event a sink received, in order.
#[derive(Clone, Default)]
pub struct Events(Arc<Mutex<Vec<JobEvent>>>);

impl Events {
    pub fn sink(&self) -> JobSink {
        let events = self.0.clone();
        Arc::new(move |event| events.lock().unwrap().push(event))
    }

    pub fn all(&self) -> Vec<JobEvent> {
        self.0.lock().unwrap().clone()
    }

    pub fn find(&self, matches: impl Fn(&JobEvent) -> bool) -> Option<JobEvent> {
        self.all().into_iter().find(|event| matches(event))
    }

    /// Waits until `matches` holds for an event, for at most 30 seconds.
    pub fn until(&self, what: &str, matches: impl Fn(&JobEvent) -> bool) -> JobEvent {
        let start = Instant::now();
        loop {
            if let Some(event) = self.find(&matches) {
                return event;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no event: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn finished(&self, job: &str) -> JobEvent {
        self.until(
            &format!("job {job} finished"),
            |event| matches!(event, JobEvent::Finished(finished) if finished.job.id == job),
        )
    }

    pub fn json(&self) -> Vec<String> {
        self.all()
            .iter()
            .map(|event| match event {
                JobEvent::State(payload) => serde_json::to_string(payload).unwrap(),
                JobEvent::Progress(payload) => serde_json::to_string(payload).unwrap(),
                JobEvent::RestoreProgress(payload) => serde_json::to_string(payload).unwrap(),
                JobEvent::Finished(payload) => serde_json::to_string(payload).unwrap(),
            })
            .collect()
    }
}

/// Everything one test saw: each response, by name for the fixtures, and
/// every serialised output for the canary check.
#[derive(Default)]
pub struct Recorder {
    pub samples: BTreeMap<String, Value>,
    pub everything: Vec<String>,
    pub ports: Vec<u16>,
}

impl Recorder {
    pub fn keep<T: Serialize>(&mut self, name: &str, value: &T) -> Value {
        let json = serde_json::to_value(value).unwrap();
        self.everything.push(json.to_string());
        assert!(
            self.samples.insert(name.to_owned(), json.clone()).is_none(),
            "two samples called {name}"
        );
        json
    }

    pub fn ok<T: Serialize>(&mut self, name: &str, result: Result<T, AppError>) -> Value {
        match result {
            Ok(value) => self.keep(name, &value),
            Err(error) => panic!("{name} failed: {error}"),
        }
    }

    pub fn err<T: Serialize + std::fmt::Debug>(&mut self, name: &str, result: Result<T, AppError>) -> AppError {
        let error = result.expect_err(name);
        self.keep(name, &error);
        error
    }
}

/// A17: the canary is in no text and in no file under `folder`.
pub fn assert_canary_nowhere(texts: &[String], folders: &[&Path]) {
    for text in texts {
        assert!(!text.contains(CANARY), "the canary is in: {text}");
    }
    let mut files = 0;
    let mut pending: Vec<PathBuf> = folders.iter().map(|folder| folder.to_path_buf()).collect();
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
    assert!(files > 3, "the database and the archive should be there");
}

pub fn message(uid: u32, flags: &str, subject: &str) -> MiniMessage {
    MiniMessage::new(
        uid,
        flags,
        format!("Message-ID: <{uid}.{subject}@example.test>\r\nFrom: ada@example.test\r\nSubject: {subject}\r\n\r\nSynthetic mail {uid}.\r\n")
            .as_bytes(),
    )
}

pub fn plaintext_account(engine: &Engine, port: u16) -> String {
    plaintext_account_named(engine, port, "Ada at home")
}

/// Saves a plaintext account called `name` on the test server at `port`,
/// with the canary as its password.
pub fn plaintext_account_named(engine: &Engine, port: u16, name: &str) -> String {
    let form = AccountForm {
        id: None,
        display_name: name.to_owned(),
        email_label: None,
        host: "127.0.0.1".to_owned(),
        port: Some(port),
        security: SecurityChoice::Plaintext,
        connection: ConnectionChoice::ImplicitTls,
        keep_pinned_certificate: false,
        risk_accepted: true,
        username: "ada".to_owned(),
        password_storage: PasswordStorage::CredentialStore,
    };
    wait(accounts::save(engine, form, Some(Password::new(CANARY.to_owned()))))
        .unwrap()
        .account
        .id
}

/// Replaces what changes from run to run with fixed values, so the
/// fixtures can be compared.
pub fn normalise(samples: &BTreeMap<String, Value>, folder: &Path, ports: &[u16]) -> String {
    const IDS: &[&str] = &[
        "id",
        "jobId",
        "planId",
        "accountId",
        "archiveId",
        "archiveRunId",
        "correlationId",
    ];
    fn walk(value: &mut Value, key: Option<&str>, ids: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (name, inner) in map.iter_mut() {
                    walk(inner, Some(name), ids);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| walk(item, key, ids)),
            Value::String(text) => match key {
                Some(name) if IDS.contains(&name) => {
                    if !ids.contains(text) {
                        ids.push(text.clone());
                    }
                }
                // The archive is stamped with the real clock.
                Some(name) if name.ends_with("At") => *text = FIXED_STAMP.to_owned(),
                _ => {}
            },
            Value::Number(_) => match key {
                Some("revision") => *value = Value::from(1),
                Some("secondsElapsed") => *value = Value::from(1),
                // The test server makes a new one each time it starts.
                Some("sourceUidValidity") => *value = Value::from(1),
                Some("freeDiskBytes") => *value = Value::from(500_000_000_000_u64),
                Some("bytesPerSecond" | "secondsRemaining") => *value = Value::Null,
                Some("sequence") => {}
                _ => {}
            },
            _ => {}
        }
    }
    let mut samples = samples.clone();
    let mut ids = Vec::new();
    for value in samples.values_mut() {
        walk(value, None, &mut ids);
    }
    let mut text = serde_json::to_string_pretty(&samples).unwrap();
    for (index, id) in ids.iter().enumerate() {
        text = text.replace(id.as_str(), &format!("00000000-0000-4000-8000-{:012}", index + 1));
    }
    text = text.replace(&folder.display().to_string(), FIXED_FOLDER);
    for (index, port) in ports.iter().enumerate() {
        let fixed = 11_143 + index;
        text = text
            .replace(&format!("127.0.0.1:{port}"), &format!("127.0.0.1:{fixed}"))
            .replace(&format!("\"port\": {port}"), &format!("\"port\": {fixed}"));
    }
    text.push('\n');
    text
}
