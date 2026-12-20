//! The backup engine against an in-memory account: planning, the copying
//! loop, reruns, failures of single messages, lost connections,
//! throttling, stop requests and the rules that end a run.
//!
//! The "server" here is `common/memory_source.rs`: the engine's own
//! boundaries implemented in memory, with a hook that can fail or change
//! anything at any call. The archive is the real one, in a temporary
//! directory, so everything asserted about what was stored is asserted
//! against real files and a real index.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/memory_source.rs"]
mod memory_source;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::StepClock;
use mailsave_core::accounts::{Account, AuthMode, NewAccount, SecretStorage};
use mailsave_core::archive::{
    ArchiveReader, DateOrigin, FsArchiveReader, FsArchiveWriter, MessageRecord, RunStatus, ScanStatus, SourcePresence,
};
use mailsave_core::backup::{
    BackupError, BackupLimits, BackupOptions, BackupPlan, BackupProgress, BackupReport, ConnectProblem, FailureClass,
    FolderReport, FolderSelection, NoObserver, PlanRequest, RunEnd, RunObserver, RunParts, RunPhase, StopSignal,
    plan_backup, run_backup,
};
use mailsave_core::clock::Clock;
use mailsave_core::ids::{AccountId, JobId, ObjectHash, RunId};
use mailsave_core::imap::{ImapError, MessageProblem, ServerDate};
use mailsave_core::security::{PlaintextAcknowledgement, SecurityProfile};
use memory_source::{Call, FakeTime, Mailbox, MemFolder, MemMessage, MemorySource, Reply, uid};

fn account_with(security: SecurityProfile) -> Account {
    Account::new(NewAccount {
        id: AccountId::parse("11111111-2222-4333-8444-555555555555").unwrap(),
        display_name: "Anna".into(),
        email_label: None,
        host: "mail.example.test".into(),
        port: None,
        security,
        username: "anna".into(),
        auth: AuthMode::Password,
        secret: SecretStorage::SessionOnly,
    })
    .unwrap()
}

fn msg(text: &str) -> MemMessage {
    MemMessage::new(
        format!("Message-ID: <{text}@example.test>\r\nSubject: {text}\r\n\r\n{text} body\r\n").as_bytes(),
        &[],
    )
}

fn seen(text: &str) -> MemMessage {
    let mut message = msg(text);
    message.flags = vec!["\\Seen".into()];
    message
}

/// A small account: an inbox with three messages (one read, one flagged
/// with a keyword), a nested folder, an empty folder, a parent that only
/// groups, and the same bytes in two folders and twice in one.
fn small_mailbox() -> Mailbox {
    let mut flagged = msg("two");
    flagged.flags = vec!["\\Flagged".into(), "$Label1".into()];
    let duplicate = msg("dup");
    let mut parent = MemFolder::new("Projects");
    parent.selectable = false;
    Mailbox {
        folders: vec![
            MemFolder::new("INBOX").with(vec![seen("one"), flagged, msg("three"), duplicate.clone()]),
            parent,
            MemFolder::new("Projects/2026").with(vec![duplicate.clone(), duplicate]),
            MemFolder::new("Empty"),
        ],
        ignores_peek: false,
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    archive_path: PathBuf,
    source: MemorySource,
    time: FakeTime,
    account: Account,
    clock: StepClock,
    stop: StopSignal,
    options: BackupOptions,
    limits: BackupLimits,
    selection: FolderSelection,
}

impl Harness {
    fn new(mailbox: Mailbox) -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            archive_path: dir.path().join("Anna.mailarc"),
            _dir: dir,
            source: MemorySource::new(mailbox),
            time: FakeTime::new(),
            account: account_with(SecurityProfile::default()),
            clock: StepClock::new(),
            stop: StopSignal::new(),
            options: BackupOptions::default(),
            limits: BackupLimits::default(),
            selection: FolderSelection::AllSelectable,
        }
    }

    async fn try_plan(&mut self) -> Result<BackupPlan, BackupError> {
        let existing = self
            .archive_path
            .exists()
            .then(|| FsArchiveReader::open(&self.archive_path).unwrap());
        let request = PlanRequest {
            account: &self.account,
            archive_path: &self.archive_path,
            selection: self.selection.clone(),
            limits: self.limits,
        };
        let planned = plan_backup(
            &mut self.source,
            &mut self.time,
            &self.clock,
            &self.stop,
            &self.options,
            &request,
            existing.as_ref().map(|reader| reader as &dyn ArchiveReader),
        )
        .await?;
        assert!(planned.commands.read_only);
        Ok(planned.plan)
    }

    async fn plan(&mut self) -> BackupPlan {
        self.try_plan().await.unwrap()
    }

    async fn run_observed<O: RunObserver>(&mut self, plan: &BackupPlan, observer: &mut O) -> (RunEnd, BackupReport) {
        let archive = if self.archive_path.exists() {
            FsArchiveWriter::open(&self.archive_path, common::clock()).unwrap()
        } else {
            FsArchiveWriter::create(&self.archive_path, common::clock()).unwrap()
        };
        let done = run_backup(
            RunParts {
                connector: &mut self.source,
                time: &mut self.time,
                clock: &self.clock,
                stop: &self.stop,
                observer,
                options: self.options,
            },
            JobId::new_random(),
            &self.account,
            plan,
            archive,
        )
        .await;
        done.archive.expect("the archive comes back").close().unwrap();
        (done.end, done.report)
    }

    async fn run(&mut self, plan: &BackupPlan) -> (RunEnd, BackupReport) {
        self.run_observed(plan, &mut NoObserver).await
    }

    /// Plan, then run: what `mailsave backup` does.
    async fn backup(&mut self) -> (RunEnd, BackupReport) {
        let plan = self.plan().await;
        self.run(&plan).await
    }

    fn reader(&self) -> FsArchiveReader {
        FsArchiveReader::open(&self.archive_path).unwrap()
    }

    /// Every archived occurrence of a folder.
    fn archived(&self, folder: &str) -> Vec<MessageRecord> {
        let reader = self.reader();
        let account = reader.accounts().unwrap().remove(0);
        let folder = reader
            .folders(account.id())
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.display_name == folder)
            .unwrap_or_else(|| panic!("no archived folder {folder}"));
        reader.messages(folder.id, None, 100_000).unwrap()
    }

    fn assert_archive_verifies(&self) {
        let report = self.reader().verify(&mut |_| {}).unwrap();
        assert!(report.is_clean(), "{report:?}");
        assert!(report.orphans.is_empty(), "{report:?}");
    }
}

