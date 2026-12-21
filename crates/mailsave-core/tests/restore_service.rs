//! The restore use case: a job from request to report, what a plan that
//! needs decisions does to its job, a reviewed plan run as it was shown,
//! and what is said about a job whose program died.
//!
//! The accounts are the in-memory ones of `common/memory_source.rs`; the
//! application database, the application lock and the archive are real
//! files in a temporary directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/memory_source.rs"]
mod memory_source;

use std::path::{Path, PathBuf};

use common::StepClock;
use mailsave_core::accounts::{Account, AuthMode, NewAccount, SecretStorage};
use mailsave_core::archive::FsArchiveWriter;
use mailsave_core::backup::{
    BackupLimits, BackupOptions, BackupService, FolderSelection, NoEvents, NoObserver, PlanRequest, RunEnd, RunParts,
    Runtime, ServiceError, StopSignal, plan_backup, run_backup,
};
use mailsave_core::ids::{AccountId, JobId};
use mailsave_core::jobs::NewJob;
use mailsave_core::jobs::{JobKind, JobRecord, JobState};
use mailsave_core::persistence::{AppDatabase, AppLock, DATABASE_FILE};
use mailsave_core::restore::{
    NoRestoreEvents, RestoreEvents, RestoreJobRequest, RestorePlan, RestorePolicies, RestoreProgress, RestoreService,
};
use mailsave_core::security::SecurityProfile;
use memory_source::{Call, FakeTime, Mailbox, MemFolder, MemMessage, MemorySource, Reply};

fn account(name: &str, host: &str) -> Account {
    Account::new(NewAccount {
        id: AccountId::new_random(),
        display_name: name.into(),
        email_label: None,
        host: host.into(),
        port: None,
        security: SecurityProfile::default(),
        username: "anna".into(),
        auth: AuthMode::Password,
        secret: SecretStorage::SessionOnly,
    })
    .unwrap()
}

fn msg(text: &str) -> MemMessage {
    MemMessage::new(format!("Subject: {text}\r\n\r\n{text} body\r\n").as_bytes(), &[])
}

fn source_mailbox() -> Mailbox {
    Mailbox {
        folders: vec![
            MemFolder::new("INBOX").with(vec![msg("one"), msg("two"), msg("three")]),
            MemFolder::new("Work").with(vec![msg("four")]),
        ],
        ..Mailbox::default()
    }
}

/// Backs `mailbox` up into a new archive at `path`.
async fn back_up(mailbox: Mailbox, path: &Path) {
    let source_account = account("Old", "old.example.test");
    let mut source = MemorySource::new(mailbox);
    let (mut time, clock, stop) = (FakeTime::new(), StepClock::new(), StopSignal::new());
    let options = BackupOptions::default();
    let planned = plan_backup(
        &mut source,
        &mut time,
        &clock,
        &stop,
        &options,
        &PlanRequest {
            account: &source_account,
            archive_path: path,
            selection: FolderSelection::AllSelectable,
            limits: BackupLimits::default(),
        },
        None,
    )
    .await
    .unwrap();
    let done = run_backup(
        RunParts {
            connector: &mut source,
            time: &mut time,
            clock: &clock,
            stop: &stop,
            observer: &mut NoObserver,
            options,
        },
        JobId::new_random(),
        &source_account,
        &planned.plan,
        FsArchiveWriter::create(path, common::clock()).unwrap(),
    )
    .await;
    assert_eq!(done.end, RunEnd::Completed, "{:?}", done.report);
    done.archive.unwrap().close().unwrap();
}

struct World {
    dir: tempfile::TempDir,
    archive_path: PathBuf,
    destination: MemorySource,
    account: Account,
    database: AppDatabase,
    clock: StepClock,
    time: FakeTime,
    stop: StopSignal,
}

