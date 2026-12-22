//! The desktop's restore and migration commands against real IMAP servers
//! started inside this test process (`mini_imap.rs`), with a temporary
//! data folder, real archives on disk and an in-memory credential store.
//!
//! These are M5's desktop journeys below the window:
//!
//! - Restore: plan (the dry run, nothing created or added), start the
//!   reviewed plan, follow its events, read and export the report, plan
//!   again and see everything already restored.
//! - A folder mapping that needs a decision stops before a job exists
//!   (A24). A full destination stops the job for the person, and the same
//!   job is resumed once there is room.
//! - Migration via an archive and directly, into two empty destinations
//!   that end up alike (A31 at this layer), each as ordinary jobs with
//!   step events. A migration that stops says where and why.
//! - A17: the canary password is in no response, event or file. Every
//!   destination received only reading commands, `CREATE` and `APPEND`.
//!
//! The same run writes the window's fixtures for these screens,
//! `ui/src/test/fixtures/transfer.json`. Regenerate it with:
//!
//! ```sh
//! MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test transfer_commands
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

#[path = "../../crates/mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;
mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailsave_app::backup::{self, ArchiveChoice, BackupForm, JobEvent, PlanOutcome, ReportFormat};
use mailsave_app::engine::Engine;
use mailsave_app::error::ErrorCode;
use mailsave_app::runner::Runner;
use mailsave_app::transfer::{
    self, MappingForm, MigrationEnd, MigrationForm, MigrationOutcome, MigrationPlanOutcome, MigrationRoute,
    MigrationStep, MigrationStepEvent, RestoreForm, RestorePlanOutcome, StepSink,
};
use mailsave_core::credentials::SessionCredentialStore;
use mailsave_core::jobs::JobState;
use mailsave_core::restore::ExplicitMap;
use mini_imap::{MiniFolder, MiniServer};
use support::{
    CANARY, Events, Recorder, assert_canary_nowhere, fixed_clock, message, normalise, plaintext_account_named, wait,
};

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

fn empty_mailbox() -> Vec<MiniFolder> {
    vec![MiniFolder::new("INBOX", vec![])]
}

fn mapping() -> MappingForm {
    MappingForm {
        root: None,
        rules: Vec::new(),
        use_roles: true,
        include_trash: false,
        include_junk: false,
        include_deleted: false,
        only_present: false,
        sync_flags: false,
    }
}

fn restore_form(archive: &Path, destination: &str, mapping: MappingForm) -> RestoreForm {
    RestoreForm {
        archive_path: archive.display().to_string(),
        archived_account: None,
        destination_account_id: destination.to_owned(),
        folders: None,
        mapping,
    }
}

fn migration_form(source: &str, destination: &str, route: MigrationRoute) -> MigrationForm {
    MigrationForm {
        source_account_id: source.to_owned(),
        destination_account_id: destination.to_owned(),
        route,
        folders: None,
        // A migration syncs flags on its reruns (FS-1).
        mapping: MappingForm {
            sync_flags: true,
            ..mapping()
        },
    }
}

/// Every migration step a sink received, in order.
#[derive(Clone, Default)]
struct Steps(Arc<Mutex<Vec<MigrationStepEvent>>>);

impl Steps {
    fn sink(&self) -> StepSink {
        let steps = self.0.clone();
        Arc::new(move |event| steps.lock().unwrap().push(event))
    }

    fn all(&self) -> Vec<MigrationStepEvent> {
        self.0.lock().unwrap().clone()
    }

    /// The steps of `operation` as they began, without the repeats that
    /// name each step's job.
    fn of(&self, operation: &str) -> Vec<MigrationStep> {
        self.all()
            .into_iter()
            .filter(|event| event.operation_id == operation && event.job_id.is_none())
            .map(|event| event.step)
            .collect()
    }

    /// The jobs `operation` named, in order.
    fn jobs(&self, operation: &str) -> Vec<String> {
        self.all()
            .into_iter()
            .filter(|event| event.operation_id == operation)
            .filter_map(|event| event.job_id)
            .collect()
    }

    fn json(&self) -> Vec<String> {
        self.all()
            .iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect()
    }
}

/// The states `job` passed through, by its state events.
fn states(events: &Events, job: &str) -> Vec<JobState> {
    events
        .all()
        .iter()
        .filter_map(|event| match event {
            JobEvent::State(state) if state.job.id == job => Some(state.job.state),
            _ => None,
        })
        .collect()
}