fn folder<'r>(report: &'r BackupReport, name: &str) -> &'r FolderReport {
    report
        .folders
        .iter()
        .find(|folder| folder.display_name == name)
        .unwrap_or_else(|| panic!("no folder {name} in the report"))
}

fn closed(during: &'static str) -> ImapError {
    ImapError::ConnectionClosed { during }
}

#[tokio::test]
async fn a_first_backup_stores_every_occurrence_exactly_and_reports_it() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    assert!(!h.archive_path.exists(), "planning creates nothing");
    assert_eq!(plan.estimate.messages_to_fetch, 6);
    assert_eq!(plan.estimate.messages_on_server, 6);
    assert!(plan.estimate.is_estimate);
    assert_eq!(plan.folders.len(), 3);
    assert_eq!(plan.skipped_folders.len(), 1);
    assert_eq!(plan.skipped_folders[0].reason, "not_selectable");

    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:?}");
    assert_eq!(report.outcome, "completed");
    assert_eq!(report.totals.discovered, 6);
    assert_eq!(report.totals.stored, 6);
    assert_eq!(report.totals.failed, 0);
    assert!(report.failures.is_empty() && report.vanished.is_empty());
    assert!(report.archive_complete);
    assert!(report.commands.read_only);
    assert!(report.error.is_none());
    let verification = report.verification.as_ref().unwrap();
    assert_eq!(
        (verification.level.as_str(), verification.scope.as_str()),
        ("exact", "this_run")
    );
    assert_eq!((verification.messages_checked, verification.messages_intact), (6, 6));
    assert!(verification.inventory_complete);

    // Bytes, flags, dates and multiplicity, read back from the archive.
    let inbox = h.archived("INBOX");
    assert_eq!(inbox.len(), 4);
    let expected = h.source.edit(|mailbox| mailbox.folder("INBOX").messages.clone());
    let reader = h.reader();
    for record in &inbox {
        let source = &expected[&record.source.uid.get()];
        assert_eq!(reader.read_object(&record.object_hash, 1 << 20).unwrap(), source.bytes);
        assert_eq!(record.object_hash, ObjectHash::of(&source.bytes));
        assert_eq!(record.flags.to_vec(), {
            let mut flags = source.flags.clone();
            flags.sort();
            flags
        });
        assert_eq!(record.internal_date.origin, DateOrigin::Server);
        assert_eq!(ServerDate::Valid(record.internal_date.at), source.date);
        assert_eq!(record.source_presence, SourcePresence::Present);
        assert!(record.message_id_hint.as_deref().unwrap().starts_with('<'));
    }
    // The same bytes twice in one folder and once in another: three
    // occurrences, one object.
    let nested = h.archived("Projects/2026");
    assert_eq!(nested.len(), 2);
    assert_eq!(nested[0].object_hash, nested[1].object_hash);
    assert_ne!(nested[0].local_uid, nested[1].local_uid);
    assert_eq!(inbox[3].object_hash, nested[0].object_hash);
    assert_eq!(
        reader.object_totals().unwrap().0,
        4,
        "six occurrences, four distinct messages"
    );
    assert!(h.archived("Empty").is_empty());
    assert_eq!(folder(&report, "Empty").state, "completed");
    // The run is recorded as complete, with its security profile.
    let run = reader.runs().unwrap().remove(0);
    assert_eq!(run.status, RunStatus::Completed);
    assert!(run.inventory_complete);
    assert_eq!(run.counts.messages_stored, 6);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_rerun_without_changes_fetches_no_message_and_stores_nothing() {
    let mut h = Harness::new(small_mailbox());
    h.backup().await;
    h.source.clear_calls();
    let objects_before = h.reader().object_totals().unwrap();

    let plan = h.plan().await;
    assert_eq!(plan.estimate.messages_to_fetch, 0);
    assert_eq!(plan.estimate.messages_already_archived, 6);
    assert!(plan.archive_exists);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 0);
    assert_eq!(report.totals.already_present, 6);
    assert_eq!(report.totals.flags_updated, 0);
    assert!(h.source.bodies_fetched().is_empty(), "no message is fetched twice");
    assert_eq!(h.reader().object_totals().unwrap(), objects_before);
    assert_eq!(h.reader().runs().unwrap().len(), 2);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_rerun_records_only_what_changed_and_removes_nothing() {
    let mut h = Harness::new(small_mailbox());
    h.backup().await;
    let deleted_bytes = h.source.edit(|mailbox| {
        let inbox = mailbox.folder("INBOX");
        inbox.add(msg("new arrival"));
        // Read and flagged since the last run.
        inbox.messages.get_mut(&3).unwrap().flags = vec!["\\Seen".into(), "\\Flagged".into()];
        // `\Recent` belongs to the session, not the message: no change.
        inbox.messages.get_mut(&1).unwrap().flags.push("\\Recent".into());
        inbox.messages.remove(&2).unwrap().bytes
    });
    h.source.clear_calls();

    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed, "{report:?}");
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.counts.stored, 1);
    assert_eq!(inbox.counts.flags_updated, 1);
    assert_eq!(inbox.counts.already_present, 3);
    assert_eq!(inbox.archived_but_gone_from_server, Some(1));
    assert_eq!(h.source.bodies_fetched(), [5], "only the new message is fetched");

    let archived = h.archived("INBOX");
    assert_eq!(archived.len(), 5, "nothing archived is removed (RR-3)");
    let by_uid = |n: u32| archived.iter().find(|record| record.source.uid.get() == n).unwrap();
    assert_eq!(by_uid(2).source_presence, SourcePresence::Absent);
    assert_eq!(
        h.reader().read_object(&by_uid(2).object_hash, 1 << 20).unwrap(),
        deleted_bytes,
        "the deleted message's bytes are still there"
    );
    assert_eq!(by_uid(3).flags.to_vec(), ["\\Flagged", "\\Seen"]);
    assert_eq!(
        by_uid(1).flags.to_vec(),
        ["\\Seen"],
        "a flag change that is only \\Recent is not recorded"
    );
    assert_eq!(by_uid(5).source_presence, SourcePresence::Present);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn mail_that_arrives_after_the_plan_belongs_to_the_next_run() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.edit(|mailbox| mailbox.folder("INBOX").add(msg("late")));
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "a later arrival is not a warning");
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.arrived_after_plan, 1);
    assert_eq!(inbox.counts.skipped, 1);
    assert_eq!(inbox.counts.stored, 4);
    assert_eq!(inbox.counts.discovered, 5);
    assert!(!h.source.bodies_fetched().contains(&5));

    let (_, next) = h.backup().await;
    assert_eq!(folder(&next, "INBOX").counts.stored, 1);
    assert_eq!(h.archived("INBOX").len(), 5);
}

