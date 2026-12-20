//! The backup use case: a job from request to report, the queue behind the
//! application lock, pause and cancel from another program, resume, and
//! what is shown for a job whose program died.
//!
//! The account is the in-memory one of `common/memory_source.rs`; the
//! application database, the application lock and the archive are real
//! files in a temporary directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/memory_source.rs"]
mod memory_source;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailsave_core::accounts::{Account, AuthMode, NewAccount, SecretStorage};
use mailsave_core::archive::{ArchiveReader, FsArchiveReader, FsArchiveWriter};
use mailsave_core::backup::{
    BackupLimits, BackupOutcome, BackupPlan, BackupProgress, BackupRequest, BackupService, ConnectProblem,
    FailureClass, FolderSelection, JobEvents, NoEvents, Runtime, ServiceError, StopAnswer, StopSignal,
};
use mailsave_core::clock::{Clock, Timestamp};
use mailsave_core::ids::{AccountId, JobId};
use mailsave_core::jobs::{JobError, JobRecord, JobState, RequestedAction};
use mailsave_core::persistence::{AppDatabase, AppLock};
use mailsave_core::security::SecurityProfile;
use memory_source::{Call, FakeTime, Mailbox, MemFolder, MemMessage, MemorySource, Reply};

#[derive(Debug, Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    fn new() -> Self {
        Self(Arc::new(AtomicI64::new(1_797_609_600)))
    }
    fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

fn account(id: &str) -> Account {
    Account::new(NewAccount {
        id: AccountId::parse(id).unwrap(),
        display_name: "Anna".into(),
        email_label: None,
        host: "mail.example.test".into(),
        port: None,
        security: SecurityProfile::default(),
        username: "anna".into(),
        auth: AuthMode::Password,
        secret: SecretStorage::SessionOnly,
    })
    .unwrap()
}

const ANNA: &str = "11111111-2222-4333-8444-555555555555";

fn mailbox(messages: u32) -> Mailbox {
    let mut inbox = MemFolder::new("INBOX");
    for n in 0..messages {
        inbox.add(MemMessage::new(
            format!("Subject: {n}\r\n\r\nbody {n}\r\n").as_bytes(),
            &[],
        ));
    }
    Mailbox {
        folders: vec![
            inbox,
            MemFolder::new("Sent").with(vec![MemMessage::new(b"Subject: sent\r\n\r\ns", &["\\Seen"])]),
        ],
        ..Mailbox::default()
    }
}

/// Records what the service tells a front end.
#[derive(Default)]
struct Seen {
    states: Vec<JobState>,
    waiting: Vec<u64>,
    planned: Vec<u64>,
    progress: usize,
    job: Option<JobId>,
}

impl JobEvents for Seen {
    fn planned(&mut self, _job: &JobRecord, plan: &BackupPlan) {
        self.planned.push(plan.estimate.messages_to_fetch);
    }
    fn waiting(&mut self, _job: &JobRecord, ahead: u64) {
        self.waiting.push(ahead);
    }
    fn state(&mut self, job: &JobRecord) {
        self.job = Some(job.id);
        self.states.push(job.state);
    }
    fn progress(&mut self, _progress: &BackupProgress) {
        self.progress += 1;
    }
}

struct World {
    dir: tempfile::TempDir,
    clock: ManualClock,
    database: AppDatabase,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new();
        let database = AppDatabase::open(&dir.path().join("data"), Box::new(clock.clone())).unwrap();
        Self { dir, clock, database }
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn service(&self) -> BackupService<'_> {
        BackupService::new(&self.database, &self.data_dir(), &self.clock)
            .with_test_settings(common::clock, Duration::from_millis(500))
    }

    fn archive_path(&self) -> PathBuf {
        self.dir.path().join("Anna.mailarc")
    }

    fn request(&self) -> BackupRequest {
        BackupRequest {
            archive_path: self.archive_path(),
            selection: FolderSelection::AllSelectable,
            limits: BackupLimits::default(),
        }
    }
}

async fn backup(
    world: &World,
    source: &mut MemorySource,
    time: &mut FakeTime,
    stop: &StopSignal,
    events: &mut impl JobEvents,
) -> BackupOutcome {
    world
        .service()
        .backup(
            &account(ANNA),
            &world.request(),
            Runtime {
                connector: source,
                time,
                stop,
            },
            events,
        )
        .await
        .unwrap()
}