/// Backs the account up into a new archive called `name` under `home`.
fn back_up(engine: &Engine, runner: &Runner, account: &str, home: &Path, name: &str, events: &Events) {
    let form = BackupForm {
        account_id: account.to_owned(),
        archive: ArchiveChoice::New {
            parent: home.display().to_string(),
            name: name.to_owned(),
        },
        folders: None,
    };
    let PlanOutcome::Planned { plan, .. } = wait(backup::plan(engine, runner, form)).unwrap() else {
        panic!("the backup could not be planned")
    };
    let job = wait(backup::start(engine, runner, &plan.plan_id, events.sink())).unwrap();
    let JobEvent::Finished(finished) = events.finished(&job.id) else {
        unreachable!()
    };
    assert_eq!(finished.job.state, JobState::Completed);
}

struct World {
    engine: Engine,
    runner: Runner,
    events: Events,
    steps: Steps,
    recorder: Recorder,
}

/// Restore of an archive: plan, run, report, export, plan again.
fn restore_scenario(world: &mut World, home: &Path) {
    let World {
        engine,
        runner,
        events,
        recorder,
        ..
    } = world;
    let old = MiniServer::start(mailbox());
    let new = MiniServer::start(empty_mailbox());
    recorder.ports.extend([old.port(), new.port()]);
    let source = plaintext_account_named(engine, old.port(), "Ada at home");
    let destination = plaintext_account_named(engine, new.port(), "Ada at work");
    back_up(engine, runner, &source, home, "Ada", events);
    let archive = home.join("Ada.mailarc");

    // The dry run creates and adds nothing (PL-2).
    let plan = recorder.ok(
        "planRestore",
        wait(transfer::plan_restore(
            engine,
            runner,
            restore_form(&archive, &destination, mapping()),
        )),
    );
    assert_eq!(plan["outcome"], "planned");
    assert_eq!(plan["plan"]["estimate"]["messagesInScope"], 4);
    assert_eq!(plan["plan"]["estimate"]["foldersToCreate"], 2);
    assert_eq!(plan["plan"]["conflicts"].as_array().unwrap().len(), 0);
    assert_eq!(plan["commands"]["readOnly"], true);
    assert_eq!(new.appended(), 0);
    assert!(new.commands_that_could_change_mail().is_empty());
    let plan_id = plan["plan"]["planId"].as_str().unwrap().to_owned();

    // A backup's "start" does not take a restore's plan, and the other way
    // round; the plan is still there afterwards only for its own kind.
    let mixed = wait(backup::start(engine, runner, &plan_id, events.sink())).unwrap_err();
    assert_eq!(mixed.code, ErrorCode::PlanExpired);
    let plan = wait(transfer::plan_restore(
        engine,
        runner,
        restore_form(&archive, &destination, mapping()),
    ))
    .unwrap();
    let RestorePlanOutcome::Planned { plan, .. } = plan else {
        panic!("the restore could not be planned again")
    };

    let job = recorder.ok(
        "restoreJobStarted",
        wait(transfer::start_restore(engine, runner, &plan.plan_id, events.sink())),
    );
    assert_eq!(job["kind"], "restore");
    let id = job["id"].as_str().unwrap().to_owned();
    let JobEvent::Finished(finished) = events.finished(&id) else {
        unreachable!()
    };
    assert_eq!(finished.job.state, JobState::Completed);
    assert!(finished.has_report && finished.problem.is_none());
    recorder.keep("eventRestoreFinished", &finished);
    use JobState as S;
    assert_eq!(
        states(events, &id),
        [S::Planning, S::Ready, S::Queued, S::Running, S::Verifying, S::Completed]
    );
    let progress = events
        .all()
        .into_iter()
        .rev()
        .find_map(|event| match event {
            JobEvent::RestoreProgress(progress) if progress.progress.job_id == id => Some(progress),
            _ => None,
        })
        .expect("a restore reports its progress");
    assert_eq!(progress.progress.counts.added, 4);
    recorder.keep("eventRestoreProgress", &progress);
    assert_eq!(new.appended(), 4);
    assert!(new.commands_outside_the_destination_rule().is_empty());
    assert_eq!(runner.running(), 0);

    let report = recorder.ok("restoreReport", wait(transfer::get_restore_report(engine, &id)));
    assert_eq!(report["outcome"], "completed");
    assert_eq!(report["totals"]["added"], 4);
    assert_eq!(report["commands"]["withinDestinationRule"], true);
    recorder.ok("restoreJobDetail", wait(backup::get_job(engine, runner, &id)));
    // The backup's report command says plainly that this is not a backup.
    assert!(wait(backup::get_report(engine, &id)).is_err());

    // Export writes the restore's report, in both formats, never over a file.
    for format in [ReportFormat::Json, ReportFormat::Csv] {
        let path = home.join(format!("restore-report.{}", format.extension()));
        let exported = wait(backup::export_report(engine, &id, format, &path)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(exported.bytes, text.len() as u64);
        assert!(text.contains("restore"), "{text}");
        recorder.everything.push(text);
        let again = wait(backup::export_report(engine, &id, format, &path)).unwrap_err();
        assert_eq!(again.code, ErrorCode::FileExists);
    }

    // A finished restore is not resumed; a new one adds nothing twice.
    let finished = wait(backup::resume(engine, runner, &id, events.sink())).unwrap_err();
    assert_eq!(finished.code, ErrorCode::JobStateConflict);
    assert!(finished.message.contains("restore"), "{}", finished.message);
    let again = recorder.ok(
        "planRestoreAgain",
        wait(transfer::plan_restore(
            engine,
            runner,
            restore_form(&archive, &destination, mapping()),
        )),
    );
    assert_eq!(again["plan"]["estimate"]["alreadyRestored"], 4);
    assert_eq!(again["plan"]["estimate"]["messagesToAddAtMost"], 0);

    // Two archived folders into one destination folder, when only one of
    // them was sent there by a rule, is a conflict the person settles;
    // nothing runs until then (A24).
    let both_into_one = MappingForm {
        rules: vec![ExplicitMap {
            source: "Projects".to_owned(),
            destination: "Sent".to_owned(),
        }],
        ..mapping()
    };
    let conflict = recorder.ok(
        "planRestoreConflict",
        wait(transfer::plan_restore(
            engine,
            runner,
            restore_form(&archive, &destination, both_into_one),
        )),
    );
    assert_eq!(conflict["plan"]["conflicts"][0]["kind"], "two_into_one");
    let conflict_plan = conflict["plan"]["planId"].as_str().unwrap();
    let jobs_before = wait(backup::list_jobs(engine)).unwrap().len();
    for _ in 0..2 {
        // Refused, and still refused: the plan is kept, not used up.
        let refused = wait(transfer::start_restore(engine, runner, conflict_plan, events.sink())).unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidRequest);
    }
    assert_eq!(wait(backup::list_jobs(engine)).unwrap().len(), jobs_before);
    assert_eq!(new.appended(), 4);
}

