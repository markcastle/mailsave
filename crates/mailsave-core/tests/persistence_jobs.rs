//! The job tables on a real database file: records, the checked state
//! changes, the queue, requests from another program, and what happens to
//! jobs a dead program left behind.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use mailsave_core::accounts::AccountJobs;
use mailsave_core::clock::{Clock, Timestamp};
use mailsave_core::ids::{AccountId, JobId};
use mailsave_core::jobs::{
    JobError, JobFolderCounts, JobFolderRecord, JobKind, JobRecord, JobState, NewJob, RequestedAction,
};
use mailsave_core::persistence::{AppDatabase, JobStore, LATEST_SCHEMA_VERSION};

const START: i64 = 1_797_609_600;

/// A clock the test moves by hand.
#[derive(Debug, Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    fn new() -> Self {
        Self(Arc::new(AtomicI64::new(START)))
    }
    fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
    fn at(&self) -> Timestamp {
        Timestamp::from_unix_seconds(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        self.at()
    }
}

fn open() -> (tempfile::TempDir, AppDatabase, ManualClock) {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let db = AppDatabase::open(dir.path(), Box::new(clock.clone())).unwrap();
    (dir, db, clock)
}

fn new_job(account: AccountId) -> NewJob {
    NewJob {
        kind: JobKind::Backup,
        account_id: account,
        account_name: "Anna".into(),
        archive_path: "/tmp/Anna.mailarc".into(),
    }
}

fn walk(store: &JobStore<'_>, id: JobId, states: &[JobState]) -> JobRecord {
    let mut job = store.get(id).unwrap();
    for state in states {
        job = store.transition(id, *state).unwrap();
    }
    job
}

const TO_RUNNING: [JobState; 4] = [JobState::Planning, JobState::Ready, JobState::Queued, JobState::Running];

#[test]
fn a_job_is_created_as_a_draft_and_found_by_id_or_by_the_start_of_its_id() {
    let (_dir, db, clock) = open();
    let store = db.jobs();
    let account = AccountId::new_random();
    let job = store.create(&new_job(account)).unwrap();
    assert_eq!(job.state, JobState::Draft);
    assert_eq!(job.kind, JobKind::Backup);
    assert_eq!(job.account_id, account);
    assert_eq!(job.account_name, "Anna");
    assert_eq!(job.archive_path, "/tmp/Anna.mailarc");
    assert_eq!((job.created_at, job.updated_at), (clock.at(), clock.at()));
    assert_eq!(
        (job.started_at, job.finished_at, job.queue_position),
        (None, None, None)
    );
    assert_eq!(store.get(job.id).unwrap(), job);

    let text = job.id.to_string();
    assert_eq!(store.find(&text).unwrap(), job);
    assert_eq!(store.find(&text[..8]).unwrap(), job);
    assert_eq!(store.find(&text[..8].to_uppercase()).unwrap(), job);
    for nothing in ["", "zzzz", "'; DROP TABLE jobs; --", "ffffffff-0000"] {
        let error = store.find(nothing).unwrap_err();
        assert!(matches!(error, JobError::NotFound { .. }), "{nothing}: {error}");
    }
    assert!(matches!(store.get(JobId::new_random()), Err(JobError::NotFound { .. })));
    // The start of an ID that two jobs share is refused, not guessed at.
    let mut others = Vec::new();
    loop {
        let other = store.create(&new_job(account)).unwrap();
        let shared = other.id.to_string().chars().next() == text.chars().next();
        others.push(other);
        if shared {
            break;
        }
    }
    assert!(matches!(store.find(&text[..1]), Err(JobError::Ambiguous { .. })));
    // Newest first.
    clock.advance(10);
    let newest = store.create(&new_job(account)).unwrap();
    assert_eq!(store.list().unwrap()[0], newest);
    assert_eq!(store.list().unwrap().len(), others.len() + 2);
}