#[tokio::test]
async fn messages_that_vanish_after_the_plan_are_reported_and_are_not_errors() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    // One is deleted before the folder is listed again...
    h.source.edit(|mailbox| mailbox.folder("INBOX").messages.remove(&1));
    // ...and one between the listing and its fetch.
    h.source.set_hook(|call, mailbox| {
        if *call == Call::Body(3) {
            mailbox.folder("INBOX").messages.remove(&3);
        }
        Reply::Proceed
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.counts.vanished, 2);
    assert_eq!(inbox.counts.failed, 0);
    assert_eq!(inbox.counts.stored, 2);
    assert_eq!(inbox.state, "completed");
    let mut gone: Vec<u32> = report.vanished.iter().map(|note| note.uid).collect();
    gone.sort_unstable();
    assert_eq!(gone, [1, 3]);
    assert!(report.vanished.iter().all(|note| note.code == "source_vanished"));
    assert!(report.failures.is_empty());
    assert!(report.archive_complete, "the folder was still read in full");
    h.assert_archive_verifies();
}

#[tokio::test]
async fn one_bad_message_fails_alone_with_its_reason_and_the_job_continues() {
    let mut mailbox = small_mailbox();
    let mut huge = msg("huge");
    huge.bytes = vec![b'x'; 5000];
    mailbox.folder("INBOX").add(huge);
    mailbox.folder("INBOX").add(msg("refused"));
    mailbox.folder("INBOX").add(msg("nil"));
    mailbox.folder("INBOX").add(msg("garbled"));
    mailbox.folder("INBOX").add(msg("silent"));
    mailbox.folder("INBOX").add(msg("fine"));
    let mut h = Harness::new(mailbox);
    h.limits.max_message_bytes = 1000;
    h.source.set_max_message_bytes(1000);
    h.source.set_hook(|call, _| match call {
        Call::Body(6) => Reply::Fail(ImapError::MessageRefused {
            uid: uid(6),
            text: "internal error".into(),
        }),
        Call::Body(7) => Reply::Fail(ImapError::MessageUnavailable {
            uid: uid(7),
            problem: MessageProblem::BodyNil,
        }),
        Call::Body(8) => Reply::Fail(ImapError::MessageUnavailable {
            uid: uid(8),
            problem: MessageProblem::Unreadable,
        }),
        // Listed, described, but never handed over.
        Call::Body(9) => Reply::Fail(ImapError::MessageUnavailable {
            uid: uid(9),
            problem: MessageProblem::NotReturned,
        }),
        _ => Reply::Proceed,
    });
    let plan = h.plan().await;
    assert_eq!(plan.estimate.messages_over_limit, 1);
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.code == "messages_over_limit")
    );

    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.counts.failed, 5);
    assert_eq!(
        inbox.counts.stored, 5,
        "the good messages around the bad ones are stored"
    );
    assert_eq!(inbox.state, "completed");
    let code = |n: u32| report.failures.iter().find(|note| note.uid == n).unwrap();
    assert_eq!(code(5).code, "too_large");
    assert_eq!(
        code(5).announced_bytes,
        Some(5000),
        "an oversized message fails with its size"
    );
    assert!(code(5).reason.contains("5000 bytes") && code(5).reason.contains("limit of 1000"));
    assert_eq!(code(6).code, "server_refused");
    assert!(code(6).reason.contains("internal error"));
    assert_eq!(code(7).code, "body_missing");
    assert_eq!(code(8).code, "unreadable");
    assert_eq!(code(9).code, "not_returned");
    // The other folders were still backed up.
    assert_eq!(folder(&report, "Projects/2026").counts.stored, 2);
    // The archive agrees and says the run had warnings.
    let run = h.reader().runs().unwrap().remove(0);
    assert_eq!(run.status, RunStatus::CompletedWithWarnings);
    assert_eq!(run.counts.messages_failed, 5);
    assert!(run.inventory_complete);
    h.assert_archive_verifies();

    // Failed messages are tried again by the next run.
    h.source.clear_hook();
    h.source.set_max_message_bytes(1 << 20);
    h.limits.max_message_bytes = 1 << 20;
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 5);
}