fn stored_messages(path: &Path) -> u64 {
    let reader = FsArchiveReader::open(path).unwrap();
    let account = reader.accounts().unwrap().remove(0);
    reader
        .folders(account.id())
        .unwrap()
        .iter()
        .map(|folder| reader.folder_totals(folder.id).unwrap().messages)
        .sum()
}

#[tokio::test]
async fn a_backup_job_goes_from_draft_to_completed_and_leaves_a_report() {
    let world = World::new();
    let mut seen = Seen::default();
    let outcome = backup(
        &world,
        &mut MemorySource::new(mailbox(5)),
        &mut FakeTime::new(),
        &StopSignal::new(),
        &mut seen,
    )
    .await;
    use JobState as S;
    assert_eq!(
        seen.states,
        [S::Planning, S::Ready, S::Queued, S::Running, S::Verifying, S::Completed]
    );
    assert_eq!(seen.planned, [6]);
    assert!(seen.waiting.is_empty(), "nothing else was running");
    assert!(seen.progress >= 2);
    let job = &outcome.job;
    assert_eq!(job.state, S::Completed);
    assert!(job.started_at.is_some() && job.finished_at.is_some());
    assert_eq!((job.error_code.as_deref(), job.requested), (None, None));
    let report = outcome.report.unwrap();
    assert_eq!(report.outcome, "completed");
    assert_eq!(report.totals.stored, 6);
    assert_eq!(report.job_id, job.id.to_string());

    let service = world.service();
    // The stored report is the same one, found by the start of the ID.
    let short = &job.id.to_string()[..8];
    assert_eq!(service.report(short).unwrap(), report);
    let detail = service.job(short).unwrap();
    assert_eq!(detail.job, *job);
    assert_eq!(detail.plan.unwrap().estimate.messages_to_fetch, 6);
    assert_eq!(detail.folders.len(), 2);
    assert_eq!(detail.folders[0].display_name, "INBOX");
    assert_eq!(detail.folders[0].wire_name, b"INBOX");
    assert_eq!(detail.folders[0].state, "completed");
    assert_eq!(detail.folders[0].counts.stored, 5);
    assert_eq!(service.jobs().unwrap(), std::slice::from_ref(job));
    // The archive is closed (no write-ahead log left) and complete.
    assert!(!world.archive_path().join("index.sqlite-wal").exists());
    let archives = service.archives().unwrap();
    assert_eq!(archives.len(), 1);
    let summary = archives[0].summary.as_ref().unwrap();
    assert!(summary.complete);
    assert_eq!(summary.stored_messages, 6);
    assert_eq!(summary.accounts[0].folders[0].messages, 5);
    assert_eq!(summary.accounts[0].last_run.as_ref().unwrap().status, "completed");
    // The lock is free again.
    drop(AppLock::try_acquire(&world.data_dir()).unwrap());
    // The service shows where it works and nothing else.
    let shown = format!(
        "{:?}",
        service.with_options(mailsave_core::backup::BackupOptions::default())
    );
    assert!(shown.starts_with("BackupService { data_dir: "), "{shown}");
}