#[test]
fn state_changes_follow_the_state_machine_and_stamp_the_times() {
    let (_dir, db, clock) = open();
    let store = db.jobs();
    let job = store.create(&new_job(AccountId::new_random())).unwrap();

    // Not allowed: nothing changes.
    let error = store.transition(job.id, JobState::Running).unwrap_err();
    assert!(
        matches!(
            error,
            JobError::InvalidTransition {
                from: JobState::Draft,
                to: JobState::Running,
                ..
            }
        ),
        "{error}"
    );
    assert!(error.to_string().contains("draft") && error.to_string().contains("running"));
    assert_eq!(store.get(job.id).unwrap().state, JobState::Draft);

    clock.advance(5);
    let queued = walk(&store, job.id, &TO_RUNNING[..3]);
    assert_eq!(queued.state, JobState::Queued);
    assert_eq!(queued.queue_position, Some(1));
    assert_eq!(queued.started_at, None);

    clock.advance(5);
    let running = store.transition(job.id, JobState::Running).unwrap();
    assert_eq!(running.queue_position, None, "a running job has left the queue");
    assert_eq!(running.started_at, Some(clock.at()));
    let started = running.started_at;

    // Pause and resume: the start time is the first start.
    clock.advance(5);
    walk(&store, job.id, &[JobState::Pausing, JobState::Paused, JobState::Queued]);
    clock.advance(5);
    let again = store.transition(job.id, JobState::Running).unwrap();
    assert_eq!(again.started_at, started);
    assert_eq!(again.finished_at, None);

    clock.advance(5);
    let done = walk(&store, job.id, &[JobState::Verifying, JobState::Completed]);
    assert_eq!(done.finished_at, Some(clock.at()));
    assert_eq!(done.updated_at, clock.at());
    // A finished job moves nowhere.
    for next in JobState::ALL {
        assert!(store.transition(job.id, next).is_err(), "{next}");
    }
    assert!(matches!(
        store.transition(JobId::new_random(), JobState::Planning),
        Err(JobError::NotFound { .. })
    ));
}

#[test]
fn the_queue_gives_places_in_order_and_counts_only_waiters_that_are_alive() {
    let (_dir, db, clock) = open();
    let store = db.jobs();
    let account = AccountId::new_random();
    let ids: Vec<JobId> = (0..3)
        .map(|_| {
            let job = store.create(&new_job(account)).unwrap();
            walk(&store, job.id, &TO_RUNNING[..3]).id
        })
        .collect();
    let positions: Vec<Option<u64>> = ids.iter().map(|id| store.get(*id).unwrap().queue_position).collect();
    assert_eq!(positions, [Some(1), Some(2), Some(3)]);

    let recently = clock.at();
    assert_eq!(store.queued_ahead(ids[0], recently).unwrap(), 0);
    assert_eq!(store.queued_ahead(ids[2], recently).unwrap(), 2);

    // The first waiter's program dies: it stops saying it is alive.
    clock.advance(60);
    store.heartbeat(ids[1]).unwrap();
    store.heartbeat(ids[2]).unwrap();
    let alive_since = Timestamp::from_unix_seconds(clock.at().unix_seconds() - 15).unwrap();
    assert_eq!(
        store.queued_ahead(ids[2], alive_since).unwrap(),
        1,
        "the dead waiter no longer counts"
    );
    assert_eq!(store.queued_ahead(ids[1], alive_since).unwrap(), 0);

    // A job that is not queued has nobody ahead.
    store.transition(ids[1], JobState::Running).unwrap();
    assert_eq!(store.queued_ahead(ids[1], alive_since).unwrap(), 0);
    // A new job queues behind the highest place ever in use right now.
    let later = store.create(&new_job(account)).unwrap();
    assert_eq!(walk(&store, later.id, &TO_RUNNING[..3]).queue_position, Some(4));
}