/// A destination that is full stops the restore for the person; the same
/// job is resumed once there is room.
fn full_destination_scenario(world: &mut World, home: &Path) {
    let World {
        engine,
        runner,
        events,
        recorder,
        ..
    } = world;
    let old = MiniServer::start(mailbox());
    let new = MiniServer::start(empty_mailbox());
    let source = plaintext_account_named(engine, old.port(), "Grace at home");
    let destination = plaintext_account_named(engine, new.port(), "Grace at work");
    back_up(engine, runner, &source, home, "Grace", events);
    let archive = home.join("Grace.mailarc");
    new.refuse_appends("[OVERQUOTA] Quota exceeded");

    let RestorePlanOutcome::Planned { plan, .. } = wait(transfer::plan_restore(
        engine,
        runner,
        restore_form(&archive, &destination, mapping()),
    ))
    .unwrap() else {
        panic!("the restore could not be planned")
    };
    let job = wait(transfer::start_restore(engine, runner, &plan.plan_id, events.sink())).unwrap();
    let JobEvent::Finished(stopped) = events.finished(&job.id) else {
        unreachable!()
    };
    assert_eq!(stopped.job.state, JobState::NeedsAttention);
    assert!(stopped.job.resumable);
    assert_eq!(new.appended(), 0);
    recorder.everything.push(serde_json::to_string(&stopped).unwrap());

    new.accept_appends();
    let resumed = wait(backup::resume(engine, runner, &job.id, events.sink())).unwrap();
    assert_eq!(resumed.id, job.id);
    assert_eq!(resumed.kind, "restore");
    let done = events.until("the resumed restore finished", |event| {
        matches!(event, JobEvent::Finished(finished)
            if finished.job.id == job.id && finished.revision > stopped.revision)
    });
    let JobEvent::Finished(done) = done else { unreachable!() };
    assert_eq!(done.job.state, JobState::Completed);
    assert_eq!(new.appended(), 4);
    assert!(new.commands_outside_the_destination_rule().is_empty());
}