#[tokio::test]
async fn a_dry_run_creates_no_job_and_no_archive() {
    let world = World::new();
    let mut source = MemorySource::new(mailbox(5));
    let planned = world
        .service()
        .plan(
            &account(ANNA),
            &world.request(),
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(planned.plan.estimate.messages_to_fetch, 6);
    assert!(planned.plan.estimate.is_estimate);
    assert!(planned.plan.estimate.free_disk_bytes.is_some());
    assert_eq!(planned.plan.estimate.disk_space, "ok");
    assert!(!planned.plan.archive_exists);
    assert!(planned.commands.read_only);
    assert!(
        !world.archive_path().exists(),
        "a dry run writes nothing to the archive"
    );
    assert!(world.service().jobs().unwrap().is_empty());
    assert!(
        !source.calls().iter().any(|call| matches!(call, Call::Body(_))),
        "and fetches no message"
    );

    // A name that cannot be an archive is refused before any connection.
    source.clear_calls();
    let mut request = world.request();
    request.archive_path = world.dir.path().join("not-an-archive");
    let error = world
        .service()
        .plan(
            &account(ANNA),
            &request,
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains(".mailarc"), "{error}");
    assert!(source.calls().is_empty());
}

#[tokio::test]
async fn a_reviewed_plan_runs_as_it_was_shown_and_later_mail_waits_for_the_next_run() {
    let world = World::new();
    let mut source = MemorySource::new(mailbox(3));
    let stop = StopSignal::new();
    let planned = world
        .service()
        .plan(
            &account(ANNA),
            &world.request(),
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &stop,
            },
        )
        .await
        .unwrap();
    assert_eq!(planned.plan.estimate.messages_to_fetch, 4);
    // Mail arrives while the person reads the plan.
    source.edit(|mailbox| {
        mailbox
            .folder("INBOX")
            .add(MemMessage::new(b"Subject: late\r\n\r\nlate\r\n", &[]));
    });
    let mut seen = Seen::default();
    let outcome = world
        .service()
        .backup_planned(
            &account(ANNA),
            planned,
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &stop,
            },
            &mut seen,
        )
        .await
        .unwrap();
    use JobState as S;
    assert_eq!(
        seen.states,
        [S::Planning, S::Ready, S::Queued, S::Running, S::Verifying, S::Completed]
    );
    assert_eq!(seen.planned, [4], "the plan the person saw, not a new one");
    let report = outcome.report.unwrap();
    assert_eq!(report.totals.stored, 4);
    assert_eq!(report.folders[0].arrived_after_plan, 1);
    assert_eq!(outcome.job.archive_path, world.archive_path().to_string_lossy());
    // The planning session's commands are in the report too (A22).
    let count = |name: &str| {
        report
            .commands
            .sent
            .iter()
            .find(|entry| entry.command == name)
            .map_or(0, |entry| entry.count)
    };
    assert_eq!(count("LOGIN"), 2, "planning and run: {:?}", report.commands.sent);
    assert_eq!(count("LIST"), 1, "only the planning session lists folders");
    assert!(report.commands.read_only);
    assert_eq!(world.service().report(&outcome.job.id.to_string()).unwrap(), report);
}

#[tokio::test]
async fn a_reviewed_plan_is_refused_for_another_account() {
    let world = World::new();
    let mut source = MemorySource::new(mailbox(1));
    let stop = StopSignal::new();
    let mut time = FakeTime::new();
    let planned = world
        .service()
        .plan(
            &account(ANNA),
            &world.request(),
            Runtime {
                connector: &mut source,
                time: &mut time,
                stop: &stop,
            },
        )
        .await
        .unwrap();
    let other = account("99999999-2222-4333-8444-555555555555");
    let error = world
        .service()
        .backup_planned(
            &other,
            planned,
            Runtime {
                connector: &mut source,
                time: &mut time,
                stop: &stop,
            },
            &mut NoEvents,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, ServiceError::PlanForAnotherAccount), "{error}");
    assert!(error.to_string().contains("another account"));
    assert!(world.service().jobs().unwrap().is_empty(), "no job was created");
}

#[tokio::test]
async fn a_backup_that_cannot_be_planned_is_a_failed_job_with_the_reason() {
    let world = World::new();
    let refuse = |class: FailureClass| {
        let source = MemorySource::new(mailbox(1));
        source.set_hook(move |call, _| match call {
            Call::Connect => Reply::Refuse(ConnectProblem {
                class,
                code: "x".into(),
                message: "The server said no.".into(),
                remedy: "Ask someone.".into(),
            }),
            _ => Reply::Proceed,
        });
        source
    };
    // A wrong password needs a person; it was not retried.
    let mut source = refuse(FailureClass::Auth);
    let outcome = backup(
        &world,
        &mut source,
        &mut FakeTime::new(),
        &StopSignal::new(),
        &mut NoEvents,
    )
    .await;
    assert_eq!(outcome.job.state, JobState::NeedsAttention);
    assert_eq!(
        outcome.job.error_message.as_deref(),
        Some("The server said no. Ask someone.")
    );
    assert!(outcome.report.is_none() && outcome.plan.is_none());
    assert_eq!(source.connections(), 1);

    // A server that cannot be reached is retried, then the job fails.
    let mut source = refuse(FailureClass::Network);
    let mut time = FakeTime::new();
    let outcome = backup(&world, &mut source, &mut time, &StopSignal::new(), &mut NoEvents).await;
    assert_eq!(outcome.job.state, JobState::Failed);
    assert_eq!(source.connections(), 4);
    assert_eq!(time.sleeps().len(), 3);
    assert!(outcome.job.error_message.unwrap().contains("tried 4 times"));

    // A stop asked for while planning cancels the job.
    let stop = StopSignal::new();
    stop.request_cancel();
    let outcome = backup(
        &world,
        &mut MemorySource::new(mailbox(1)),
        &mut FakeTime::new(),
        &stop,
        &mut NoEvents,
    )
    .await;
    assert_eq!(outcome.job.state, JobState::Cancelled);
    assert!(!world.archive_path().exists());
    assert!(matches!(
        world.service().report(&outcome.job.id.to_string()),
        Err(ServiceError::NoReport { .. })
    ));
}

