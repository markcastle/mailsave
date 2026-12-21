//! Direct migration: from one account to another through a bounded spool,
//! with no archive kept (journey 4.4, specification 9.7, acceptance test
//! A31).
//!
//! Both accounts are the in-memory ones of `common/memory_source.rs`; the
//! application database and the spool are real files in a temporary
//! directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/memory_source.rs"]
mod memory_source;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use common::StepClock;
use mailsave_core::accounts::{Account, AuthMode, NewAccount, SecretStorage};
use mailsave_core::archive::{ArchiveReader, FsArchiveReader, SpecialUse};
use mailsave_core::backup::{
    BackupLimits, BackupProgress, BackupRequest, BackupService, FolderSelection, JobEvents, NoEvents, Runtime,
    StopSignal,
};
use mailsave_core::ids::AccountId;
use mailsave_core::imap::ImapError;

use mailsave_core::jobs::{JobKind, JobRecord, JobState};
use mailsave_core::persistence::AppDatabase;
use mailsave_core::restore::{
    DirectEnd, DirectEvents, DirectOutcome, DirectParts, DirectRequest, DirectServices, DirectStep, NoRestoreEvents,
    RestoreCounts, RestoreEvents, RestoreJobRequest, RestorePolicies, RestoreService, migrate_direct, remove_spool,
    spool_path,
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

/// A message of exactly `size` bytes with a body nobody else has.
fn msg(text: &str, size: usize, flags: &[&str]) -> MemMessage {
    let mut bytes = format!("Subject: {text}\r\n\r\n{text} ").into_bytes();
    assert!(bytes.len() <= size, "{text} does not fit in {size}");
    bytes.resize(size, b'x');
    MemMessage::new(&bytes, flags)
}

/// Twelve messages of 100 bytes in three folders, one content twice.
fn source_mailbox() -> Mailbox {
    let inbox: Vec<MemMessage> = (0..6)
        .map(|n| msg(&format!("inbox {n}"), 100, if n % 2 == 0 { &["\\Seen"] } else { &[] }))
        .collect();
    let work: Vec<MemMessage> = (0..4)
        .map(|n| msg(&format!("work {n}"), 100, &["\\Flagged", "$Project"]))
        .collect();
    Mailbox {
        folders: vec![
            MemFolder::new("INBOX").with(inbox),
            MemFolder::new("Work").with(work),
            // The same bytes as the first INBOX message, and one of its own.
            MemFolder::new("Copies").with(vec![msg("inbox 0", 100, &[]), msg("copies 1", 100, &[])]),
        ],
        ..Mailbox::default()
    }
}

fn empty_destination() -> MemorySource {
    let destination = MemorySource::new(Mailbox {
        folders: vec![MemFolder::new("INBOX")],
        ..Mailbox::default()
    });
    destination.set_capabilities(&["IMAP4REV1", "UIDPLUS"]);
    destination
}

/// What an account holds, in a form two accounts can be compared by:
/// per folder, every message's bytes, flags and date, in UID order.
type Contents = BTreeMap<String, Vec<(Vec<u8>, Vec<String>, String)>>;

fn contents(account: &MemorySource) -> Contents {
    account.edit(|mailbox| {
        mailbox
            .folders
            .iter()
            .map(|folder| {
                let messages = folder
                    .messages
                    .values()
                    .map(|message| {
                        let mut flags = message.flags.clone();
                        flags.sort();
                        (message.bytes.clone(), flags, format!("{:?}", message.date))
                    })
                    .collect();
                (String::from_utf8_lossy(&folder.name).into_owned(), messages)
            })
            .collect()
    })
}

fn writes(account: &MemorySource) -> Vec<Call> {
    account
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::Create(_) | Call::Append(..) | Call::SetFlags(..)))
        .collect()
}

/// Records what a direct migration tells a front end.
#[derive(Default)]
struct Seen {
    steps: Vec<DirectStep>,
    backup_states: Vec<JobState>,
    restore_states: Vec<JobState>,
    most_stored_by_one_run: u64,
}

impl JobEvents for Seen {
    fn state(&mut self, job: &JobRecord) {
        assert_eq!(job.kind, JobKind::Backup);
        self.backup_states.push(job.state);
    }
    fn progress(&mut self, progress: &BackupProgress) {
        self.most_stored_by_one_run = self.most_stored_by_one_run.max(progress.bytes_stored);
    }
}