#[tokio::test]
async fn a_connection_dropped_mid_fetch_is_replaced_and_the_message_is_fetched_again() {
    let mut h = Harness::new(small_mailbox());
    let dropped = Arc::new(Mutex::new(0u32));
    h.source.set_hook({
        let dropped = dropped.clone();
        move |call, _| {
            let mut dropped = dropped.lock().unwrap();
            if *call == Call::Body(2) && *dropped < 2 {
                *dropped += 1;
                return Reply::Fail(closed("FETCH"));
            }
            Reply::Proceed
        }
    });
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed, "{report:?}");
    assert_eq!(report.totals.stored, 6);
    // One connection for planning, one for the run, two replacements.
    assert_eq!(h.source.connections(), 4);
    assert_eq!(report.connection.connections, 3);
    assert_eq!(report.connection.retries, 2);
    // Backoff with (full, fixed) jitter: 1 s, then 2 s. Nothing really slept.
    assert_eq!(h.time.sleeps(), [Duration::from_secs(1), Duration::from_secs(2)]);
    // The folder was opened again after each reconnect and the message that
    // was cut off was fetched in full.
    assert_eq!(h.source.bodies_fetched()[..6], [1, 2, 2, 2, 3, 4]);
    let inbox = h.archived("INBOX");
    assert_eq!(inbox.len(), 4);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_message_that_kills_the_connection_every_time_fails_alone_and_the_job_continues() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.clear_calls();
    // Connecting works every time; fetching UID 3 drops the line every time.
    h.source.set_hook(|call, _| match call {
        Call::Body(3) => Reply::Fail(closed("FETCH")),
        _ => Reply::Proceed,
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings, "{report:?}");
    assert_eq!(
        h.time.sleeps(),
        [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)],
        "three retries, exponential backoff"
    );
    assert_eq!(h.source.bodies_fetched().iter().filter(|uid| **uid == 3).count(), 4);
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.state, "completed");
    assert_eq!(inbox.counts.failed, 1);
    assert_eq!(
        inbox.counts.stored, 3,
        "the messages after the bad one were still stored"
    );
    let failure = &report.failures[0];
    assert_eq!((failure.uid, failure.code.as_str()), (3, "connection_lost_each_time"));
    assert!(failure.reason.contains("tried 4 times"), "{}", failure.reason);
    assert_eq!(folder(&report, "Projects/2026").counts.stored, 2);
    assert!(report.archive_complete);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_any_more_ends_the_run_honestly_and_a_rerun_completes_it() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    // The line drops during the third message and the server is then gone.
    let down = Arc::new(Mutex::new(false));
    h.source.set_hook({
        let down = down.clone();
        move |call, _| {
            let mut down = down.lock().unwrap();
            match call {
                Call::Body(3) => {
                    *down = true;
                    Reply::Fail(closed("FETCH"))
                }
                Call::Connect if *down => Reply::Refuse(ConnectProblem {
                    class: FailureClass::Network,
                    code: "connection_refused".into(),
                    message: "The server refused the connection.".into(),
                    remedy: "Check that it is running.".into(),
                }),
                _ => Reply::Proceed,
            }
        }
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Failed);
    let error = report.error.as_ref().unwrap();
    assert_eq!(error.class, "network");
    assert!(error.message.contains("tried 4 times"), "{}", error.message);
    assert_eq!(
        h.time.sleeps(),
        [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)],
        "three retries, exponential backoff"
    );
    assert!(report.verification.is_none());
    assert!(!report.archive_complete);
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.state, "failed");
    assert_eq!(inbox.counts.stored, 2);
    assert_eq!(folder(&report, "Projects/2026").state, "not_reached");
    // The archive says the same: failed run, incomplete inventory, nothing
    // marked absent by the scan that did not finish.
    let reader = h.reader();
    let run = reader.runs().unwrap().remove(0);
    assert_eq!(run.status, RunStatus::Failed);
    assert!(!run.inventory_complete);
    assert_eq!(reader.run_folders(run.id).unwrap()[0].status, ScanStatus::Failed);
    assert!(
        h.archived("INBOX")
            .iter()
            .all(|record| record.source_presence == SourcePresence::Present)
    );
    h.assert_archive_verifies();

    h.source.clear_hook();
    h.source.clear_calls();
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 4);
    assert_eq!(report.totals.already_present, 2);
    assert_eq!(
        h.source.bodies_fetched().len(),
        4,
        "what was stored is not fetched again"
    );
    assert!(report.archive_complete);
}

#[tokio::test]
async fn a_refused_sign_in_needs_a_person_and_is_not_retried() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.clear_calls();
    h.source.set_hook(|call, _| match call {
        Call::Connect => Reply::Refuse(ConnectProblem {
            class: FailureClass::Auth,
            code: "authentication_failed".into(),
            message: "The mail server rejected the sign-in.".into(),
            remedy: "Check the password.".into(),
        }),
        _ => Reply::Proceed,
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::NeedsAttention);
    assert_eq!(report.error.as_ref().unwrap().class, "auth");
    assert_eq!(h.source.connections(), 1, "a wrong password is not tried again");
    assert!(h.time.sleeps().is_empty());
    assert_eq!(report.totals.stored, 0);
}

#[tokio::test]
async fn throttling_slows_the_pace_instead_of_failing_and_an_idle_session_gets_a_noop() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    let throttled = Arc::new(Mutex::new(0u32));
    h.source.clear_calls();
    h.source.set_hook({
        let throttled = throttled.clone();
        move |call, _| {
            let mut throttled = throttled.lock().unwrap();
            if *call == Call::Body(1) && *throttled < 3 {
                *throttled += 1;
                return Reply::Fail(ImapError::MessageRefused {
                    uid: uid(1),
                    text: "Request is throttled. Suggested Backoff Time: 1000 milliseconds".into(),
                });
            }
            Reply::Proceed
        }
    });
    // A session counts as idle after five seconds here, so the waits the
    // throttling causes are long enough to need a keepalive.
    h.options.keepalive_after = Duration::from_secs(4);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:?}");
    assert_eq!(report.totals.stored, 6);
    assert_eq!(report.totals.failed, 0, "a throttled message is not a failed message");
    assert_eq!(report.connection.throttled, 3);
    assert_eq!(report.connection.connections, 1, "throttling does not drop the session");
    let sleeps = h.time.sleeps();
    assert_eq!(
        &sleeps[..3],
        [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)],
        "the delay between commands doubles while the server complains"
    );
    assert!(sleeps.len() > 3, "the slower pace is kept for the commands that follow");
    assert!(report.connection.keepalives >= 1);
    assert!(h.source.calls().contains(&Call::Keepalive));
    assert!(report.commands.sent.iter().any(|entry| entry.command == "NOOP"));
}

#[tokio::test]
async fn a_server_that_marks_mail_read_despite_peek_stops_the_account_after_one_message() {
    let mut mailbox = small_mailbox();
    mailbox.ignores_peek = true;
    let mut h = Harness::new(mailbox);
    let plan = h.plan().await;
    h.source.clear_calls();
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::NeedsAttention);
    let error = report.error.as_ref().unwrap();
    assert_eq!(error.code, "server_ignores_peek");
    assert!(
        error.message.contains("INBOX") && error.message.contains("UID 2"),
        "{}",
        error.message
    );
    // UID 1 was already read, so it could not show the problem. UID 2 was
    // unread: it is the only message the server got to mark.
    assert_eq!(h.source.bodies_fetched(), [1, 2]);
    let marked = h.source.edit(|mailbox| {
        mailbox
            .folders
            .iter()
            .flat_map(|folder| folder.messages.values())
            .filter(|message| message.flags.iter().any(|flag| flag == "\\Seen"))
            .count()
    });
    assert_eq!(marked, 2, "one message was read before, one was marked; no more");
    // That message was stored, with the flags it had before the fetch.
    let archived = h.archived("INBOX");
    assert_eq!(archived.len(), 2);
    assert_eq!(archived[1].flags.to_vec(), ["$Label1", "\\Flagged"]);
    assert_eq!(folder(&report, "INBOX").state, "failed");
    assert_eq!(folder(&report, "Projects/2026").state, "not_reached");
    assert!(report.commands.read_only, "MailSave itself still only read");
    h.assert_archive_verifies();
}