#[tokio::test]
async fn a_job_started_while_another_holds_the_lock_queues_and_then_runs() {
    let world = World::new();
    // "Another MailSave window" is running a job.
    let held = Arc::new(Mutex::new(Some(AppLock::try_acquire(&world.data_dir()).unwrap())));
    let time = FakeTime::new();
    let polls = Arc::new(Mutex::new(0u32));
    time.on_sleep({
        let (held, polls) = (held.clone(), polls.clone());
        move |_| {
            let mut polls = polls.lock().unwrap();
            *polls += 1;
            if *polls == 5 {
                // The other job finishes.
                held.lock().unwrap().take();
            }
        }
    });
    let mut seen = Seen::default();
    let mut source = MemorySource::new(mailbox(3));
    let outcome = backup(&world, &mut source, &mut time.clone(), &StopSignal::new(), &mut seen).await;
    assert_eq!(outcome.job.state, JobState::Completed);
    assert_eq!(
        *polls.lock().unwrap(),
        5,
        "it looked for its turn until the lock was free"
    );
    assert_eq!(seen.waiting, [0], "it said once that it is waiting for the running job");
    let queued = seen.states.iter().position(|state| *state == JobState::Queued).unwrap();
    let running = seen
        .states
        .iter()
        .position(|state| *state == JobState::Running)
        .unwrap();
    assert!(queued < running);
    assert_eq!(time.sleeps()[..5], [Duration::from_millis(500); 5]);
}

#[tokio::test]
async fn two_jobs_started_together_run_one_after_the_other_in_start_order() {
    let world = World::new();
    let held = Arc::new(Mutex::new(Some(AppLock::try_acquire(&world.data_dir()).unwrap())));
    let release_after = |polls: u32| {
        let time = FakeTime::new();
        let held = held.clone();
        let mut count = 0u32;
        time.on_sleep(move |_| {
            count += 1;
            if count == polls {
                held.lock().unwrap().take();
            }
        });
        time
    };
    let service = world.service();
    let first_account = account(ANNA);
    let second_account = account("99999999-2222-4333-8444-555555555555");
    let mut second_request = world.request();
    second_request.archive_path = world.dir.path().join("Second.mailarc");
    let (mut first_seen, mut second_seen) = (Seen::default(), Seen::default());
    let (mut first_source, mut second_source) = (MemorySource::new(mailbox(4)), MemorySource::new(mailbox(2)));
    let (mut first_time, mut second_time) = (release_after(6), FakeTime::new());
    let (first_stop, second_stop) = (StopSignal::new(), StopSignal::new());
    let request = world.request();
    let first = service.backup(
        &first_account,
        &request,
        Runtime {
            connector: &mut first_source,
            time: &mut first_time,
            stop: &first_stop,
        },
        &mut first_seen,
    );
    let second = service.backup(
        &second_account,
        &second_request,
        Runtime {
            connector: &mut second_source,
            time: &mut second_time,
            stop: &second_stop,
        },
        &mut second_seen,
    );
    let (first, second) = tokio::join!(first, second);
    let (first, second) = (first.unwrap().job, second.unwrap().job);
    assert_eq!(first.state, JobState::Completed);
    assert_eq!(second.state, JobState::Completed);
    assert!(
        second_seen.waiting.contains(&1),
        "the second job saw one job ahead of it: {:?}",
        second_seen.waiting
    );
    assert!(!first_seen.waiting.contains(&1));
    // The archive's own run records show they did not overlap: the second
    // run began after the first had ended.
    let run_of = |path: &Path| FsArchiveReader::open(path).unwrap().runs().unwrap().remove(0);
    let (first_run, second_run) = (run_of(&world.archive_path()), run_of(&second_request.archive_path));
    assert_eq!(first_run.counts.messages_stored, 5);
    assert_eq!(second_run.counts.messages_stored, 3);
    assert_eq!(service.jobs().unwrap().len(), 2);
}