fn run(world: &World, form: MigrationForm, operation: &str) -> MigrationOutcome {
    wait(transfer::run_migration(
        &world.engine,
        &world.runner,
        form,
        operation,
        world.events.sink(),
        world.steps.sink(),
    ))
    .unwrap()
}

/// The same mailbox migrated via an archive and directly, into two empty
/// destinations.
fn migration_scenario(world: &mut World, home: &Path) {
    let old = MiniServer::start(mailbox());
    let via = MiniServer::start(empty_mailbox());
    let direct = MiniServer::start(empty_mailbox());
    world.recorder.ports.extend([old.port(), via.port(), direct.port()]);
    let source = plaintext_account_named(&world.engine, old.port(), "Linus at home");
    let via_account = plaintext_account_named(&world.engine, via.port(), "Linus at work");
    let direct_account = plaintext_account_named(&world.engine, direct.port(), "Linus at the club");
    let new_archive = MigrationRoute::ViaArchive {
        archive: ArchiveChoice::New {
            parent: home.display().to_string(),
            name: "Linus".to_owned(),
        },
    };
    let archive = home.join("Linus.mailarc");
    let existing_archive = MigrationRoute::ViaArchive {
        archive: ArchiveChoice::Existing {
            path: archive.display().to_string(),
        },
    };

    // Before the first pass only the source can be read.
    let first = world.recorder.ok(
        "planMigrationFirst",
        wait(transfer::plan_migration(
            &world.engine,
            migration_form(&source, &via_account, new_archive.clone()),
        )),
    );
    assert_eq!(first["outcome"], "planned");
    assert_eq!(first["source"]["estimate"]["messagesToFetch"], 4);
    assert!(first["destination"].is_null() && first["spoolBytes"].is_null());
    assert!(!archive.exists(), "planning creates no archive");
    assert_eq!(via.appended(), 0);

    let outcome = run(world, migration_form(&source, &via_account, new_archive), "migration-1");
    world.recorder.keep("migrationViaArchive", &outcome);
    assert_eq!(outcome.end, MigrationEnd::Completed);
    assert_eq!(outcome.archive_path.as_deref(), Some(archive.to_str().unwrap()));
    assert!(outcome.direct.is_none() && outcome.reason.is_none());
    let backup_job = outcome.backup_job.unwrap();
    let restore_job = outcome.restore_job.unwrap();
    assert_eq!((backup_job.kind, restore_job.kind), ("backup", "restore"));
    assert_eq!(
        world.steps.of("migration-1"),
        [MigrationStep::BackingUp, MigrationStep::Restoring]
    );
    // Each step names its job, so the window can follow and stop it.
    assert_eq!(
        world.steps.jobs("migration-1"),
        [backup_job.id.clone(), restore_job.id.clone()]
    );
    // Each half is an ordinary job, with its own "finished".
    for job in [&backup_job, &restore_job] {
        let JobEvent::Finished(finished) = world.events.finished(&job.id) else {
            unreachable!()
        };
        assert_eq!(finished.job.state, JobState::Completed);
        assert!(finished.has_report && finished.problem.is_none());
    }
    assert_eq!(world.runner.running(), 0);
    assert_eq!(via.appended(), 4);
    assert!(via.commands_outside_the_destination_rule().is_empty());
    assert!(old.commands_that_could_change_mail().is_empty());

    // With the archive there, the next pass can be previewed in full.
    let again = world.recorder.ok(
        "planMigrationAgain",
        wait(transfer::plan_migration(
            &world.engine,
            migration_form(&source, &via_account, existing_archive.clone()),
        )),
    );
    assert_eq!(again["source"]["estimate"]["messagesToFetch"], 0);
    assert_eq!(again["destination"]["estimate"]["alreadyRestored"], 4);
    let rerun = run(
        world,
        migration_form(&source, &via_account, existing_archive),
        "migration-2",
    );
    assert_eq!(rerun.end, MigrationEnd::Completed);
    assert_eq!(via.appended(), 4, "a rerun adds nothing twice");

    // The direct route: the same result (MG-2), and nothing is kept here.
    let direct_route = MigrationRoute::Direct { start_over: false };
    let preview = world.recorder.ok(
        "planMigrationDirect",
        wait(transfer::plan_migration(
            &world.engine,
            migration_form(&source, &direct_account, direct_route.clone()),
        )),
    );
    assert!(preview["spoolBytes"].as_u64().unwrap() > 0 && preview["destination"].is_null());
    let outcome = run(
        world,
        migration_form(&source, &direct_account, direct_route),
        "migration-3",
    );
    world.recorder.keep("migrationDirect", &outcome);
    assert_eq!(outcome.end, MigrationEnd::Completed);
    assert!(outcome.archive_path.is_none());
    let figures = outcome.direct.unwrap();
    assert_eq!((figures.fetched_messages, figures.delivered.added), (4, 4));
    assert_eq!((figures.removed_messages, figures.kept_messages), (4, 0));
    assert!(figures.violations.is_empty());
    let steps = world.steps.of("migration-3");
    assert!(
        matches!(steps[0], MigrationStep::Fetching { round: 1, .. }),
        "{steps:?}"
    );
    assert!(steps.contains(&MigrationStep::Delivering { round: 1 }));
    if let Some(event) = world
        .steps
        .all()
        .into_iter()
        .find(|event| matches!(event.step, MigrationStep::Delivering { .. }) && event.job_id.is_some())
    {
        world.recorder.keep("eventMigrationStep", &event);
    }
    assert_eq!(world.runner.running(), 0);
    assert_eq!(direct.appended(), via.appended());
    assert!(direct.commands_outside_the_destination_rule().is_empty());
    assert!(old.commands_that_could_change_mail().is_empty());
    let start_over = run(
        world,
        migration_form(&source, &direct_account, MigrationRoute::Direct { start_over: true }),
        "migration-4",
    );
    assert_eq!(start_over.end, MigrationEnd::Completed);
    assert_eq!(direct.appended(), 4, "starting over finds the mail by its content");
}