impl RestoreEvents for Seen {
    fn state(&mut self, job: &JobRecord) {
        assert_eq!(job.kind, JobKind::Restore);
        self.restore_states.push(job.state);
    }
}

impl DirectEvents for Seen {
    fn step(&mut self, step: &DirectStep) {
        self.steps.push(*step);
    }
}

struct World {
    dir: tempfile::TempDir,
    database: AppDatabase,
    clock: StepClock,
    time: FakeTime,
    stop: StopSignal,
    source: MemorySource,
    destination: MemorySource,
    old: Account,
    new: Account,
    policies: RestorePolicies,
    spool_bytes: u64,
}

impl World {
    fn new(source: Mailbox) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let database = AppDatabase::open(&dir.path().join("data"), common::clock()).unwrap();
        Self {
            dir,
            database,
            clock: StepClock::new(),
            time: FakeTime::new(),
            stop: StopSignal::new(),
            source: MemorySource::new(source),
            destination: empty_destination(),
            old: account("Old", "old.example.test"),
            new: account("New", "new.example.test"),
            policies: RestorePolicies::default(),
            // Three messages of 100 bytes fill it.
            spool_bytes: 300,
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn spool(&self) -> PathBuf {
        spool_path(&self.data_dir(), self.old.id(), self.new.id())
    }

    /// Message files in the spool now.
    fn spooled(&self) -> usize {
        let objects = self.spool().join("objects");
        let Ok(shards) = std::fs::read_dir(objects) else {
            return 0;
        };
        shards
            .flat_map(|shard| std::fs::read_dir(shard.unwrap().path()).unwrap())
            .count()
    }

    /// Messages the spool's index knows.
    fn indexed(&self) -> u64 {
        let reader = FsArchiveReader::open(&self.spool()).unwrap();
        let account = reader.accounts().unwrap().remove(0);
        reader
            .folders(account.id())
            .unwrap()
            .iter()
            .map(|folder| reader.folder_totals(folder.id).unwrap().messages)
            .sum()
    }

    async fn migrate(&mut self) -> (DirectOutcome, Seen) {
        let data_dir = self.data_dir();
        let backups = BackupService::new(&self.database, &data_dir, &self.clock)
            .with_test_settings(common::clock, Duration::from_millis(50));
        let restores = RestoreService::new(&self.database, &data_dir, &self.clock);
        let transfers = self.database.transfers();
        let request = DirectRequest {
            spool_path: self.spool(),
            selection: FolderSelection::AllSelectable,
            limits: BackupLimits::default(),
            policies: self.policies.clone(),
            spool_bytes: self.spool_bytes,
        };
        let mut seen = Seen::default();
        let outcome = migrate_direct(
            DirectServices {
                backups: &backups,
                restores: &restores,
                transfers: &transfers,
            },
            &self.old,
            &self.new,
            &request,
            DirectParts {
                source: &mut self.source,
                destination: &mut self.destination,
                time: &mut self.time,
                stop: &self.stop,
            },
            &mut seen,
        )
        .await
        .unwrap();
        (outcome, seen)
    }
}

/// The same mailbox migrated through an archive that is kept: the totals
/// of the restore and what the destination holds afterwards.
async fn migrate_via_archive(source: Mailbox, policies: RestorePolicies) -> (RestoreCounts, Contents) {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let database = AppDatabase::open(&data_dir, common::clock()).unwrap();
    let clock = StepClock::new();
    let (mut time, stop) = (FakeTime::new(), StopSignal::new());
    let (old, new) = (account("Old", "old.example.test"), account("New", "new.example.test"));
    let archive_path = dir.path().join("Old.mailarc");
    let mut source = MemorySource::new(source);
    let mut destination = empty_destination();
    let backups =
        BackupService::new(&database, &data_dir, &clock).with_test_settings(common::clock, Duration::from_millis(50));
    let backed_up = backups
        .backup(
            &old,
            &BackupRequest {
                archive_path: archive_path.clone(),
                selection: FolderSelection::AllSelectable,
                limits: BackupLimits::default(),
            },
            Runtime {
                connector: &mut source,
                time: &mut time,
                stop: &stop,
            },
            &mut NoEvents,
        )
        .await
        .unwrap();
    assert_eq!(backed_up.job.state, JobState::Completed, "{:?}", backed_up.job);
    let restored = RestoreService::new(&database, &data_dir, &clock)
        .restore(
            &new,
            &RestoreJobRequest {
                archive_path,
                archived_account: Some(old.id().to_string()),
                policies,
                max_message_bytes: BackupLimits::default().effective_max_message_bytes(),
            },
            Runtime {
                connector: &mut destination,
                time: &mut time,
                stop: &stop,
            },
            &mut NoRestoreEvents,
        )
        .await
        .unwrap();
    assert_eq!(restored.job.state, JobState::Completed, "{:?}", restored.job);
    (restored.report.unwrap().totals, contents(&destination))
}

#[tokio::test]
async fn a31_a_direct_migration_and_one_via_archive_give_the_same_destination() {
    let policies = RestorePolicies {
        sync_flags: true,
        ..RestorePolicies::default()
    };
    let (via_archive, expected) = migrate_via_archive(source_mailbox(), policies.clone()).await;

    let mut world = World::new(source_mailbox());
    world.policies = policies;
    let before = contents(&world.source);
    let (outcome, seen) = world.migrate().await;

    assert_eq!(outcome.end, DirectEnd::Finished, "{:?}", outcome.delivered);
    // MG-2: the same destination, message for message, flag for flag.
    assert_eq!(contents(&world.destination), expected);
    // ... and totals that say the same thing.
    assert_eq!(outcome.delivered, via_archive, "{:?}", outcome.delivered);
    assert_eq!((outcome.delivered.added, outcome.delivered.verified_exact), (12, 12));
    assert_eq!(outcome.delivered.failed + outcome.delivered.unresolved, 0);

    // It went a spoolful at a time: twelve messages of 100 bytes through
    // a spool of 300 bytes take four rounds of fetching, and no run ever
    // stored more than the spool holds.
    assert_eq!(outcome.rounds, 4, "{:?}", seen.steps);
    assert!(seen.most_stored_by_one_run <= 300, "{}", seen.most_stored_by_one_run);
    assert_eq!((outcome.fetched.messages, outcome.fetched.bytes), (12, 1200));
    assert_eq!(outcome.fetched.failed, 0);
    let fetching: Vec<u32> = seen
        .steps
        .iter()
        .filter_map(|step| match step {
            DirectStep::Fetching { round, budget_bytes } => {
                assert_eq!(*budget_bytes, 300);
                Some(*round)
            }
            _ => None,
        })
        .collect();
    assert_eq!(fetching, [1, 2, 3, 4]);
    assert!(!seen.steps.contains(&DirectStep::DeliveringLeftover));

    // SP-2: every delivered message file is gone, and no archive is left
    // for the person to mistake for a backup. The index remembers what
    // was moved.
    assert_eq!(world.spooled(), 0);
    // One content is at the source twice. Its file was removed after the
    // first copy was delivered and written again when the second copy
    // was fetched, in a later round: twelve files in all.
    assert_eq!((outcome.removed.messages, outcome.removed.bytes), (12, 1200));
    assert_eq!(outcome.kept.messages, 0);
    assert_eq!(world.indexed(), 12);

    // The source was only read, and no run sent a command it may not.
    assert!(outcome.violations.is_empty(), "{:?}", outcome.violations);
    assert_eq!(contents(&world.source), before);
    assert!(writes(&world.source).is_empty(), "{:?}", writes(&world.source));

    // Every job it ran is an ordinary job with its own record.
    assert_eq!(outcome.jobs.len(), 8, "four fetches and four deliveries");
    assert_eq!(seen.backup_states.last(), Some(&JobState::Completed));
    assert!(
        seen.backup_states.contains(&JobState::Paused),
        "a full spool pauses the fetch"
    );
    assert_eq!(seen.restore_states.last(), Some(&JobState::Completed));
}

#[tokio::test]
async fn a_rerun_fetches_and_adds_only_what_is_new_and_syncs_flags() {
    let mut world = World::new(source_mailbox());
    world.policies.sync_flags = true;
    let (first, _) = world.migrate().await;
    assert_eq!(first.end, DirectEnd::Finished);
    assert_eq!(first.delivered.added, 12);

    // Later: two new messages arrive at the source and one is read there.
    world.source.edit(|mailbox| {
        mailbox.folder("INBOX").add(msg("new 1", 100, &[]));
        mailbox.folder("Work").add(msg("new 2", 100, &[]));
        mailbox.folder("INBOX").messages.get_mut(&2).unwrap().flags = vec!["\\Seen".into()];
    });
    world.source.clear_calls();
    world.destination.clear_calls();
    let (second, seen) = world.migrate().await;

    assert_eq!(second.end, DirectEnd::Finished, "{:?}", second.delivered);
    assert_eq!(second.rounds, 1, "{:?}", seen.steps);
    assert_eq!(world.source.bodies_fetched().len(), 2, "only the new mail is fetched");
    assert_eq!((second.fetched.messages, second.delivered.added), (2, 2));
    assert_eq!(second.delivered.already_restored, 12);
    assert_eq!(second.delivered.flags_updated, 1, "{:?}", second.delivered);
    let appends = world
        .destination
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::Append(..)))
        .count();
    assert_eq!(appends, 2);
    assert_eq!(world.spooled(), 0);

    // The destination now holds what the source holds, folder for folder.
    let (source, destination) = (contents(&world.source), contents(&world.destination));
    assert_eq!(destination, source);

    // A third run finds nothing to do and says so.
    world.source.clear_calls();
    world.destination.clear_calls();
    let (third, _) = world.migrate().await;
    assert_eq!(third.end, DirectEnd::Finished);
    assert_eq!((third.fetched.messages, third.delivered.added), (0, 0));
    assert_eq!(third.delivered.already_restored, 14);
    assert!(world.source.bodies_fetched().is_empty());
    assert!(writes(&world.destination).is_empty());
}