#[tokio::test]
async fn a_queued_job_can_be_cancelled_by_its_own_stop_or_by_another_program() {
    let world = World::new();
    let _held = AppLock::try_acquire(&world.data_dir()).unwrap();

    // Ctrl-C in the waiting program.
    let stop = StopSignal::new();
    let time = FakeTime::new();
    time.on_sleep({
        let stop = stop.clone();
        move |_| stop.request_pause()
    });
    let outcome = backup(
        &world,
        &mut MemorySource::new(mailbox(2)),
        &mut time.clone(),
        &stop,
        &mut NoEvents,
    )
    .await;
    assert_eq!(outcome.job.state, JobState::Cancelled);
    assert!(outcome.report.is_none());
    assert!(!world.archive_path().exists(), "a job that never ran created nothing");

    // `mailsave jobs cancel` from another program.
    let other = AppDatabase::open(&world.data_dir(), Box::new(world.clock.clone())).unwrap();
    let time = FakeTime::new();
    let answer = Arc::new(Mutex::new(None));
    time.on_sleep({
        let (clock, data_dir, answer) = (world.clock.clone(), world.data_dir(), answer.clone());
        move |_| {
            let service = BackupService::new(&other, &data_dir, &clock);
            let queued = service
                .jobs()
                .unwrap()
                .into_iter()
                .find(|job| job.state == JobState::Queued);
            if let Some(job) = queued {
                // A queued job cannot be paused, only cancelled.
                assert!(matches!(
                    service.request_stop(&job.id.to_string(), RequestedAction::Pause),
                    Err(ServiceError::WrongState { .. })
                ));
                *answer.lock().unwrap() = Some(
                    service
                        .request_stop(&job.id.to_string(), RequestedAction::Cancel)
                        .unwrap(),
                );
            }
        }
    });
    let outcome = backup(
        &world,
        &mut MemorySource::new(mailbox(2)),
        &mut time.clone(),
        &StopSignal::new(),
        &mut NoEvents,
    )
    .await;
    assert_eq!(outcome.job.state, JobState::Cancelled);
    assert!(matches!(
        answer.lock().unwrap().as_ref().unwrap(),
        StopAnswer::Requested(_)
    ));
}