/// A migration into a full mailbox stops at the destination and says so.
fn stopped_migration_scenario(world: &mut World, home: &Path) {
    let old = MiniServer::start(mailbox());
    let new = MiniServer::start(empty_mailbox());
    let source = plaintext_account_named(&world.engine, old.port(), "Margaret at home");
    let destination = plaintext_account_named(&world.engine, new.port(), "Margaret at work");
    new.refuse_appends("[OVERQUOTA] Quota exceeded");
    let form = migration_form(
        &source,
        &destination,
        MigrationRoute::ViaArchive {
            archive: ArchiveChoice::New {
                parent: home.display().to_string(),
                name: "Margaret".to_owned(),
            },
        },
    );
    let outcome = run(world, form, "migration-5");
    world.recorder.keep("migrationStopped", &outcome);
    assert_eq!(outcome.end, MigrationEnd::StoppedAtDestination);
    assert!(outcome.reason.is_some());
    assert_eq!(outcome.backup_job.unwrap().state, JobState::Completed);
    assert_eq!(outcome.restore_job.unwrap().state, JobState::NeedsAttention);
    assert_eq!(new.appended(), 0);
    assert_eq!(world.runner.running(), 0);

    // The same mailbox on both sides is refused before anything connects.
    let same = wait(transfer::run_migration(
        &world.engine,
        &world.runner,
        migration_form(&source, &source, MigrationRoute::Direct { start_over: false }),
        "migration-6",
        world.events.sink(),
        world.steps.sink(),
    ))
    .unwrap_err();
    assert_eq!(same.code, ErrorCode::InvalidRequest);
    let same = wait(transfer::plan_migration(
        &world.engine,
        migration_form(&source, &source, MigrationRoute::Direct { start_over: false }),
    ))
    .unwrap_err();
    assert_eq!(same.code, ErrorCode::InvalidRequest);
    assert!(world.steps.of("migration-6").is_empty());
}