#[tokio::test]
async fn the_read_state_check_passes_on_a_server_that_honours_peek() {
    let mut h = Harness::new(small_mailbox());
    let (_, report) = h.backup().await;
    assert_eq!(folder(&report, "INBOX").read_state_check, "passed");
    assert_eq!(folder(&report, "Projects/2026").read_state_check, "passed");
    assert_eq!(folder(&report, "Empty").read_state_check, "not_checked");
    // Nothing on the server changed: one message was read before, still one.
    let seen = h.source.edit(|mailbox| {
        mailbox
            .folders
            .iter()
            .flat_map(|folder| folder.messages.values())
            .filter(|message| message.flags.iter().any(|flag| flag == "\\Seen"))
            .count()
    });
    assert_eq!(seen, 1);
}

/// An observer that asks for a stop when a chosen folder is finished or a
/// number of progress snapshots has passed, and records what it is told.
#[derive(Default)]
struct Recorder {
    progress: Vec<BackupProgress>,
    folders: Vec<(usize, String)>,
    phases: Vec<RunPhase>,
    runs: Vec<RunId>,
    boundaries: usize,
    stop_at_boundary: Option<(usize, StopSignal, bool)>,
}

impl RunObserver for Recorder {
    fn progress(&mut self, progress: &BackupProgress) {
        self.progress.push(progress.clone());
    }
    fn folder_finished(&mut self, ordinal: usize, folder: &FolderReport) {
        self.folders.push((ordinal, folder.state.clone()));
    }
    fn archive_run(&mut self, run: RunId) {
        self.runs.push(run);
    }
    fn phase(&mut self, phase: RunPhase) {
        self.phases.push(phase);
    }
    fn at_boundary(&mut self) {
        self.boundaries += 1;
        if let Some((at, stop, cancel)) = &self.stop_at_boundary
            && self.boundaries == *at
        {
            if *cancel {
                stop.request_cancel();
            } else {
                stop.request_pause();
            }
        }
    }
}

#[tokio::test]
async fn a_pause_takes_effect_between_messages_and_a_later_run_continues() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.clear_calls();
    // Boundaries: before INBOX, then before each of its messages. The
    // fourth boundary is before the third message.
    let mut recorder = Recorder {
        stop_at_boundary: Some((4, h.stop.clone(), false)),
        ..Recorder::default()
    };
    let (end, report) = h.run_observed(&plan, &mut recorder).await;
    assert_eq!(end, RunEnd::Paused);
    assert_eq!(report.outcome, "paused");
    assert_eq!(
        h.source.bodies_fetched(),
        [1, 2],
        "no message is started after the pause"
    );
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.state, "stopped");
    assert_eq!(inbox.counts.stored, 2);
    assert_eq!(folder(&report, "Projects/2026").state, "not_reached");
    assert!(report.verification.is_none());
    assert!(!report.archive_complete, "an unfinished archive is labelled incomplete");
    assert_eq!(
        recorder.folders,
        [
            (0, "stopped".to_owned()),
            (1, "not_reached".to_owned()),
            (2, "not_reached".to_owned())
        ]
    );
    assert_eq!(recorder.phases, [RunPhase::Copying]);
    assert_eq!(recorder.runs.len(), 1);
    // The archive is consistent and says the run was stopped.
    let run = h.reader().runs().unwrap().remove(0);
    assert_eq!(run.status, RunStatus::Cancelled);
    assert!(!run.inventory_complete);
    h.assert_archive_verifies();

    // Continue: only the rest is fetched, nothing twice.
    h.stop = StopSignal::new();
    h.source.clear_calls();
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 4);
    assert_eq!(report.totals.already_present, 2);
    assert_eq!(h.archived("INBOX").len(), 4);
    assert!(report.archive_complete);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_cancel_stops_at_a_safe_boundary_and_keeps_what_was_copied() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    let mut recorder = Recorder {
        stop_at_boundary: Some((3, h.stop.clone(), true)),
        ..Recorder::default()
    };
    let (end, report) = h.run_observed(&plan, &mut recorder).await;
    assert_eq!(end, RunEnd::Cancelled);
    assert_eq!(report.totals.stored, 1);
    assert_eq!(
        h.archived("INBOX").len(),
        1,
        "cancel does not roll back what was copied (J-2)"
    );
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_stop_requested_before_the_first_folder_touches_no_folder() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.clear_calls();
    h.stop.request_pause();
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Paused);
    assert!(report.folders.iter().all(|folder| folder.state == "not_reached"));
    assert!(h.source.calls().is_empty(), "no connection was even made");
    h.assert_archive_verifies();
}

#[tokio::test]
async fn stop_now_drops_the_fetch_in_flight_and_leaves_a_consistent_archive() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.clear_calls();
    let stop = h.stop.clone();
    h.source.set_hook(move |call, _| {
        if *call == Call::Body(3) {
            // The server stalls in the middle of a message and the person
            // presses Ctrl-C twice.
            stop.stop_now();
            return Reply::Hang;
        }
        Reply::Proceed
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Paused);
    assert_eq!(folder(&report, "INBOX").counts.stored, 2);
    assert_eq!(folder(&report, "INBOX").state, "stopped");
    assert!(report.commands.read_only);
    h.assert_archive_verifies();
    // A later run finishes the job.
    h.stop = StopSignal::new();
    h.source.clear_hook();
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 4);
}