#[test]
fn a_request_from_another_program_is_kept_until_the_job_stops_and_a_cancel_is_never_weakened() {
    let (dir, db, clock) = open();
    let store = db.jobs();
    let job = store.create(&new_job(AccountId::new_random())).unwrap();
    walk(&store, job.id, &TO_RUNNING);
    assert_eq!(store.requested(job.id).unwrap(), None);

    // "Another program": a second handle on the same file.
    let other = AppDatabase::open(dir.path(), Box::new(clock.clone())).unwrap();
    other.jobs().request(job.id, RequestedAction::Pause).unwrap();
    assert_eq!(store.requested(job.id).unwrap(), Some(RequestedAction::Pause));
    other.jobs().request(job.id, RequestedAction::Cancel).unwrap();
    other.jobs().request(job.id, RequestedAction::Pause).unwrap();
    assert_eq!(store.requested(job.id).unwrap(), Some(RequestedAction::Cancel));

    // Still there while the job winds down, gone once it has stopped.
    let cancelling = store.transition(job.id, JobState::Cancelling).unwrap();
    assert_eq!(cancelling.requested, Some(RequestedAction::Cancel));
    let cancelled = store.transition(job.id, JobState::Cancelled).unwrap();
    assert_eq!(cancelled.requested, None);

    assert!(matches!(
        store.request(JobId::new_random(), RequestedAction::Pause),
        Err(JobError::NotFound { .. })
    ));
}