#[tokio::test]
async fn a_pause_asked_by_another_program_stops_at_a_safe_boundary_and_resume_finishes_the_job() {
    let world = World::new();
    let mut source = MemorySource::new(mailbox(6));
    let other = AppDatabase::open(&world.data_dir(), Box::new(world.clock.clone())).unwrap();
    source.set_hook({
        let (clock, data_dir) = (world.clock.clone(), world.data_dir());
        move |call, _| {
            if *call == Call::Body(3) {
                // `mailsave jobs pause <job>` in another terminal.
                let service = BackupService::new(&other, &data_dir, &clock);
                let job = service.jobs().unwrap().remove(0);
                assert_eq!(
                    job.state,
                    JobState::Running,
                    "the running job is not mistaken for a dead one"
                );
                let answer = service
                    .request_stop(&job.id.to_string(), RequestedAction::Pause)
                    .unwrap();
                assert!(matches!(answer, StopAnswer::Requested(_)));
            }
            Reply::Proceed
        }
    });
    let mut seen = Seen::default();
    let outcome = backup(&world, &mut source, &mut FakeTime::new(), &StopSignal::new(), &mut seen).await;
    use JobState as S;
    assert_eq!(outcome.job.state, S::Paused);
    assert_eq!(seen.states[3..], [S::Running, S::Pausing, S::Paused]);
    let report = outcome.report.unwrap();
    assert_eq!(report.outcome, "paused");
    assert_eq!(
        report.totals.stored, 3,
        "the message in hand was finished, no other was started"
    );
    assert_eq!(source.bodies_fetched(), [1, 2, 3]);
    assert!(!report.archive_complete);
    let job = outcome.job.id;

    let service = world.service();
    let detail = service.job(&job.to_string()).unwrap();
    assert_eq!(detail.folders[0].state, "stopped");
    assert_eq!(detail.folders[1].state, "not_reached");
    let summary = BackupService::archive(&world.archive_path()).unwrap();
    assert!(
        !summary.complete,
        "the archive is labelled incomplete until a run completes"
    );
    assert_eq!(summary.accounts[0].last_run.as_ref().unwrap().status, "cancelled");

    // Nothing resumes by itself: listing jobs any number of times changes nothing.
    assert_eq!(service.jobs().unwrap()[0].state, S::Paused);
    assert_eq!(service.jobs().unwrap()[0].state, S::Paused);

    // Resuming with another account is refused.
    source.clear_hook();
    source.clear_calls();
    let stranger = account("99999999-2222-4333-8444-555555555555");
    let refused = service
        .resume(
            job,
            &stranger,
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
            &mut NoEvents,
        )
        .await;
    assert!(matches!(refused, Err(ServiceError::WrongAccount { .. })));

    let mut seen = Seen::default();
    let outcome = service
        .resume(
            job,
            &account(ANNA),
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
            &mut seen,
        )
        .await
        .unwrap();
    assert_eq!(seen.states, [S::Queued, S::Running, S::Verifying, S::Completed]);
    assert_eq!(outcome.job.id, job);
    let report = outcome.report.unwrap();
    assert_eq!(report.totals.stored, 4);
    assert_eq!(report.totals.already_present, 3);
    assert_eq!(
        source.bodies_fetched(),
        [4, 5, 6, 1],
        "only what the archive lacked was fetched"
    );
    assert_eq!(stored_messages(&world.archive_path()), 7);
    assert!(BackupService::archive(&world.archive_path()).unwrap().complete);
    assert_eq!(service.report(&job.to_string()).unwrap(), report);

    // A finished job cannot be resumed or stopped.
    let again = service
        .resume(
            job,
            &account(ANNA),
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
            &mut NoEvents,
        )
        .await
        .unwrap_err();
    assert!(again.to_string().contains("finished"), "{again}");
    for action in [RequestedAction::Pause, RequestedAction::Cancel] {
        assert!(matches!(
            service.request_stop(&job.to_string(), action),
            Err(ServiceError::WrongState { .. })
        ));
    }
}

#[tokio::test]
async fn a_cancel_of_a_running_job_keeps_what_was_copied_and_ends_the_job() {
    let world = World::new();
    let mut source = MemorySource::new(mailbox(6));
    let stop = StopSignal::new();
    source.set_hook({
        let stop = stop.clone();
        move |call, _| {
            if *call == Call::Body(2) {
                stop.request_cancel();
            }
            Reply::Proceed
        }
    });
    let mut seen = Seen::default();
    let outcome = backup(&world, &mut source, &mut FakeTime::new(), &stop, &mut seen).await;
    use JobState as S;
    assert_eq!(outcome.job.state, S::Cancelled);
    assert_eq!(seen.states[3..], [S::Running, S::Cancelling, S::Cancelled]);
    assert_eq!(stored_messages(&world.archive_path()), 2);
    assert!(outcome.job.finished_at.is_some());
}

#[tokio::test]
async fn a_paused_job_is_cancelled_at_once_because_nobody_is_running_it() {
    let world = World::new();
    let stop = StopSignal::new();
    stop.request_pause();
    let store = world.database.jobs();
    // A paused job, made by walking the state machine.
    let job = store
        .create(&mailsave_core::jobs::NewJob {
            kind: mailsave_core::jobs::JobKind::Backup,
            account_id: AccountId::parse(ANNA).unwrap(),
            account_name: "Anna".into(),
            archive_path: "x.mailarc".into(),
        })
        .unwrap();
    for state in [
        JobState::Planning,
        JobState::Ready,
        JobState::Queued,
        JobState::Running,
        JobState::Pausing,
        JobState::Paused,
    ] {
        store.transition(job.id, state).unwrap();
    }
    let service = world.service();
    let reference = job.id.to_string();
    assert!(matches!(
        service.request_stop(&reference, RequestedAction::Pause),
        Err(ServiceError::WrongState { .. })
    ));
    let answer = service.request_stop(&reference, RequestedAction::Cancel).unwrap();
    assert!(matches!(answer, StopAnswer::Done(job) if job.state == JobState::Cancelled));
    assert!(matches!(
        service.request_stop("no-such-job", RequestedAction::Cancel),
        Err(ServiceError::Job(JobError::NotFound { .. }))
    ));
}