#[tokio::test]
async fn a_renumbered_folder_is_matched_by_content_and_nothing_is_dropped_or_duplicated() {
    let mut h = Harness::new(small_mailbox());
    h.backup().await;
    let objects_before = h.reader().object_totals().unwrap();
    // The server rebuilds the folder: new UIDVALIDITY, new UIDs, and one
    // message is gone.
    h.source.edit(|mailbox| {
        let inbox = mailbox.folder("INBOX");
        inbox.uid_validity = Some(2000);
        let old: Vec<MemMessage> = std::mem::take(&mut inbox.messages).into_values().collect();
        inbox.next_uid = 50;
        for message in old.into_iter().skip(1) {
            inbox.add(message);
        }
    });
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed, "{report:?}");
    let inbox = folder(&report, "INBOX");
    assert!(inbox.epoch_changed);
    assert_eq!(inbox.epoch, Some(2000));
    assert_eq!(inbox.counts.rebound, 3);
    assert_eq!(inbox.counts.stored, 0);
    assert!(report.warnings.iter().any(|warning| warning.contains("renumbered")));
    let archived = h.archived("INBOX");
    assert_eq!(
        archived.len(),
        4,
        "no second copy of the folder, and the vanished message is kept"
    );
    assert_eq!(archived[0].source_presence, SourcePresence::Absent);
    assert!(archived[1..].iter().all(|record| record.source.epoch.get() == 2000));
    assert_eq!(h.reader().object_totals().unwrap(), objects_before);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_folder_renumbered_between_plan_and_run_is_left_for_a_new_plan() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source
        .edit(|mailbox| mailbox.folder("INBOX").uid_validity = Some(2000));
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.state, "skipped");
    assert!(inbox.error.as_ref().unwrap().contains("Run the backup again"));
    assert_eq!(folder(&report, "Projects/2026").state, "completed");
    assert!(!report.archive_complete);
}

#[tokio::test]
async fn a_folder_renumbered_during_the_run_fails_alone_and_marks_nothing_absent() {
    let mut h = Harness::new(small_mailbox());
    h.backup().await;
    h.source.edit(|mailbox| {
        mailbox.folder("INBOX").add(msg("five"));
        mailbox.folder("INBOX").add(msg("six"));
    });
    let plan = h.plan().await;
    h.source.set_hook(|call, mailbox| {
        if *call == Call::Body(5) {
            // The connection drops and the folder comes back renumbered.
            mailbox.folder("INBOX").uid_validity = Some(2000);
            return Reply::Fail(closed("FETCH"));
        }
        Reply::Proceed
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.state, "failed");
    assert!(inbox.error.as_ref().unwrap().contains("renumbered"));
    assert!(
        h.archived("INBOX")
            .iter()
            .all(|record| record.source_presence == SourcePresence::Present),
        "a scan that did not complete marks nothing as gone (AF-11)"
    );
    assert_eq!(folder(&report, "Projects/2026").state, "completed");
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_server_without_uidvalidity_is_rescanned_in_full_and_matched_by_content() {
    let mut mailbox = small_mailbox();
    mailbox.folder("INBOX").uid_validity = None;
    let mut h = Harness::new(mailbox);
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed);
    assert!(report.warnings.iter().any(|warning| warning.contains("no UIDVALIDITY")));
    assert_eq!(folder(&report, "INBOX").counts.stored, 4);
    let objects = h.reader().object_totals().unwrap();

    h.source.clear_calls();
    let (end, report) = h.backup().await;
    assert_eq!(end, RunEnd::Completed);
    let inbox = folder(&report, "INBOX");
    assert_eq!(
        inbox.counts.rebound, 4,
        "every message is fetched again and matched by content"
    );
    assert_eq!(inbox.counts.stored, 0);
    assert_eq!(h.archived("INBOX").len(), 4);
    assert_eq!(h.reader().object_totals().unwrap(), objects);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_server_that_does_not_confirm_read_only_is_backed_up_and_the_report_says_so() {
    let mut mailbox = small_mailbox();
    mailbox.folder("INBOX").read_only_confirmed = false;
    let mut h = Harness::new(mailbox);
    let plan = h.plan().await;
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.code == "read_only_not_confirmed")
    );
    assert!(!plan.folders[0].read_only_confirmed);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 6);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("did not confirm"))
    );
}

#[tokio::test]
async fn a_stale_plan_or_an_edited_account_is_refused_before_anything_is_touched() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.clear_calls();

    // The account now points at another server.
    let original = h.account.clone();
    h.account = Account::new(NewAccount {
        id: original.id(),
        display_name: "Anna".into(),
        email_label: None,
        host: "elsewhere.example.test".into(),
        port: None,
        security: SecurityProfile::default(),
        username: "anna".into(),
        auth: AuthMode::Password,
        secret: SecretStorage::SessionOnly,
    })
    .unwrap();
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::NeedsAttention);
    let error = report.error.as_ref().unwrap();
    assert_eq!(error.code, "plan_stale");
    assert!(error.message.contains("the server"), "{}", error.message);
    assert!(
        h.source.calls().is_empty(),
        "no connection is made to the wrong mailbox"
    );
    assert!(h.reader().runs().unwrap().is_empty(), "the archive has no run");

    // The right account, but the plan is too old.
    h.account = original;
    h.options.max_plan_age = Duration::from_secs(0);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::NeedsAttention);
    assert!(report.error.as_ref().unwrap().message.contains("hours old"));
    assert!(h.source.calls().is_empty());
}