#[test]
fn every_restore_and_migration_command_against_real_servers_with_a_canary_password() {
    let home = tempfile::tempdir().unwrap();
    // The spool of a direct migration is in the data folder, and its path
    // is in the jobs; under `home` it gets a fixed name in the fixtures.
    let data = home.path().join("MailSave data");
    std::fs::create_dir(&data).unwrap();
    let mut world = World {
        engine: Engine::new(data.clone(), Arc::new(SessionCredentialStore::new()), fixed_clock()),
        runner: Runner::new(),
        events: Events::default(),
        steps: Steps::default(),
        recorder: Recorder::default(),
    };

    restore_scenario(&mut world, home.path());
    full_destination_scenario(&mut world, home.path());
    migration_scenario(&mut world, home.path());
    stopped_migration_scenario(&mut world, home.path());

    let mut texts = world.recorder.everything.clone();
    texts.extend(world.events.json());
    texts.extend(world.steps.json());
    assert_canary_nowhere(&texts, &[home.path()]);

    let fixtures = normalise(&world.recorder.samples, home.path(), &world.recorder.ports);
    assert!(!fixtures.contains(CANARY));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/src/test/fixtures/transfer.json");
    if std::env::var_os("MAILSAVE_WRITE_FIXTURES").is_some() {
        std::fs::write(&path, &fixtures).unwrap();
        return;
    }
    // Written and compared on Linux only, as the backup fixtures are.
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
        "ui/src/test/fixtures/transfer.json is out of date with the engine's output ({first_difference}). \
         Regenerate it with:\n  MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test transfer_commands"
    );
}

#[test]
fn bad_requests_are_refused_before_any_work() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        data.path().to_path_buf(),
        Arc::new(SessionCredentialStore::new()),
        fixed_clock(),
    );
    let runner = Runner::new();
    let events = Events::default();
    let steps = Steps::default();
    let account = plaintext_account_named(&engine, 1, "Ada at home");
    let other = plaintext_account_named(&engine, 2, "Ada at work");
    let direct = MigrationRoute::Direct { start_over: false };

    // Not an archive.
    let not_archive = wait(transfer::plan_restore(
        &engine,
        &runner,
        restore_form(home.path(), &account, mapping()),
    ))
    .unwrap_err();
    assert_eq!(not_archive.code, ErrorCode::ArchiveFailed);

    // A rule with an empty side, and an empty folder list.
    let half_rule = MappingForm {
        rules: vec![ExplicitMap {
            source: "INBOX".to_owned(),
            destination: "  ".to_owned(),
        }],
        ..mapping()
    };
    let mut form = migration_form(&account, &other, direct.clone());
    form.mapping = half_rule;
    let refused = wait(transfer::plan_migration(&engine, form)).unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    assert!(refused.message.contains("rule"), "{}", refused.message);
    let mut form = migration_form(&account, &other, direct.clone());
    form.folders = Some(vec![" ".to_owned()]);
    assert_eq!(
        wait(transfer::plan_migration(&engine, form)).unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    // IDs that are not IDs.
    assert_eq!(
        wait(transfer::plan_migration(
            &engine,
            migration_form("nobody", &other, direct.clone())
        ))
        .unwrap_err()
        .code,
        ErrorCode::InvalidRequest
    );
    let bad_operation = wait(transfer::run_migration(
        &engine,
        &runner,
        migration_form(&account, &other, direct),
        "not an id",
        events.sink(),
        steps.sink(),
    ))
    .unwrap_err();
    assert_eq!(bad_operation.code, ErrorCode::InvalidRequest);
    assert_eq!(
        wait(transfer::get_restore_report(&engine, "nothing")).unwrap_err().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        wait(transfer::start_restore(&engine, &runner, "no-such-plan", events.sink()))
            .unwrap_err()
            .code,
        ErrorCode::PlanExpired
    );
    assert!(events.all().is_empty() && steps.all().is_empty());
    assert!(wait(backup::list_jobs(&engine)).unwrap().is_empty());
}