#[tokio::test]
async fn a_full_destination_stops_the_migration_and_what_was_fetched_goes_first_next_time() {
    let mut world = World::new(source_mailbox());
    // Room for seven of the twelve messages.
    world.destination.edit(|mailbox| mailbox.quota_bytes = Some(700));
    let (first, _) = world.migrate().await;

    // A full mailbox ends the delivery, and no further round is fetched
    // on top of what could not be delivered.
    assert_eq!(first.end, DirectEnd::DestinationStopped, "{:?}", first.delivered);
    assert_eq!(first.rounds, 3);
    assert_eq!(first.delivered.added, 7, "{:?}", first.delivered);
    let stopped = &first.last_delivery.as_ref().unwrap().job;
    assert_eq!(stopped.state, JobState::NeedsAttention);
    assert_eq!(stopped.error_code.as_deref(), Some("destination_over_quota"));
    // SP-2: nine were fetched, seven are delivered, and the files of the
    // two that are not are kept.
    assert_eq!(first.fetched.messages, 9);
    assert_eq!(world.spooled(), 2);
    assert_eq!(first.kept.messages, 2);
    let delivered: usize = contents(&world.destination).values().map(Vec::len).sum();
    assert_eq!(delivered, 7);

    // The mailbox gets more room. The next run delivers what is left
    // before it fetches anything, and fetches nothing twice.
    world.destination.edit(|mailbox| mailbox.quota_bytes = None);
    world.source.clear_calls();
    let (second, seen) = world.migrate().await;
    assert_eq!(second.end, DirectEnd::Finished, "{:?}", second.delivered);
    assert_eq!(seen.steps.first(), Some(&DirectStep::DeliveringLeftover));
    assert_eq!(world.source.bodies_fetched().len(), 3, "only what was never fetched");
    assert_eq!(second.delivered.added, 5);
    assert_eq!(second.delivered.failed, 0);
    assert_eq!(second.delivered.already_restored, 7);
    assert_eq!(world.spooled(), 0);
    assert_eq!(contents(&world.destination), contents(&world.source));
}