#[tokio::test]
async fn an_archive_that_cannot_be_written_ends_the_run_at_once_and_stays_openable() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    let tmp = h.archive_path.join(".tmp");
    h.source.set_hook(move |call, _| {
        if *call == Call::Body(3) {
            // The disk under the archive goes away for writes.
            std::fs::remove_dir_all(&tmp).unwrap();
            std::fs::write(&tmp, b"not a directory").unwrap();
        }
        Reply::Proceed
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Failed);
    let error = report.error.as_ref().unwrap();
    assert_eq!(error.class, "storage");
    assert!(error.remedy.contains("free space"));
    assert_eq!(
        h.source.bodies_fetched(),
        [1, 2, 3],
        "nothing more is fetched once storing fails"
    );
    assert_eq!(folder(&report, "INBOX").counts.stored, 2);
    // What was stored before is intact.
    std::fs::remove_file(h.archive_path.join(".tmp")).unwrap();
    assert_eq!(h.archived("INBOX").len(), 2);
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_weak_profile_is_recorded_and_the_report_recommends_a_new_password() {
    let mut h = Harness::new(small_mailbox());
    h.account = account_with(SecurityProfile::Plaintext {
        acknowledgement: PlaintextAcknowledgement::given_by_user(h.clock.now()),
    });
    let plan = h.plan().await;
    assert!(plan.warnings.iter().any(|warning| warning.code == "weak_security"));
    assert_eq!(plan.account.security_profile, "plaintext");
    let (_, report) = h.run(&plan).await;
    assert!(report.weak_security);
    assert_eq!(report.security_profile, "plaintext");
    assert!(
        report
            .recommendations
            .iter()
            .any(|advice| advice.contains("Change this account's password"))
    );
    assert_eq!(h.reader().runs().unwrap()[0].security_profile.as_str(), "plaintext");

    let mut strict = Harness::new(small_mailbox());
    let (_, report) = strict.backup().await;
    assert!(!report.weak_security);
    assert!(report.recommendations.is_empty());
    assert!(report.security.unwrap().encrypted);
}

#[tokio::test]
async fn named_folders_limit_the_backup_and_an_unknown_name_is_an_error() {
    let mut h = Harness::new(small_mailbox());
    h.selection = FolderSelection::Named(vec!["Projects/2026".into()]);
    let plan = h.plan().await;
    assert_eq!(plan.folders.len(), 1);
    assert_eq!(plan.folders[0].display_name, "Projects/2026");
    assert_eq!(
        plan.skipped_folders
            .iter()
            .filter(|folder| folder.reason == "not_selected")
            .count(),
        3
    );
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 2);
    assert_eq!(h.reader().runs().unwrap()[0].scope.as_str(), "selected_folders");

    h.selection = FolderSelection::Named(vec!["INBOX".into(), "Nope".into()]);
    let error = h.try_plan().await.unwrap_err();
    assert!(matches!(&error, BackupError::FoldersNotFound { names } if names == &["Nope".to_owned()]));
    assert!(error.to_string().contains("Nope"));

    // Naming a parent that holds no mail plans nothing for it.
    h.selection = FolderSelection::Named(vec!["Projects".into()]);
    let plan = h.plan().await;
    assert!(plan.folders.is_empty());
    assert!(
        plan.skipped_folders
            .iter()
            .any(|folder| folder.reason == "not_selectable")
    );
}

#[tokio::test]
async fn a_folder_that_cannot_be_inventoried_is_left_out_of_the_plan_with_its_reason() {
    let mut h = Harness::new(small_mailbox());
    h.source.set_hook(|call, _| match call {
        Call::Examine(name) if name == b"Projects/2026" => Reply::Fail(ImapError::FolderUnavailable {
            folder: "Projects/2026".into(),
            text: "[NOPERM] not for you".into(),
        }),
        _ => Reply::Proceed,
    });
    let plan = h.plan().await;
    assert_eq!(plan.folders.len(), 2);
    let failed = plan
        .skipped_folders
        .iter()
        .find(|folder| folder.reason == "failed")
        .unwrap();
    assert_eq!(failed.display_name, "Projects/2026");
    assert!(failed.detail.as_ref().unwrap().contains("NOPERM"));
    assert!(plan.warnings.iter().any(|warning| warning.code == "folders_unreadable"));
    // The run is honest that the account was not covered in full.
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    assert!(!report.archive_complete);

    // A folder that fails when the run opens it fails alone too.
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.set_hook(|call, _| match call {
        Call::Examine(name) if name == b"INBOX" => Reply::Fail(ImapError::FolderUnavailable {
            folder: "INBOX".into(),
            text: "mailbox is being repaired".into(),
        }),
        _ => Reply::Proceed,
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    assert_eq!(folder(&report, "INBOX").state, "failed");
    assert_eq!(folder(&report, "Projects/2026").counts.stored, 2);
}

#[tokio::test]
async fn planning_fails_clearly_when_the_account_cannot_be_reached_or_a_stop_is_asked() {
    let mut h = Harness::new(small_mailbox());
    h.source.set_hook(|call, _| match call {
        Call::Connect => Reply::Refuse(ConnectProblem {
            class: FailureClass::Certificate,
            code: "certificate_changed".into(),
            message: "The server's certificate changed.".into(),
            remedy: "Review it.".into(),
        }),
        _ => Reply::Proceed,
    });
    let error = h.try_plan().await.unwrap_err();
    assert!(matches!(&error, BackupError::Source(failure) if failure.class == FailureClass::Certificate));
    assert_eq!(error.to_string(), "The server's certificate changed. Review it.");
    assert!(!h.archive_path.exists());

    h.source.set_hook(|call, _| match call {
        Call::ListFolders => Reply::Fail(ImapError::CommandRefused {
            verb: "LIST",
            text: "no".into(),
        }),
        _ => Reply::Proceed,
    });
    let error = h.try_plan().await.unwrap_err();
    assert!(error.to_string().contains("could not be listed"), "{error}");

    h.source.clear_hook();
    h.stop.request_cancel();
    assert!(matches!(h.try_plan().await, Err(BackupError::Stopped)));
}

#[tokio::test]
async fn progress_is_real_coalesced_and_ends_with_a_final_snapshot() {
    let mut mailbox = Mailbox::default();
    let mut inbox = MemFolder::new("INBOX");
    for n in 0..300 {
        inbox.add(MemMessage::new(
            format!("Subject: {n}\r\n\r\n{}", "x".repeat(1000)).as_bytes(),
            &[],
        ));
    }
    mailbox.folders.push(inbox);
    let mut h = Harness::new(mailbox);
    let plan = h.plan().await;
    // Each message "takes" 20 ms: 300 messages are six seconds of run.
    let time = h.time.clone();
    h.source.set_hook(move |call, _| {
        if matches!(call, Call::Body(_)) {
            time.advance(Duration::from_millis(20));
        }
        Reply::Proceed
    });
    let mut recorder = Recorder::default();
    let (end, report) = h.run_observed(&plan, &mut recorder).await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.stored, 300);

    let snapshots = &recorder.progress;
    let copying: Vec<&BackupProgress> = snapshots
        .iter()
        .filter(|snapshot| snapshot.phase == "copying")
        .collect();
    // Six seconds at four a second is 24; never one per message.
    assert!((20..=26).contains(&copying.len()), "{} snapshots", copying.len());
    assert!(snapshots.windows(2).all(|pair| pair[0].revision < pair[1].revision));
    assert!(snapshots.iter().all(|snapshot| snapshot.totals_are_estimates));
    // Counts only ever grow and are real.
    assert!(
        copying
            .windows(2)
            .all(|pair| pair[0].messages.stored <= pair[1].messages.stored)
    );
    let early = copying[1];
    assert_eq!(early.bytes_per_second, None, "no rate before three seconds of work");
    assert_eq!(early.seconds_remaining, None, "and so no remaining time either");
    let late = copying.last().unwrap();
    let rate = late.bytes_per_second.expect("a rate once it means something");
    // About 1000 bytes of message every 20 ms.
    assert!((40_000..=60_000).contains(&rate), "{rate}");
    assert!(late.seconds_remaining.is_some());
    assert_eq!(late.bytes_expected, plan.estimate.bytes_to_fetch);
    assert_eq!(late.messages_pending + late.messages.stored, 300);
    let last = snapshots.last().unwrap();
    assert_eq!(last.phase, "finished");
    assert_eq!(last.messages.stored, 300);
    assert_eq!(last.folders_done, 1);
    assert_eq!(snapshots[0].phase, "connecting");
    assert!(snapshots.iter().any(|snapshot| snapshot.phase == "verifying"));
    assert_eq!(recorder.phases, [RunPhase::Copying, RunPhase::Verifying]);
}

#[tokio::test]
async fn capabilities_that_changed_since_the_plan_are_reported_and_do_not_stop_a_backup() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    h.source.set_capabilities(&["IMAP4REV1", "IDLE"]);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("capabilities changed"))
    );
}