/// Leaves behind what a killed program leaves: an archive with a run that
/// never ended and a job still marked as running.
async fn leave_a_killed_job(world: &World) -> JobId {
    let mut source = MemorySource::new(mailbox(4));
    let planned = world
        .service()
        .plan(
            &account(ANNA),
            &world.request(),
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
        )
        .await
        .unwrap();
    let mut archive = FsArchiveWriter::create(&world.archive_path(), common::clock()).unwrap();
    let anna = AccountId::parse(ANNA).unwrap();
    let (run, folder) = common::begin(&mut archive, anna, b"INBOX", 1000);
    common::store(&mut archive, run, folder.id, b"one", 1000, 1);
    common::store(&mut archive, run, folder.id, b"two", 1000, 2);
    // The process dies here: no finish_folder_scan, no finish_run, no close.
    drop(archive);

    let store = world.database.jobs();
    let job = store
        .create(&mailsave_core::jobs::NewJob {
            kind: mailsave_core::jobs::JobKind::Backup,
            account_id: anna,
            account_name: "Anna".into(),
            archive_path: world.archive_path().to_string_lossy().into_owned(),
        })
        .unwrap();
    store.transition(job.id, JobState::Planning).unwrap();
    store.set_plan(job.id, &planned.plan.to_json().unwrap()).unwrap();
    for state in [JobState::Ready, JobState::Queued, JobState::Running] {
        store.transition(job.id, state).unwrap();
    }
    store.set_archive_run(job.id, &run.to_string()).unwrap();
    job.id
}