#[tokio::test]
async fn mail_for_a_folder_the_destination_will_not_make_keeps_its_files_until_it_is_delivered() {
    let mut world = World::new(source_mailbox());
    // The new server refuses to create "Work".
    world.destination.set_hook(|call, _| match call {
        Call::Create(folder) if folder == b"Work" => Reply::Fail(ImapError::CommandRefused {
            verb: "CREATE",
            text: "[NOPERM] no".into(),
        }),
        _ => Reply::Proceed,
    });
    let (first, _) = world.migrate().await;

    // One folder failing does not stop the others (LG-2), and the result
    // says it had warnings.
    assert_eq!(first.end, DirectEnd::Finished, "{:?}", first.delivered);
    assert_eq!(first.delivered.added, 8, "{:?}", first.delivered);
    let last = first.last_delivery.as_ref().unwrap();
    assert_eq!(last.job.state, JobState::CompletedWithWarnings);
    let work = last
        .report
        .as_ref()
        .unwrap()
        .folders
        .iter()
        .find(|folder| folder.source_display_name == "Work");
    assert_eq!(work.unwrap().state, "failed");
    // SP-2: its four messages were never offered to the destination, so
    // their files are what is left. Nothing is removed on a guess.
    assert_eq!(world.spooled(), 4);
    assert_eq!((first.kept.messages, first.kept.bytes), (4, 400));

    // A rerun does not fetch them again, tries again, and reports again:
    // they are never dropped quietly.
    world.source.clear_calls();
    let (second, seen) = world.migrate().await;
    assert_eq!(second.end, DirectEnd::Finished);
    assert_eq!(seen.steps.first(), Some(&DirectStep::DeliveringLeftover));
    assert!(world.source.bodies_fetched().is_empty());
    // The fetch found nothing new, so what was just tried is not tried a
    // second time in the same run.
    assert_eq!(second.jobs.len(), 2, "one delivery of what waited, one fetch");
    assert_eq!(second.delivered.added, 0, "{:?}", second.delivered);
    assert_eq!(second.delivered.already_restored, 8);
    assert_eq!(
        second.last_delivery.as_ref().unwrap().job.state,
        JobState::CompletedWithWarnings
    );
    assert_eq!(world.spooled(), 4);

    // The new server lets the folder be made: the next run delivers them.
    world.destination.clear_hook();
    let (third, _) = world.migrate().await;
    assert_eq!(
        (third.delivered.added, third.delivered.failed),
        (4, 0),
        "{:?}",
        third.delivered
    );
    assert_eq!(world.spooled(), 0);
    assert_eq!(contents(&world.destination), contents(&world.source));
}

