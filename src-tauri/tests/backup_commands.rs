//! The desktop's backup, job and archive commands against a real IMAP
//! server started inside this test process (`mini_imap.rs`, the same one
//! the command line's tests use), with a temporary data folder, a real
//! archive on disk and an in-memory credential store.
//!
//! These are M2's journeys at the desktop layer, below the window:
//!
//! - Plan (the dry run), start the reviewed plan, follow its events, read
//!   the report, export it as JSON and CSV (never over an existing file).
//! - Pause a running job at a safe boundary and resume it; a second job
//!   waits for its turn and says so; a queued job is cancelled; "stop now"
//!   reaches only a job this window runs.
//! - List jobs and archives, summarise an archive, verify it clean, then
//!   with one message file changed and another removed (A23).
//! - A17: a canary password is in no response, error, event or file of the
//!   data folder or the archive. A22: the server received reading commands
//!   only.
//!
//! The same run writes the window's backup fixtures: every response it
//! records is normalised (IDs, times, paths, ports and timings replaced by
//! fixed values) and compared with `ui/src/test/fixtures/backup.json`.
//! The UI tests read their backup data from that file only. Regenerate it
//! with:
//!
//! ```sh
//! MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test backup_commands
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

#[path = "../../crates/mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mailsave_app::accounts::{self, AccountForm, ConnectionChoice, Password, PasswordStorage, SecurityChoice};
use mailsave_app::backup::{
    self, ArchiveChoice, BackupForm, JobEvent, JobSink, PlanOutcome, ReportFormat, VerifyProgressEvent, VerifySink,
};
use mailsave_app::engine::{ClockSource, Engine};
use mailsave_app::error::{AppError, ErrorCode};
use mailsave_app::runner::Runner;
use mailsave_core::clock::{Clock, Timestamp};
use mailsave_core::credentials::SessionCredentialStore;
use mailsave_core::jobs::{JobState, JobSummary};
use mini_imap::{MiniFolder, MiniMessage, MiniServer};
use serde::Serialize;
use serde_json::Value;

const CANARY: &str = "canary-Pa55w0rd-backup-5e0c";

/// 19 December 2026, 10:00 UTC: every time the job records are stamped with.
const FIXED_TIME: i64 = 1_797_674_400;
const FIXED_STAMP: &str = "2026-12-19T10:00:00Z";
/// What the temporary folder becomes in the fixtures.
const FIXED_FOLDER: &str = "/home/ada/Mail";

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(FIXED_TIME).unwrap()
    }
}

fn fixed_clock() -> ClockSource {
    Arc::new(|| Box::new(FixedClock))
}

fn wait<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// Every job event a sink received, in order.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<JobEvent>>>);

impl Events {
    fn sink(&self) -> JobSink {
        let events = self.0.clone();
        Arc::new(move |event| events.lock().unwrap().push(event))
    }

    fn all(&self) -> Vec<JobEvent> {
        self.0.lock().unwrap().clone()
    }

    fn find(&self, matches: impl Fn(&JobEvent) -> bool) -> Option<JobEvent> {
        self.all().into_iter().find(|event| matches(event))
    }