impl World {
    async fn new(source: Mailbox) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("Old.mailarc");
        back_up(source, &archive_path).await;
        let destination = MemorySource::new(Mailbox {
            folders: vec![MemFolder::new("INBOX")],
            ..Mailbox::default()
        });
        destination.set_capabilities(&["IMAP4REV1", "UIDPLUS"]);
        let database = AppDatabase::open(&dir.path().join("data"), common::clock()).unwrap();
        Self {
            archive_path,
            destination,
            account: account("New", "new.example.test"),
            database,
            clock: StepClock::new(),
            time: FakeTime::new(),
            stop: StopSignal::new(),
            dir,
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn request(&self) -> RestoreJobRequest {
        RestoreJobRequest {
            archive_path: self.archive_path.clone(),
            archived_account: None,
            policies: RestorePolicies::default(),
            max_message_bytes: 1 << 26,
        }
    }

    fn appends(&self) -> usize {
        self.destination
            .calls()
            .iter()
            .filter(|call| matches!(call, Call::Append(..)))
            .count()
    }
}

/// Records what the service tells a front end.
#[derive(Default)]
struct Seen {
    states: Vec<JobState>,
    planned: Vec<u64>,
    progress: usize,
    waiting: Vec<u64>,
}

impl RestoreEvents for Seen {
    fn planned(&mut self, _job: &JobRecord, plan: &RestorePlan) {
        self.planned.push(plan.estimate.messages_to_add_at_most);
    }
    fn state(&mut self, job: &JobRecord) {
        self.states.push(job.state);
    }
    fn waiting(&mut self, _job: &JobRecord, ahead: u64) {
        self.waiting.push(ahead);
    }
    fn progress(&mut self, _progress: &RestoreProgress) {
        self.progress += 1;
    }
}

#[tokio::test]
async fn a_restore_job_goes_from_request_to_report_and_is_kept_apart_from_backups() {
    let mut world = World::new(source_mailbox()).await;
    let data_dir = world.data_dir();
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let mut seen = Seen::default();
    let request = world.request();
    let outcome = service
        .restore(
            &world.account,
            &request,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut seen,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::Completed, "{:?}", outcome.job);
    assert_eq!(outcome.job.kind, JobKind::Restore);
    assert_eq!(seen.planned, [4]);
    assert!(seen.progress > 0);
    assert_eq!(seen.states.first(), Some(&JobState::Planning));
    assert_eq!(seen.states.last(), Some(&JobState::Completed));
    assert!(seen.states.contains(&JobState::Running), "{:?}", seen.states);
    assert!(seen.states.contains(&JobState::Verifying), "{:?}", seen.states);
    let report = outcome.report.unwrap();
    assert_eq!((report.totals.added, report.totals.verified_exact), (4, 4));
    assert_eq!(world.appends(), 4);

    // The plan and the report are kept with the job.
    let reference = outcome.job.id.to_string();
    assert_eq!(service.report(&reference).unwrap(), report);
    let plan = service.plan_of(&reference).unwrap().unwrap();
    assert_eq!(Some(plan), outcome.plan);

    // The backup side does not mistake it for one of its own.
    let backups = BackupService::new(&world.database, &data_dir, &world.clock);
    let refused = backups.report(&reference).unwrap_err();
    assert!(matches!(refused, ServiceError::WrongState { .. }), "{refused}");
    assert!(refused.to_string().contains("it is a restore"), "{refused}");
    let mut source = MemorySource::new(source_mailbox());
    let resumed = backups
        .resume(
            outcome.job.id,
            &world.account,
            Runtime {
                connector: &mut source,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoEvents,
        )
        .await
        .unwrap_err();
    assert!(resumed.to_string().contains("running the restore again"), "{resumed}");
    assert!(source.calls().is_empty(), "nothing was contacted");
    assert!(backups.job(&reference).unwrap().plan.is_none());
}

#[tokio::test]
async fn a_plan_that_needs_decisions_leaves_its_job_waiting_for_the_person_and_writes_nothing() {
    let mut mailbox = source_mailbox();
    // "Work" and "work" may be one folder at the destination.
    mailbox.folders.push(MemFolder::new("work").with(vec![msg("five")]));
    let mut world = World::new(mailbox).await;
    let data_dir = world.data_dir();
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let request = world.request();
    let outcome = service
        .restore(
            &world.account,
            &request,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::NeedsAttention);
    assert_eq!(outcome.job.error_code.as_deref(), Some("mapping_needs_decisions"));
    assert!(outcome.report.is_none());
    assert!(!outcome.plan.unwrap().conflicts.is_empty());
    assert_eq!(world.appends(), 0);
    assert!(
        !world
            .destination
            .calls()
            .iter()
            .any(|call| matches!(call, Call::Create(..))),
        "no folder was created"
    );
    // It never ran, so there is no report to show.
    let no_report = service.report(&outcome.job.id.to_string()).unwrap_err();
    assert!(matches!(no_report, ServiceError::NoReport { .. }), "{no_report}");
}

#[tokio::test]
async fn an_archive_that_cannot_be_read_fails_the_job_before_the_destination_is_touched() {
    let mut world = World::new(source_mailbox()).await;
    let data_dir = world.data_dir();
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let mut request = world.request();
    request.archive_path = world.dir.path().join("Nothing.mailarc");
    let outcome = service
        .restore(
            &world.account,
            &request,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::Failed);
    assert_eq!(outcome.job.error_code.as_deref(), Some("planning_failed"));
    assert!(outcome.plan.is_none() && outcome.report.is_none());
    assert!(world.destination.calls().is_empty());
}

#[tokio::test]
async fn a_reviewed_plan_runs_only_for_its_own_account_and_only_while_the_archive_is_there() {
    let mut world = World::new(source_mailbox()).await;
    let data_dir = world.data_dir();
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let request = world.request();
    let planned = service
        .plan(
            &world.account,
            &request,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
        )
        .await
        .unwrap();
    assert_eq!(world.appends(), 0, "planning is a dry run");

    // Shown for one account, it is not run for another.
    let other = account("Other", "other.example.test");
    let refused = service
        .restore_planned(
            &other,
            planned.clone(),
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, ServiceError::PlanForAnotherAccount), "{refused}");

    // The archive goes away between the plan and the run.
    let moved = world.dir.path().join("Moved.mailarc");
    std::fs::rename(&world.archive_path, &moved).unwrap();
    let gone = service
        .restore_planned(
            &world.account,
            planned.clone(),
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap();
    assert_eq!(gone.job.state, JobState::Failed);
    assert_eq!(gone.job.error_code.as_deref(), Some("archive_unavailable"));
    assert_eq!(world.appends(), 0);

    // Back in place, the plan runs as it was shown.
    std::fs::rename(&moved, &world.archive_path).unwrap();
    let mut seen = Seen::default();
    let done = service
        .restore_planned(
            &world.account,
            planned,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut seen,
        )
        .await
        .unwrap();
    assert_eq!(done.job.state, JobState::Completed, "{:?}", done.job);
    assert_eq!(done.report.unwrap().totals.added, 4);
}

#[tokio::test]
async fn a_restore_asked_to_stop_before_it_starts_is_cancelled_without_writing() {
    let mut world = World::new(source_mailbox()).await;
    let data_dir = world.data_dir();
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let request = world.request();
    world.stop.request_cancel();
    let outcome = service
        .restore(
            &world.account,
            &request,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::Cancelled, "{:?}", outcome.job);
    assert_eq!(world.appends(), 0);
}

#[tokio::test]
async fn a_job_whose_program_died_is_reported_from_the_record_of_each_message() {
    let mut world = World::new(source_mailbox()).await;
    let data_dir = world.data_dir();
    let job = {
        let service = RestoreService::new(&world.database, &data_dir, &world.clock);
        let request = world.request();
        service
            .restore(
                &world.account,
                &request,
                Runtime {
                    connector: &mut world.destination,
                    time: &mut world.time,
                    stop: &world.stop,
                },
                &mut NoRestoreEvents,
            )
            .await
            .unwrap()
            .job
            .id
    };
    // What a killed program leaves: the job still "running", no report,
    // and one message whose APPEND was announced but never settled.
    {
        let raw = rusqlite::Connection::open(data_dir.join(DATABASE_FILE)).unwrap();
        raw.execute(
            "UPDATE jobs SET state = 'running', summary = NULL, finished_at = NULL WHERE id = ?1",
            [job.to_string()],
        )
        .unwrap();
        let changed = raw
            .execute(
                "UPDATE job_items SET state = 'append_intent' WHERE id = (SELECT MIN(id) FROM job_items WHERE job_id = ?1)",
                [job.to_string()],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let report = service.report(&job.to_string()).unwrap();
    assert_eq!(report.outcome, "interrupted");
    // The announced APPEND is unresolved, never assumed either way.
    assert_eq!((report.totals.added, report.totals.unresolved), (3, 1));
    assert!(!report.verification.fully_verified);
    assert_eq!(report.error.as_ref().unwrap().code, "interrupted");
    assert!(report.warnings[0].contains("may or may not have arrived"));
    let jobs = BackupService::new(&world.database, &data_dir, &world.clock);
    assert_eq!(jobs.job(&job.to_string()).unwrap().job.state, JobState::Interrupted);
}

/// Runs a restore that is paused when its second message is sent.
async fn paused_restore(world: &mut World) -> JobRecord {
    let data_dir = world.data_dir();
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let request = world.request();
    let stop = world.stop.clone();
    let mut appends = 0;
    world.destination.set_hook(move |call, _| {
        if matches!(call, Call::Append(..)) {
            appends += 1;
            if appends == 2 {
                stop.request_pause();
            }
        }
        Reply::Proceed
    });
    let outcome = service
        .restore(
            &world.account,
            &request,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::Paused, "{:?}", outcome.job);
    assert_eq!(
        world.appends(),
        2,
        "the message in hand was finished, the next not started"
    );
    world.destination.clear_hook();
    world.stop = StopSignal::new();
    outcome.job
}

#[tokio::test]
async fn a14_a_paused_restore_is_continued_under_the_same_job_with_its_stored_plan() {
    let mut world = World::new(source_mailbox()).await;
    let paused = paused_restore(&mut world).await;
    let data_dir = world.data_dir();
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let partial = service.report(&paused.id.to_string()).unwrap();
    assert_eq!(partial.outcome, "paused");
    assert_eq!(partial.totals.added, 2);

    // Not with another account.
    let other = account("Other", "other.example.test");
    let refused = service
        .resume(
            paused.id,
            &other,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, ServiceError::WrongAccount { .. }), "{refused}");
    assert_eq!(world.appends(), 2);

    let mut seen = Seen::default();
    let outcome = service
        .resume(
            paused.id,
            &world.account,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut seen,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.id, paused.id);
    assert_eq!(outcome.job.state, JobState::Completed, "{:?}", outcome.job);
    assert!(seen.planned.is_empty(), "no new plan is made");
    assert!(seen.states.contains(&JobState::Running), "{:?}", seen.states);
    assert_eq!(world.appends(), 4, "only what was left was sent");
    // One report for the whole job.
    let report = outcome.report.unwrap();
    assert_eq!((report.totals.added, report.totals.verified_exact), (4, 4));
    assert_eq!(report.totals.already_restored, 0);
    assert!(report.verification.fully_verified);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("continued after a stop"))
    );
    assert_eq!(service.report(&paused.id.to_string()).unwrap(), report);

    // A finished job is not continued; nor is a backup.
    let again = service
        .resume(
            paused.id,
            &world.account,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap_err();
    assert!(again.to_string().contains("it is finished"), "{again}");
    let backup = world
        .database
        .jobs()
        .create(&NewJob {
            kind: JobKind::Backup,
            account_id: world.account.id(),
            account_name: "New".into(),
            archive_path: world.archive_path.to_string_lossy().into_owned(),
        })
        .unwrap();
    let not_ours = service
        .resume(
            backup.id,
            &world.account,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap_err();
    assert!(not_ours.to_string().contains("it is not a restore"), "{not_ours}");
    assert_eq!(world.appends(), 4);
}

#[tokio::test]
async fn a10_a_restore_whose_program_died_mid_upload_is_continued_without_a_duplicate() {
    let mut world = World::new(source_mailbox()).await;
    let paused = paused_restore(&mut world).await;
    let data_dir = world.data_dir();
    // What a killed program leaves: the job still "running", and the
    // second message announced but never settled, although it arrived.
    {
        let raw = rusqlite::Connection::open(data_dir.join(DATABASE_FILE)).unwrap();
        raw.execute(
            "UPDATE jobs SET state = 'running' WHERE id = ?1",
            [paused.id.to_string()],
        )
        .unwrap();
        raw.execute(
            "UPDATE job_items SET state = 'append_intent', destination_uid = NULL, verification_level = NULL
             WHERE id = (SELECT MAX(id) FROM job_items WHERE job_id = ?1)",
            [paused.id.to_string()],
        )
        .unwrap();
        let forgotten = raw
            .execute(
                "DELETE FROM transfer_mappings WHERE job_id = ?1 AND destination_uid =
                     (SELECT MAX(destination_uid) FROM transfer_mappings WHERE job_id = ?1)",
                [paused.id.to_string()],
            )
            .unwrap();
        assert_eq!(forgotten, 1);
    }
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let outcome = service
        .resume(
            paused.id,
            &world.account,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap();
    // The message that had arrived was found and adopted, not sent again.
    assert_eq!(outcome.job.state, JobState::CompletedWithWarnings, "{:?}", outcome.job);
    assert_eq!(world.appends(), 4);
    let report = outcome.report.unwrap();
    assert_eq!((report.totals.added, report.totals.adopted), (3, 1), "{report:#?}");
    assert_eq!(report.totals.unresolved, 0);
    let in_inbox = world.destination.edit(|mailbox| mailbox.folder("INBOX").messages.len());
    assert_eq!(in_inbox, 3);
}

#[tokio::test]
async fn a15_a_restore_started_while_another_job_runs_waits_its_turn() {
    let mut world = World::new(source_mailbox()).await;
    let data_dir = world.data_dir();
    // "Another MailSave window" is running a job.
    let held = std::sync::Arc::new(std::sync::Mutex::new(Some(AppLock::try_acquire(&data_dir).unwrap())));
    let polls = std::sync::Arc::new(std::sync::Mutex::new(0u32));
    world.time.on_sleep({
        let (held, polls) = (held.clone(), polls.clone());
        move |_| {
            let mut polls = polls.lock().unwrap();
            *polls += 1;
            if *polls == 3 {
                held.lock().unwrap().take();
            }
        }
    });
    let service = RestoreService::new(&world.database, &data_dir, &world.clock);
    let request = world.request();
    let mut seen = Seen::default();
    let outcome = service
        .restore(
            &world.account,
            &request,
            Runtime {
                connector: &mut world.destination,
                time: &mut world.time,
                stop: &world.stop,
            },
            &mut seen,
        )
        .await
        .unwrap();
    assert_eq!(outcome.job.state, JobState::Completed, "{:?}", outcome.job);
    assert_eq!(seen.waiting, [0], "it said once that it is waiting for the running job");
    let queued = seen.states.iter().position(|state| *state == JobState::Queued).unwrap();
    let running = seen
        .states
        .iter()
        .position(|state| *state == JobState::Running)
        .unwrap();
    assert!(queued < running);
    // Nothing was written while it waited.
    assert_eq!(world.appends(), 4);
}