#[test]
fn an_unreachable_server_is_a_planning_result_not_an_error() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        data.path().to_path_buf(),
        Arc::new(SessionCredentialStore::new()),
        fixed_clock(),
    );
    let runner = Runner::new();
    let events = Events::default();
    let old = MiniServer::start(mailbox());
    let source = plaintext_account_named(&engine, old.port(), "Ada at home");
    back_up(&engine, &runner, &source, home.path(), "Ada", &events);
    // Nothing listens on port 1.
    let gone = plaintext_account_named(&engine, 1, "Ada at work");

    let outcome = wait(transfer::plan_restore(
        &engine,
        &runner,
        restore_form(&home.path().join("Ada.mailarc"), &gone, mapping()),
    ))
    .unwrap();
    let RestorePlanOutcome::Failed { failure } = outcome else {
        panic!("a destination that cannot be reached is a result")
    };
    assert!(!failure.message.is_empty() && !failure.remedy.is_empty());

    // The source of a migration, the same way.
    let outcome = wait(transfer::plan_migration(
        &engine,
        migration_form(&gone, &source, MigrationRoute::Direct { start_over: false }),
    ))
    .unwrap();
    let MigrationPlanOutcome::Failed { side, failure } = outcome else {
        panic!("a source that cannot be reached is a result")
    };
    assert_eq!(serde_json::to_value(side).unwrap(), "source");
    assert!(!failure.message.is_empty());

    // And running it ends as stopped at the source, with the reason.
    let outcome = wait(transfer::run_migration(
        &engine,
        &runner,
        migration_form(&gone, &source, MigrationRoute::Direct { start_over: false }),
        "migration-1",
        events.sink(),
        Steps::default().sink(),
    ))
    .unwrap();
    assert_eq!(outcome.end, MigrationEnd::StoppedAtSource);
    assert!(outcome.reason.is_some(), "{outcome:?}");
    assert_eq!(runner.running(), 0);
}

/// A restore is paused from the window after the message in hand and the
/// same job is continued later. Nothing is added twice.
///
/// The destination holds each message back for a while when it is read
/// again after being added, so the restore is in the middle of its first
/// message when the pause is asked for.
#[test]
fn a_restore_is_paused_after_the_message_in_hand_and_continued_without_adding_twice() {
    use mailsave_core::jobs::RequestedAction::Pause;
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        data.path().to_path_buf(),
        Arc::new(SessionCredentialStore::new()),
        fixed_clock(),
    );
    let runner = Runner::new();
    let events = Events::default();
    let old = MiniServer::start(mailbox());
    let new = MiniServer::start(empty_mailbox());
    let source = plaintext_account_named(&engine, old.port(), "Ada at home");
    let destination = plaintext_account_named(&engine, new.port(), "Ada at work");
    back_up(&engine, &runner, &source, home.path(), "Ada", &events);
    new.delay_per_body(Duration::from_millis(2500));

    let RestorePlanOutcome::Planned { plan, .. } = wait(transfer::plan_restore(
        &engine,
        &runner,
        restore_form(&home.path().join("Ada.mailarc"), &destination, mapping()),
    ))
    .unwrap() else {
        panic!("the restore could not be planned")
    };
    let job = wait(transfer::start_restore(&engine, &runner, &plan.plan_id, events.sink())).unwrap();
    // The first message was added and is being read again.
    let start = std::time::Instant::now();
    while new.appended() < 1 {
        assert!(start.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
    let asked = wait(backup::request_stop(&engine, &runner, &job.id, Pause)).unwrap();
    assert!(!asked.immediate, "the running job stops at its next safe moment");
    let JobEvent::Finished(paused) = events.finished(&job.id) else {
        unreachable!()
    };
    assert_eq!(paused.job.state, JobState::Paused);
    assert!(paused.job.resumable);
    let added = new.appended();
    assert!((1..4).contains(&added), "paused part of the way: {added} of 4");

    new.delay_per_body(Duration::ZERO);
    let resumed = wait(backup::resume(&engine, &runner, &job.id, events.sink())).unwrap();
    assert_eq!(resumed.id, job.id);
    let done = events.until("the continued restore finished", |event| {
        matches!(event, JobEvent::Finished(finished)
            if finished.job.id == job.id && finished.revision > paused.revision)
    });
    let JobEvent::Finished(done) = done else { unreachable!() };
    assert_eq!(done.job.state, JobState::Completed);
    assert_eq!(new.appended(), 4, "every message exactly once");
    let report = wait(transfer::get_restore_report(&engine, &job.id)).unwrap();
    assert_eq!(report.totals.added, 4);
    assert!(new.commands_outside_the_destination_rule().is_empty());
}