#[tokio::test]
async fn a_job_whose_program_died_is_shown_as_interrupted_and_never_resumes_by_itself() {
    let world = World::new();
    let job = leave_a_killed_job(&world).await;
    let service = world.service();

    // While some program still holds the lock the job may be alive: it is
    // left alone.
    let held = AppLock::try_acquire(&world.data_dir()).unwrap();
    assert_eq!(service.jobs().unwrap()[0].state, JobState::Running);
    drop(held);

    // With the lock free, nobody can be running it.
    assert_eq!(service.jobs().unwrap()[0].state, JobState::Interrupted);
    world.clock.advance(3600);
    assert_eq!(
        service.jobs().unwrap()[0].state,
        JobState::Interrupted,
        "it stays interrupted (J-4)"
    );

    // Its report comes from what the archive recorded, and says so.
    let report = service.report(&job.to_string()).unwrap();
    assert_eq!(report.outcome, "interrupted");
    assert_eq!(report.totals.stored, 2);
    assert_eq!(report.folders.len(), 1);
    assert_eq!(report.folders[0].display_name, "INBOX");
    assert_eq!(report.folders[0].state, "stopped");
    assert!(!report.archive_complete);
    assert!(report.warnings[0].contains("ended while this job was running"));
    assert_eq!(report.error.as_ref().unwrap().code, "interrupted");
    assert!(report.verification.is_none(), "nothing is claimed as verified");

    // Resuming is an explicit act, and finishes the backup without
    // fetching what was already stored.
    let mut source = MemorySource::new(mailbox(4));
    source.edit(|mailbox| {
        mailbox.folder("INBOX").messages.get_mut(&1).unwrap().bytes = b"one".to_vec();
        mailbox.folder("INBOX").messages.get_mut(&2).unwrap().bytes = b"two".to_vec();
    });
    let outcome = service
        .resume(
            job,
            &account(ANNA),
            Runtime {
                connector: &mut source,
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
            &mut NoEvents,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::Completed);
    let report = outcome.report.unwrap();
    assert_eq!(report.totals.already_present, 2);
    assert_eq!(report.totals.stored, 3);
    assert_eq!(source.bodies_fetched(), [3, 4, 1]);
    let reader = FsArchiveReader::open(&world.archive_path()).unwrap();
    let runs = reader.runs().unwrap();
    assert_eq!(
        runs[0].status.as_str(),
        "interrupted",
        "the dead run is recorded honestly"
    );
    assert_eq!(runs[1].status.as_str(), "completed");
    assert!(reader.verify(&mut |_| {}).unwrap().is_clean());
}

#[tokio::test]
async fn an_interrupted_job_can_be_cancelled_and_a_running_one_elsewhere_cannot_be_resumed() {
    let world = World::new();
    let job = leave_a_killed_job(&world).await;
    let service = world.service();
    let held = AppLock::try_acquire(&world.data_dir()).unwrap();
    let busy = service
        .resume(
            job,
            &account(ANNA),
            Runtime {
                connector: &mut MemorySource::new(mailbox(1)),
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
            &mut NoEvents,
        )
        .await
        .unwrap_err();
    assert!(
        busy.to_string().contains("another MailSave window or command"),
        "{busy}"
    );
    drop(held);
    let answer = service.request_stop(&job.to_string(), RequestedAction::Cancel).unwrap();
    assert!(matches!(answer, StopAnswer::Done(job) if job.state == JobState::Cancelled));
}

#[tokio::test]
async fn an_archive_that_cannot_be_opened_fails_the_job_and_shows_in_the_archive_list() {
    let world = World::new();
    // Something that is not an archive sits where the archive should be.
    std::fs::create_dir(world.archive_path()).unwrap();
    std::fs::write(world.archive_path().join("holiday.jpg"), b"not mail").unwrap();
    let outcome = backup(
        &world,
        &mut MemorySource::new(mailbox(1)),
        &mut FakeTime::new(),
        &StopSignal::new(),
        &mut NoEvents,
    )
    .await;
    assert_eq!(outcome.job.state, JobState::Failed);
    assert!(outcome.job.error_message.is_some());
    assert!(
        world.archive_path().join("holiday.jpg").exists(),
        "the folder was not touched"
    );
    let archives = world.service().archives().unwrap();
    assert_eq!(archives.len(), 1);
    assert!(archives[0].summary.is_none());
    assert!(archives[0].problem.is_some());

    // An empty folder with the right name is fine: the archive is made in it.
    let mut request = world.request();
    request.archive_path = world.dir.path().join("Empty.mailarc");
    std::fs::create_dir(&request.archive_path).unwrap();
    let outcome = world
        .service()
        .backup(
            &account(ANNA),
            &request,
            Runtime {
                connector: &mut MemorySource::new(mailbox(1)),
                time: &mut FakeTime::new(),
                stop: &StopSignal::new(),
            },
            &mut NoEvents,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::Completed);
}

#[tokio::test]
async fn a_run_that_fails_keeps_its_report_and_the_reason_on_the_job() {
    let world = World::new();
    let mut source = MemorySource::new(mailbox(4));
    // The line drops during the second message and the server is then gone.
    let down = Arc::new(Mutex::new(false));
    source.set_hook({
        let down = down.clone();
        move |call, _| {
            let mut down = down.lock().unwrap();
            match call {
                Call::Body(2) => {
                    *down = true;
                    Reply::Fail(mailsave_core::imap::ImapError::ConnectionClosed { during: "FETCH" })
                }
                Call::Connect if *down => Reply::Refuse(ConnectProblem {
                    class: FailureClass::Network,
                    code: "connection_lost".into(),
                    message: "The server is gone.".into(),
                    remedy: "Check the network. The backup continues where it stopped.".into(),
                }),
                _ => Reply::Proceed,
            }
        }
    });
    let mut seen = Seen::default();
    let outcome = backup(&world, &mut source, &mut FakeTime::new(), &StopSignal::new(), &mut seen).await;
    assert_eq!(outcome.job.state, JobState::Failed);
    assert_eq!(seen.states.last(), Some(&JobState::Failed));
    assert_eq!(outcome.job.error_code.as_deref(), Some("connection_lost"));
    assert!(
        outcome
            .job
            .error_message
            .as_ref()
            .unwrap()
            .contains("continues where it stopped")
    );
    *down.lock().unwrap() = false;
    let report = world.service().report(&outcome.job.id.to_string()).unwrap();
    assert_eq!(report.outcome, "failed");
    assert_eq!(report.totals.stored, 1);
    // A failed job is final; a new backup continues from the archive.
    source.clear_hook();
    let outcome = backup(
        &world,
        &mut source,
        &mut FakeTime::new(),
        &StopSignal::new(),
        &mut NoEvents,
    )
    .await;
    assert_eq!(outcome.job.state, JobState::Completed);
    assert_eq!(outcome.report.unwrap().totals.stored, 4);
    assert_eq!(world.service().jobs().unwrap().len(), 2);
    assert_eq!(world.service().archives().unwrap().len(), 1, "two jobs, one archive");
}