#[tokio::test]
async fn a_pause_stops_between_messages_and_the_next_run_carries_on() {
    let mut world = World::new(source_mailbox());
    // The person presses Pause while the fifth message is being fetched:
    // that is in the second round.
    let stop = world.stop.clone();
    let mut bodies = 0;
    world.source.set_hook(move |call, _| {
        if matches!(call, Call::Body(_)) {
            bodies += 1;
            if bodies == 5 {
                stop.request_pause();
            }
        }
        Reply::Proceed
    });
    let (first, seen) = world.migrate().await;
    assert_eq!(first.end, DirectEnd::SourceStopped, "{:?}", first.delivered);
    assert_eq!(first.rounds, 2);
    assert_eq!(first.last_fetch.as_ref().unwrap().job.state, JobState::Paused);
    // Round one was delivered; of round two, what was fetched waits.
    assert_eq!(first.delivered.added, 3);
    assert!(
        !seen.steps.contains(&DirectStep::Delivering { round: 2 }),
        "{:?}",
        seen.steps
    );
    let waiting = world.spooled();
    assert!((1..=2).contains(&waiting), "{waiting}");

    // The next run delivers that first and then goes on.
    world.source.clear_hook();
    world.stop = StopSignal::new();
    let (second, seen) = world.migrate().await;
    assert_eq!(second.end, DirectEnd::Finished, "{:?}", second.delivered);
    assert_eq!(seen.steps.first(), Some(&DirectStep::DeliveringLeftover));
    assert_eq!(first.delivered.added + second.delivered.added, 12);
    assert_eq!(
        first.fetched.messages + second.fetched.messages,
        12,
        "nothing was fetched twice"
    );
    assert_eq!(world.spooled(), 0);
    assert_eq!(contents(&world.destination), contents(&world.source));
}