#[test]
fn plan_report_error_and_archive_run_are_stored_as_given() {
    let (_dir, db, _clock) = open();
    let store = db.jobs();
    let job = store.create(&new_job(AccountId::new_random())).unwrap();
    assert_eq!(store.plan(job.id).unwrap(), None);
    assert_eq!(store.summary(job.id).unwrap(), None);
    assert_eq!(store.archive_run(job.id).unwrap(), None);

    store.set_plan(job.id, r#"{"planVersion":1}"#).unwrap();
    store.set_summary(job.id, r#"{"reportVersion":1}"#).unwrap();
    store.set_archive_run(job.id, "run-1").unwrap();
    store
        .set_error(job.id, Some(("network", "The connection kept failing.")))
        .unwrap();
    assert_eq!(store.plan(job.id).unwrap().as_deref(), Some(r#"{"planVersion":1}"#));
    assert_eq!(
        store.summary(job.id).unwrap().as_deref(),
        Some(r#"{"reportVersion":1}"#)
    );
    assert_eq!(store.archive_run(job.id).unwrap().as_deref(), Some("run-1"));
    let stored = store.get(job.id).unwrap();
    assert_eq!(stored.error_code.as_deref(), Some("network"));
    assert_eq!(stored.error_message.as_deref(), Some("The connection kept failing."));
    store.set_error(job.id, None).unwrap();
    assert_eq!(store.get(job.id).unwrap().error_code, None);

    let missing = JobId::new_random();
    assert!(matches!(store.set_plan(missing, "{}"), Err(JobError::NotFound { .. })));
    assert!(matches!(store.plan(missing), Err(JobError::NotFound { .. })));
}

#[test]
fn folder_outcomes_are_stored_replaced_and_cleared() {
    let (_dir, db, _clock) = open();
    let store = db.jobs();
    let job = store.create(&new_job(AccountId::new_random())).unwrap();
    let folder = |ordinal: u32, state: &str, stored: u64| JobFolderRecord {
        job_id: job.id,
        ordinal,
        wire_name: b"Caf\xe9".to_vec(),
        display_name: "Café".into(),
        state: state.into(),
        source_epoch: Some(4_000_000_000),
        counts: JobFolderCounts {
            discovered: 10,
            stored,
            already_present: 1,
            rebound: 2,
            flags_updated: 3,
            vanished: 4,
            failed: 5,
            skipped: 6,
            bytes_stored: 7_000_000_000,
        },
        error: (state == "failed").then(|| "it broke".to_owned()),
    };
    store.save_folder(&folder(1, "failed", 2)).unwrap();
    store.save_folder(&folder(0, "completed", 9)).unwrap();
    assert_eq!(
        store.folders(job.id).unwrap(),
        [folder(0, "completed", 9), folder(1, "failed", 2)]
    );
    // Saving the same folder again replaces it.
    store.save_folder(&folder(1, "completed", 4)).unwrap();
    assert_eq!(store.folders(job.id).unwrap()[1], folder(1, "completed", 4));
    store.clear_folders(job.id).unwrap();
    assert!(store.folders(job.id).unwrap().is_empty());
    // A folder of a job that does not exist is refused by the database.
    let mut orphan = folder(0, "completed", 1);
    orphan.job_id = JobId::new_random();
    assert!(store.save_folder(&orphan).is_err());
}

#[test]
fn jobs_a_dead_program_left_behind_become_interrupted_and_nothing_else_is_touched() {
    let (_dir, db, clock) = open();
    let store = db.jobs();
    let account = AccountId::new_random();
    let make = |states: &[JobState]| walk(&store, store.create(&new_job(account)).unwrap().id, states).id;

    let running = make(&TO_RUNNING);
    let verifying = make(&[TO_RUNNING.as_slice(), &[JobState::Verifying]].concat());
    let pausing = make(&[TO_RUNNING.as_slice(), &[JobState::Pausing]].concat());
    let cancelling = make(&[TO_RUNNING.as_slice(), &[JobState::Cancelling]].concat());
    let paused = make(&[TO_RUNNING.as_slice(), &[JobState::Pausing, JobState::Paused]].concat());
    let completed = make(&[TO_RUNNING.as_slice(), &[JobState::Verifying, JobState::Completed]].concat());
    let draft = make(&[]);
    let ready = make(&TO_RUNNING[..2]);
    let dead_planner = make(&TO_RUNNING[..1]);
    let dead_waiter = make(&TO_RUNNING[..3]);
    store.request(running, RequestedAction::Pause).unwrap();

    // A minute later two more programs are alive: one planning, one queued.
    clock.advance(60);
    let live_planner = make(&TO_RUNNING[..1]);
    let live_waiter = make(&TO_RUNNING[..3]);
    let alive_since = Timestamp::from_unix_seconds(clock.at().unix_seconds() - 15).unwrap();

    let mut marked = store.mark_interrupted(alive_since).unwrap();
    marked.sort_by_key(ToString::to_string);
    let mut expected = vec![running, verifying, pausing, cancelling, dead_planner, dead_waiter];
    expected.sort_by_key(ToString::to_string);
    assert_eq!(marked, expected);

    let state = |id: JobId| store.get(id).unwrap().state;
    for id in expected {
        assert_eq!(state(id), JobState::Interrupted);
        assert_eq!(store.get(id).unwrap().queue_position, None);
    }
    assert_eq!(store.get(running).unwrap().requested, None);
    assert_eq!(state(paused), JobState::Paused);
    assert_eq!(state(completed), JobState::Completed);
    assert_eq!(state(draft), JobState::Draft);
    assert_eq!(state(ready), JobState::Ready);
    assert_eq!(state(live_planner), JobState::Planning);
    assert_eq!(state(live_waiter), JobState::Queued);
    // Doing it again finds nothing: an interrupted job stays interrupted
    // until a person resumes or cancels it (J-4).
    assert!(store.mark_interrupted(alive_since).unwrap().is_empty());
    assert!(JobState::Interrupted.can_become(JobState::Queued));
}

#[test]
fn an_account_knows_which_jobs_use_it() {
    let (_dir, db, _clock) = open();
    let store = db.jobs();
    let (anna, bob) = (AccountId::new_random(), AccountId::new_random());
    let make = |account, states: &[JobState]| walk(&store, store.create(&new_job(account)).unwrap().id, states);
    make(anna, &TO_RUNNING);
    make(anna, &TO_RUNNING[..3]);
    make(
        anna,
        &[TO_RUNNING.as_slice(), &[JobState::Pausing, JobState::Paused]].concat(),
    );
    make(
        anna,
        &[TO_RUNNING.as_slice(), &[JobState::Verifying, JobState::Completed]].concat(),
    );
    make(bob, &[]);
    let usage = store.usage(anna).unwrap();
    assert_eq!((usage.running, usage.paused), (2, 1));
    let usage = store.usage(bob).unwrap();
    assert_eq!((usage.running, usage.paused), (0, 0));
}

#[test]
fn a_database_from_before_jobs_is_copied_aside_and_upgraded_without_losing_anything() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    {
        let db = AppDatabase::open(dir.path(), Box::new(clock.clone())).unwrap();
        db.settings()
            .save(&mailsave_core::persistence::Settings::default())
            .unwrap();
    }
    // Take the file back to the layout of the previous version.
    let file = dir.path().join(mailsave_core::persistence::DATABASE_FILE);
    {
        let raw = rusqlite::Connection::open(&file).unwrap();
        raw.execute_batch(
            "DROP TABLE transfer_mappings; DROP TABLE job_items; DROP TABLE job_folders; DROP TABLE jobs; \
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let db = AppDatabase::open(dir.path(), Box::new(clock.clone())).unwrap();
    assert_eq!(db.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
    assert_eq!(LATEST_SCHEMA_VERSION, 5);
    assert!(
        !db.settings().is_unsaved().unwrap(),
        "the settings survived the upgrade"
    );
    db.jobs().create(&new_job(AccountId::new_random())).unwrap();
    let copies: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("before-upgrade-v2"))
        .collect();
    assert_eq!(copies.len(), 1, "one copy was made before upgrading (RP-7)");
    // The copy is the old layout: no jobs table.
    let copy = rusqlite::Connection::open(dir.path().join(&copies[0])).unwrap();
    let has_jobs: bool = copy
        .query_row(
            "SELECT count(*) = 1 FROM sqlite_schema WHERE name = 'jobs'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!has_jobs);
}

#[test]
fn a_stored_job_this_version_cannot_read_is_reported_and_left_alone() {
    let (dir, db, _clock) = open();
    let store = db.jobs();
    let job = store.create(&new_job(AccountId::new_random())).unwrap();
    let raw = rusqlite::Connection::open(dir.path().join(mailsave_core::persistence::DATABASE_FILE)).unwrap();
    for (column, value, complaint) in [
        ("state", "teleporting", "not a state"),
        ("kind", "migrate", "not a kind"),
        ("created_at", "yesterday", "not a time"),
        ("requested_action", "explode", "not a request"),
        ("account_id", "nobody", "account ID"),
    ] {
        let before: String = raw
            .query_row(&format!("SELECT {column} FROM jobs"), [], |row| {
                row.get::<_, Option<String>>(0)
            })
            .unwrap()
            .unwrap_or_default();
        raw.execute(&format!("UPDATE jobs SET {column} = ?1"), [value]).unwrap();
        let error = store.get(job.id).unwrap_err();
        assert!(matches!(error, JobError::Corrupt { .. }), "{column}: {error}");
        assert!(error.to_string().contains(complaint), "{column}: {error}");
        assert!(store.list().is_err());
        // Recovery skips it rather than guessing.
        assert!(store.mark_interrupted(Timestamp::UNIX_EPOCH).unwrap().is_empty());
        let after: String = raw
            .query_row(&format!("SELECT {column} FROM jobs"), [], |row| row.get(0))
            .unwrap();
        assert_eq!(after, value, "the row was not changed");
        if before.is_empty() {
            raw.execute(&format!("UPDATE jobs SET {column} = NULL"), []).unwrap();
        } else {
            raw.execute(&format!("UPDATE jobs SET {column} = ?1"), [before])
                .unwrap();
        }
    }
    assert_eq!(store.get(job.id).unwrap(), job);
}