    /// Waits until `matches` holds for an event, for at most 30 seconds.
    fn until(&self, what: &str, matches: impl Fn(&JobEvent) -> bool) -> JobEvent {
        let start = Instant::now();
        loop {
            if let Some(event) = self.find(&matches) {
                return event;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no event: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn finished(&self, job: &str) -> JobEvent {
        self.until(
            &format!("job {job} finished"),
            |event| matches!(event, JobEvent::Finished(finished) if finished.job.id == job),
        )
    }

    fn json(&self) -> Vec<String> {
        self.all()
            .iter()
            .map(|event| match event {
                JobEvent::State(payload) => serde_json::to_string(payload).unwrap(),
                JobEvent::Progress(payload) => serde_json::to_string(payload).unwrap(),
                JobEvent::Finished(payload) => serde_json::to_string(payload).unwrap(),
            })
            .collect()
    }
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
}

/// A17: the canary is in no text and in no file under `folder`.
fn assert_canary_nowhere(texts: &[String], folders: &[&Path]) {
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

fn message(uid: u32, flags: &str, subject: &str) -> MiniMessage {
    MiniMessage::new(
        uid,
        flags,
        format!("Message-ID: <{uid}.{subject}@example.test>\r\nFrom: ada@example.test\r\nSubject: {subject}\r\n\r\nSynthetic mail {uid}.\r\n")
            .as_bytes(),
    )
}

fn mailbox() -> Vec<MiniFolder> {
    vec![
        MiniFolder::new(
            "INBOX",
            vec![
                message(1, "\\Seen", "hello"),
                message(2, "", "unread"),
                message(3, "\\Flagged", "flagged"),
            ],
        ),
        MiniFolder::new("Sent", vec![message(1, "\\Seen", "sent")]),
        MiniFolder::new("Projects", vec![]),
    ]
}

fn plaintext_account(engine: &Engine, port: u16) -> String {
    let form = AccountForm {
        id: None,
        display_name: "Ada at home".to_owned(),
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

fn form(account: &str, archive: ArchiveChoice) -> BackupForm {
    BackupForm {
        account_id: account.to_owned(),
        archive,
        folders: None,
    }
}

fn planned(outcome: &PlanOutcome) -> String {
    match outcome {
        PlanOutcome::Planned { plan, .. } => plan.plan_id.clone(),
        PlanOutcome::Failed { failure } => panic!("planning failed: {failure:?}"),
    }
}

fn plan_and_start(engine: &Engine, runner: &Runner, form: BackupForm, events: &Events) -> JobSummary {
    let outcome = wait(backup::plan(engine, runner, form)).unwrap();
    wait(backup::start(engine, runner, &planned(&outcome), events.sink())).unwrap()
}

fn state_of(engine: &Engine, runner: &Runner, job: &str) -> JobState {
    wait(backup::get_job(engine, runner, job)).unwrap().job.state
}

fn objects(archive: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![archive.join("objects")];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "eml") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Replaces what changes from run to run with fixed values, so the
/// fixtures can be compared.
fn normalise(samples: &BTreeMap<String, Value>, folder: &Path, ports: &[u16]) -> String {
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

/// Plan, run, report, export, archives and verification of one account.
fn backup_scenario(recorder: &mut Recorder, engine: &Engine, runner: &Runner, home: &Path, events: &Events) {
    let server = MiniServer::start(mailbox());
    recorder.ports.push(server.port());
    let account = plaintext_account(engine, server.port());
    let new = ArchiveChoice::New {
        parent: home.display().to_string(),
        name: "Ada".to_owned(),
    };

    // The dry run writes nothing (PL-2).
    let plan = recorder.ok(
        "planNew",
        wait(backup::plan(engine, runner, form(&account, new.clone()))),
    );
    assert_eq!(plan["outcome"], "planned");
    assert_eq!(plan["plan"]["weakSecurity"], true);
    assert_eq!(plan["plan"]["estimate"]["messagesToFetch"], 4);
    assert_eq!(plan["plan"]["warnings"][0]["code"], "weak_security");
    assert_eq!(plan["commands"]["readOnly"], true);
    let archive = home.join("Ada.mailarc");
    assert!(!archive.exists(), "a dry run creates no archive");
    let plan_id = plan["plan"]["planId"].as_str().unwrap().to_owned();

    let job = recorder.ok(
        "jobStarted",
        wait(backup::start(engine, runner, &plan_id, events.sink())),
    );
    let id = job["id"].as_str().unwrap().to_owned();
    let JobEvent::Finished(finished) = events.finished(&id) else {
        unreachable!()
    };
    assert_eq!(finished.job.state, JobState::Completed);
    assert!(finished.has_report && finished.problem.is_none());
    recorder.keep("eventFinished", &finished);
    let states: Vec<JobState> = events
        .all()
        .iter()
        .filter_map(|event| match event {
            JobEvent::State(state) if state.job.id == id => Some(state.job.state),
            _ => None,
        })
        .collect();
    use JobState as S;
    assert_eq!(
        states,
        [S::Planning, S::Ready, S::Queued, S::Running, S::Verifying, S::Completed]
    );
    if let Some(JobEvent::State(state)) =
        events.find(|event| matches!(event, JobEvent::State(state) if state.job.state == S::Running))
    {
        recorder.keep("eventStateRunning", &state);
    }
    let last_progress = events
        .all()
        .into_iter()
        .rev()
        .find_map(|event| match event {
            JobEvent::Progress(progress) => Some(progress),
            _ => None,
        })
        .unwrap();
    assert_eq!(last_progress.progress.phase, "finished");
    recorder.keep("eventProgressFinished", &last_progress);

    let report = recorder.ok("reportCompleted", wait(backup::get_report(engine, &id)));
    assert_eq!(report["outcome"], "completed");
    assert_eq!(report["totals"]["stored"], 4);
    assert_eq!(report["verification"]["level"], "exact");
    assert_eq!(report["weakSecurity"], true);
    assert_eq!(report["commands"]["readOnly"], true);
    assert!(!report["recommendations"].as_array().unwrap().is_empty(), "SEC-6");
    recorder.ok("jobDetailCompleted", wait(backup::get_job(engine, runner, &id)));

    // Export: JSON, CSV, and never over an existing file.
    let json_path = home.join("report.json");
    let exported = recorder.ok(
        "exportedJson",
        wait(backup::export_report(engine, &id, ReportFormat::Json, &json_path)),
    );
    assert_eq!(exported["format"], "json");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(written, report);
    let csv_path = home.join("report.csv");
    wait(backup::export_report(engine, &id, ReportFormat::Csv, &csv_path)).unwrap();
    assert!(std::fs::read_to_string(&csv_path).unwrap().contains("INBOX"));
    let before = std::fs::read(&json_path).unwrap();
    recorder.err(
        "errorFileExists",
        wait(backup::export_report(engine, &id, ReportFormat::Csv, &json_path)),
    );
    assert_eq!(std::fs::read(&json_path).unwrap(), before, "nothing was overwritten");

    // A rerun into the same archive has nothing to fetch.
    let existing = ArchiveChoice::Existing {
        path: archive.display().to_string(),
    };
    let again = recorder.ok(
        "planExisting",
        wait(backup::plan(engine, runner, form(&account, existing.clone()))),
    );
    assert_eq!(again["plan"]["estimate"]["messagesToFetch"], 0);
    assert_eq!(again["plan"]["archiveExists"], true);

    // Planning problems that are results.
    let mut named = form(&account, existing.clone());
    named.folders = Some(vec!["Nowhere".to_owned()]);
    let missing = recorder.ok("planFoldersNotFound", wait(backup::plan(engine, runner, named)));
    assert_eq!(missing["failure"]["code"], "folders_not_found");

    recorder.ok("archiveList", wait(backup::list_archives(engine)));
    let summary = recorder.ok(
        "archiveSummary",
        wait(backup::inspect_archive(engine, &archive.display().to_string())),
    );
    assert_eq!(summary["complete"], true);
    assert_eq!(summary["storedMessages"], 4);

    // Verify: clean, with progress, then damaged (A23).
    let progress: Arc<Mutex<Vec<VerifyProgressEvent>>> = Arc::default();
    let sink: VerifySink = {
        let progress = progress.clone();
        Arc::new(move |event| progress.lock().unwrap().push(event))
    };
    let clean = recorder.ok(
        "verifyClean",
        wait(backup::verify_archive(
            engine,
            runner,
            &archive.display().to_string(),
            "verify-1".to_owned(),
            sink.clone(),
        )),
    );
    assert_eq!(clean["clean"], true);
    assert_eq!(clean["level"], "exact");
    let last = progress.lock().unwrap().last().cloned().unwrap();
    assert_eq!((last.messages_checked, last.messages_total), (4, 4));
    assert_eq!(last.operation_id, "verify-1");
    recorder.keep("verifyProgressDone", &last);

    let files = objects(&archive);
    assert_eq!(files.len(), 4);
    std::fs::write(&files[0], b"Subject: changed on disk\r\n\r\nnot the archived bytes\r\n").unwrap();
    std::fs::remove_file(&files[1]).unwrap();
    let damaged = recorder.ok(
        "verifyDamaged",
        wait(backup::verify_archive(
            engine,
            runner,
            &archive.display().to_string(),
            "verify-2".to_owned(),
            sink,
        )),
    );
    assert_eq!(damaged["clean"], false);
    assert_eq!(
        (damaged["corrupt"].as_u64(), damaged["missing"].as_u64()),
        (Some(1), Some(1))
    );
    assert!(!files[1].exists(), "verification repairs nothing");

    // Requests that do not fit.
    recorder.err(
        "errorJobStateConflict",
        wait(backup::request_stop(
            engine,
            runner,
            &id,
            mailsave_core::jobs::RequestedAction::Pause,
        )),
    );
    let gone = recorder.err(
        "errorPlanExpired",
        wait(backup::start(engine, runner, &plan_id, events.sink())),
    );
    assert_eq!(gone.code, ErrorCode::PlanExpired);
    let not_archive = recorder.err(
        "errorNotAnArchive",
        wait(backup::inspect_archive(engine, &home.display().to_string())),
    );
    assert_eq!(not_archive.code, ErrorCode::ArchiveFailed);

    assert_eq!(server.commands_that_could_change_mail(), Vec::<String>::new(), "A22");
}

/// Pause, resume, a second job that waits, cancel while queued, stop now.
///
/// The server holds each message body back for a while, so the job is
/// always in the middle of its first message when the person acts, and a
/// pause always takes effect after exactly that message: the recorded
/// samples do not depend on the machine's speed.
fn control_scenario(recorder: &mut Recorder, engine: &Engine, runner: &Runner, home: &Path, events: &Events) {
    use mailsave_core::jobs::RequestedAction::{Cancel, Pause};
    const HOLD: Duration = Duration::from_millis(2500);
    let slow = MiniServer::start(vec![MiniFolder::generated("INBOX", 12, 600)]);
    recorder.ports.push(slow.port());
    slow.delay_per_body(HOLD);
    let account = plaintext_account(engine, slow.port());
    let new = |name: &str| ArchiveChoice::New {
        parent: home.display().to_string(),
        name: name.to_owned(),
    };
    let running = |job: &str| {
        let job = job.to_owned();
        move |event: &JobEvent| matches!(event, JobEvent::State(state) if state.job.id == job && state.job.state == JobState::Running)
    };
    let first = plan_and_start(engine, runner, form(&account, new("Slow")), events);
    events.until("the first job runs", running(&first.id));
    // Its first message is on the way.
    wait_until(|| slow.bodies_sent() >= 1);

    // A second job while the first runs: it waits, and says so (J-1).
    let second = plan_and_start(engine, runner, form(&account, new("Second")), events);
    let JobEvent::State(waiting) = events.until(
        "the second job waits",
        |event| matches!(event, JobEvent::State(state) if state.job.id == second.id && state.waiting_behind.is_some()),
    ) else {
        unreachable!()
    };
    assert_eq!(waiting.waiting_behind, Some(0));
    assert_eq!(waiting.job.state, JobState::Queued);
    recorder.keep("eventStateWaiting", &waiting);
    recorder.err(
        "errorPauseQueued",
        wait(backup::request_stop(engine, runner, &second.id, Pause)),
    );
    let cancelled = recorder.ok(
        "cancelRequested",
        wait(backup::request_stop(engine, runner, &second.id, Cancel)),
    );
    assert_eq!(cancelled["immediate"], false);
    let JobEvent::Finished(ended) = events.finished(&second.id) else {
        unreachable!()
    };
    assert_eq!(ended.job.state, JobState::Cancelled);
    assert!(!ended.has_report, "it never ran");
    recorder.keep("eventFinishedCancelledQueued", &ended);

    // Pause the first while its first message is on the way.
    let paused = recorder.ok(
        "pauseRequested",
        wait(backup::request_stop(engine, runner, &first.id, Pause)),
    );
    assert_eq!(paused["immediate"], false);
    let JobEvent::Finished(ended) = events.finished(&first.id) else {
        unreachable!()
    };
    assert_eq!(ended.job.state, JobState::Paused);
    assert!(ended.job.resumable);
    let report = recorder.ok("reportPaused", wait(backup::get_report(engine, &first.id)));
    assert_eq!(report["totals"]["stored"], 1, "it stopped after the message in hand");
    recorder.ok("jobList", wait(backup::list_jobs(engine)));
    recorder.ok("jobDetailPaused", wait(backup::get_job(engine, runner, &first.id)));
    recorder.err("errorStopNowNotHere", backup::stop_now(runner, &first.id));

    // Resume it, stop it now without waiting for the message in flight,
    // then resume again to the end.
    slow.delay_per_body(Duration::from_millis(400));
    let resumed = wait(backup::resume(engine, runner, &first.id, events.sink())).unwrap();
    assert_eq!(resumed.id, first.id);
    wait_until(|| wait(backup::get_job(engine, runner, &first.id)).unwrap().running_here);
    events.until("the resumed job runs", {
        let id = first.id.clone();
        move |event: &JobEvent| {
            matches!(event, JobEvent::State(state) if state.job.id == id && state.job.state == JobState::Running && state.revision > ended.revision)
        }
    });
    let pause = wait(backup::request_stop(engine, runner, &first.id, Pause)).unwrap();
    assert!(!pause.immediate);
    backup::stop_now(runner, &first.id).unwrap();
    let id = mailsave_core::ids::JobId::parse(&first.id).unwrap();
    wait_until(|| state_of(engine, runner, &first.id) == JobState::Paused && !runner.runs(id));
    slow.delay_per_body(Duration::ZERO);
    let resumed = wait(backup::resume(engine, runner, &first.id, events.sink())).unwrap();
    assert_eq!(resumed.id, first.id);
    wait_until(|| state_of(engine, runner, &first.id) == JobState::Completed && !runner.runs(id));
    let report = wait(backup::get_report(engine, &first.id)).unwrap();
    assert_eq!(report.outcome, "completed");
    assert_eq!(
        stored(&home.join("Slow.mailarc")),
        12,
        "every message once, across three runs"
    );

    // A finished job cannot be resumed; a paused one is cancelled at once.
    let error = wait(backup::resume(engine, runner, &first.id, events.sink())).unwrap_err();
    assert_eq!(error.code, ErrorCode::JobStateConflict);
    slow.delay_per_body(HOLD);
    let sent = slow.bodies_sent();
    let third = plan_and_start(engine, runner, form(&account, new("Third")), events);
    events.until("the third job runs", running(&third.id));
    wait_until(|| slow.bodies_sent() > sent);
    wait(backup::request_stop(engine, runner, &third.id, Pause)).unwrap();
    events.finished(&third.id);
    let cancelled = recorder.ok(
        "cancelPaused",
        wait(backup::request_stop(engine, runner, &third.id, Cancel)),
    );
    assert_eq!(cancelled["immediate"], true);
    assert_eq!(cancelled["job"]["state"], "cancelled");
    assert_eq!(
        stored(&home.join("Third.mailarc")),
        1,
        "cancel does not roll back copies already made (J-2)"
    );
    assert_eq!(slow.commands_that_could_change_mail(), Vec::<String>::new(), "A22");
}

/// How many messages the archive at `path` holds.
fn stored(path: &Path) -> u64 {
    mailsave_core::backup::BackupService::archive(path)
        .unwrap()
        .stored_messages
}

fn wait_until(condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn every_backup_command_against_a_real_server_with_a_canary_password() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        data.path().to_path_buf(),
        Arc::new(SessionCredentialStore::new()),
        fixed_clock(),
    );
    let runner = Runner::new();
    let events = Events::default();
    let mut recorder = Recorder::default();

    backup_scenario(&mut recorder, &engine, &runner, home.path(), &events);
    let control = Events::default();
    control_scenario(&mut recorder, &engine, &runner, home.path(), &control);

    let mut texts = recorder.everything.clone();
    texts.extend(events.json());
    texts.extend(control.json());
    assert_canary_nowhere(&texts, &[data.path(), home.path()]);

    let fixtures = normalise(&recorder.samples, home.path(), &recorder.ports);
    assert!(!fixtures.contains(CANARY));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/src/test/fixtures/backup.json");
    if std::env::var_os("MAILSAVE_WRITE_FIXTURES").is_some() {
        std::fs::write(&path, &fixtures).unwrap();
        return;
    }
    // The file is written on Linux and compared there. Folder paths and
    // their separators differ on Windows and macOS, so those systems run
    // the whole scenario above and stop before the byte-for-byte check.
    if !cfg!(target_os = "linux") {
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    let first_difference = on_disk
        .lines()
        .zip(fixtures.lines())
        .enumerate()
        .find(|(_, (old, new))| old != new)
        .map(|(line, (old, new))| format!("line {}: on disk `{old}`, now `{new}`", line + 1))
        .unwrap_or_else(|| "the two differ in length".to_owned());
    assert!(
        on_disk == fixtures,
        "ui/src/test/fixtures/backup.json is out of date with the engine's output ({first_difference}). \
         Regenerate it with:\n  MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test backup_commands"
    );
}

#[test]
fn bad_requests_are_refused_before_any_work() {
    let data = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        data.path().to_path_buf(),
        Arc::new(SessionCredentialStore::new()),
        fixed_clock(),
    );
    let runner = Runner::new();
    let sink = Events::default().sink();
    let bad_form = form(
        "not-an-id",
        ArchiveChoice::Existing {
            path: "/nowhere".to_owned(),
        },
    );
    let id = mailsave_core::ids::JobId::new_random().to_string();
    let unknown_account = form(
        &mailsave_core::ids::AccountId::new_random().to_string(),
        ArchiveChoice::New {
            parent: data.path().display().to_string(),
            name: "A".to_owned(),
        },
    );
    for (result, code) in [
        (
            wait(backup::plan(&engine, &runner, bad_form)).map(drop),
            ErrorCode::InvalidRequest,
        ),
        (
            wait(backup::plan(&engine, &runner, unknown_account)).map(drop),
            ErrorCode::AccountNotFound,
        ),
        (
            wait(backup::resume(&engine, &runner, "x", sink.clone())).map(drop),
            ErrorCode::InvalidRequest,
        ),
        (
            wait(backup::resume(&engine, &runner, &id, sink.clone())).map(drop),
            ErrorCode::JobNotFound,
        ),
        (
            wait(backup::get_job(&engine, &runner, &id)).map(drop),
            ErrorCode::JobNotFound,
        ),
        (wait(backup::get_report(&engine, &id)).map(drop), ErrorCode::JobNotFound),
        (
            wait(backup::get_report(&engine, "")).map(drop),
            ErrorCode::InvalidRequest,
        ),
        (
            wait(backup::inspect_archive(&engine, "relative")).map(drop),
            ErrorCode::InvalidRequest,
        ),
        (
            wait(backup::verify_archive(
                &engine,
                &runner,
                "/nowhere",
                "bad id!".to_owned(),
                Arc::new(|_| {}),
            ))
            .map(drop),
            ErrorCode::InvalidRequest,
        ),
        (
            wait(backup::start(&engine, &runner, "no-such-plan", sink)).map(drop),
            ErrorCode::PlanExpired,
        ),
    ] {
        assert_eq!(result.unwrap_err().code, code);
    }
    assert!(wait(backup::list_jobs(&engine)).unwrap().is_empty());
    assert!(wait(backup::list_archives(&engine)).unwrap().is_empty());
}

#[test]
fn an_unreachable_server_is_a_planning_result_not_an_error() {
    let data = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        data.path().to_path_buf(),
        Arc::new(SessionCredentialStore::new()),
        fixed_clock(),
    );
    // A port nothing listens on: bind one, then let it go.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let account = plaintext_account(&engine, port);
    let outcome = wait(backup::plan(
        &engine,
        &Runner::new(),
        form(
            &account,
            ArchiveChoice::New {
                parent: data.path().display().to_string(),
                name: "A".to_owned(),
            },
        ),
    ))
    .unwrap();
    let PlanOutcome::Failed { failure } = outcome else {
        panic!("expected a failure")
    };
    assert_eq!(failure.class, "network");
    assert!(!failure.needs_you);
    assert!(!failure.remedy.is_empty());
}