#[tokio::test]
async fn a_destination_that_stops_leaves_the_fetched_mail_in_the_spool() {
    let mut world = World::new(source_mailbox());
    // The destination goes away at its fifth upload, for good.
    let mut appends = 0;
    world.destination.set_hook(move |call, _| {
        if matches!(call, Call::Append(..)) {
            appends += 1;
        }
        if appends >= 5 {
            return Reply::Fail(ImapError::ConnectionClosed { during: "APPEND" });
        }
        Reply::Proceed
    });
    let (first, _) = world.migrate().await;
    assert_eq!(first.end, DirectEnd::DestinationStopped, "{:?}", first.delivered);
    assert_eq!(
        first.rounds, 2,
        "no third round is fetched on top of an undelivered one"
    );
    let state = first.last_delivery.as_ref().unwrap().job.state;
    assert!(
        !matches!(state, JobState::Completed | JobState::CompletedWithWarnings),
        "{state:?}"
    );
    assert!(world.spooled() >= 2, "what was not delivered is kept");

    world.destination.clear_hook();
    let (second, _) = world.migrate().await;
    assert_eq!(second.end, DirectEnd::Finished, "{:?}", second.delivered);
    assert_eq!(world.spooled(), 0);
    // Whatever the lost upload came to, nothing is there twice.
    assert_eq!(contents(&world.destination), contents(&world.source));
}

#[tokio::test]
async fn mail_that_is_left_out_by_choice_is_removed_from_the_spool_without_being_delivered() {
    let mut mailbox = source_mailbox();
    let mut trash = MemFolder::new("Trash").with(vec![msg("binned", 100, &[])]);
    trash.role = Some(SpecialUse::Trash);
    mailbox.folders.push(trash);
    mailbox.folder("INBOX").add(msg("marked deleted", 100, &["\\Deleted"]));
    let mut world = World::new(mailbox);
    let (outcome, _) = world.migrate().await;

    assert_eq!(outcome.end, DirectEnd::Finished, "{:?}", outcome.delivered);
    assert_eq!(outcome.delivered.added, 12);
    assert_eq!(outcome.delivered.skipped_deleted, 1);
    let destination = contents(&world.destination);
    assert!(!destination.contains_key("Trash"), "{:?}", destination.keys());
    assert_eq!(destination["INBOX"].len(), 6);
    // Neither is owed to the destination, so neither keeps its file.
    assert_eq!(world.spooled(), 0);
    assert_eq!(outcome.kept.messages, 0);
}

#[tokio::test]
async fn a_message_deleted_at_the_destination_later_is_reported_and_not_silently_skipped() {
    let mut world = World::new(source_mailbox());
    let (first, _) = world.migrate().await;
    assert_eq!(first.end, DirectEnd::Finished);

    // Somebody deletes one migrated message at the destination.
    world.destination.edit(|mailbox| {
        mailbox.folder("Work").messages.remove(&1).unwrap();
    });
    let (second, _) = world.migrate().await;
    // The spool no longer has its bytes, and the run says so: one failed.
    assert_eq!(second.end, DirectEnd::Finished, "{:?}", second.delivered);
    assert_eq!(second.delivered.added, 0);
    assert_eq!(second.delivered.failed, 1, "{:?}", second.delivered);
    let report = second.last_delivery.unwrap().report.unwrap();
    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    assert_eq!(report.failures[0].code, "archive_object_unreadable");

    // The way out is to start over: the spool is forgotten, everything is
    // fetched again, what is at the destination is found by its content,
    // and only the missing message is added.
    assert!(remove_spool(&world.data_dir(), world.old.id(), world.new.id()).unwrap());
    assert!(
        !remove_spool(&world.data_dir(), world.old.id(), world.new.id()).unwrap(),
        "nothing left to forget"
    );
    world.destination.clear_calls();
    let (third, _) = world.migrate().await;
    assert_eq!(third.end, DirectEnd::Finished, "{:?}", third.delivered);
    assert_eq!(
        (third.delivered.added, third.delivered.failed),
        (1, 0),
        "{:?}",
        third.delivered
    );
    assert_eq!(third.delivered.matched_existing, 11);
    assert_eq!(contents(&world.destination).values().map(Vec::len).sum::<usize>(), 12);
    assert_eq!(world.spooled(), 0);
    assert!(third.violations.is_empty());
}