#[tokio::test]
async fn a_message_without_a_usable_server_date_records_where_its_date_came_from() {
    let mut mailbox = Mailbox::default();
    let mut dated = MemMessage::new(b"Date: Tue, 1 Feb 2022 10:00:00 +0000\r\nSubject: a\r\n\r\nx", &[]);
    dated.date = ServerDate::Nil;
    let mut undated = MemMessage::new(b"Subject: b\r\n\r\ny", &[]);
    undated.date = ServerDate::Invalid;
    mailbox.folders.push(MemFolder::new("INBOX").with(vec![dated, undated]));
    let mut h = Harness::new(mailbox);
    let (end, _) = h.backup().await;
    assert_eq!(end, RunEnd::Completed);
    let archived = h.archived("INBOX");
    assert_eq!(archived[0].internal_date.origin, DateOrigin::DateHeader);
    assert_eq!(archived[0].internal_date.at.to_rfc3339(), "2022-02-01T10:00:00Z");
    assert_eq!(archived[1].internal_date.origin, DateOrigin::FetchTime);
}

#[tokio::test]
async fn a_message_that_does_not_read_back_after_the_run_fails_the_job_and_is_named() {
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    let archive = h.archive_path.clone();
    h.source.set_hook(move |call, _| {
        if *call == Call::Logout {
            // Between the last store and the check: a stored message is
            // damaged on disk (a failing disk, a careless tool).
            let objects = archive.join("objects");
            let first_dir = std::fs::read_dir(&objects).unwrap().next().unwrap().unwrap().path();
            let file = std::fs::read_dir(first_dir).unwrap().next().unwrap().unwrap().path();
            std::fs::write(file, b"not what was stored").unwrap();
        }
        Reply::Proceed
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(
        end,
        RunEnd::Failed,
        "a backup that cannot read back what it stored is not a success"
    );
    let error = report.error.as_ref().unwrap();
    assert_eq!(error.code, "verification_failed");
    assert_eq!(error.class, "storage");
    let verification = report.verification.as_ref().unwrap();
    assert_eq!(verification.messages_checked, 6);
    assert!(verification.messages_intact < 6);
    let problem = &verification.problems[0];
    assert_eq!(problem.object_hash.len(), 64);
    assert!(!problem.folder.is_empty() && !problem.problem.is_empty());
    assert_eq!(report.totals.stored, 6, "the counts still say what was stored");
}

#[tokio::test]
async fn a_plan_whose_folder_record_is_damaged_skips_that_folder_and_says_so() {
    let mut h = Harness::new(small_mailbox());
    let mut plan = h.plan().await;
    plan.folders[0].uids = "9,1".into();
    plan.folders[1].wire_name_hex = "zz".into();
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    for damaged in &report.folders[..2] {
        assert_eq!(damaged.state, "skipped");
        assert!(damaged.error.as_ref().unwrap().contains("Start the backup again"));
    }
    assert_eq!(report.folders[2].state, "completed");
    assert!(!report.archive_complete);
}

#[tokio::test]
async fn a_stop_is_honoured_before_known_messages_and_while_a_folder_is_being_opened() {
    // Before the flags of known messages are fetched.
    let mut h = Harness::new(small_mailbox());
    h.backup().await;
    let plan = h.plan().await;
    let mut recorder = Recorder {
        stop_at_boundary: Some((2, h.stop.clone(), false)),
        ..Recorder::default()
    };
    h.source.clear_calls();
    let (end, report) = h.run_observed(&plan, &mut recorder).await;
    assert_eq!(end, RunEnd::Paused);
    assert_eq!(folder(&report, "INBOX").state, "stopped");
    assert!(!h.source.calls().iter().any(|call| matches!(call, Call::Metadata(_))));

    // A stop-now while the server is silent on EXAMINE.
    let mut h = Harness::new(small_mailbox());
    let plan = h.plan().await;
    let stop = h.stop.clone();
    h.source.set_hook(move |call, _| match call {
        Call::Examine(_) => {
            stop.stop_now();
            Reply::Hang
        }
        _ => Reply::Proceed,
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Paused);
    assert!(report.folders.iter().all(|folder| folder.state == "not_reached"));
    h.assert_archive_verifies();
}

#[tokio::test]
async fn a_plan_warns_when_the_disk_is_too_small_for_the_estimate() {
    let mut mailbox = small_mailbox();
    // A message announced as larger than any disk.
    mailbox.folder("INBOX").messages.get_mut(&1).unwrap().announced = Some(u64::MAX / 4);
    let mut h = Harness::new(mailbox);
    let plan = h.plan().await;
    assert_eq!(plan.estimate.disk_space, "low");
    assert!(plan.estimate.free_disk_bytes.is_some());
    let warning = plan
        .warnings
        .iter()
        .find(|warning| warning.code == "low_disk_space")
        .unwrap();
    assert!(warning.message.contains("Free some space"), "{}", warning.message);
    assert_eq!(plan.estimate.messages_over_limit, 1);
    assert_eq!(plan.folders[0].largest_announced_bytes, u64::MAX / 4);
}
