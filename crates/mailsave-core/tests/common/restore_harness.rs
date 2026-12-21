//! The shared set-up of the restore engine's tests: an archive made by a
//! real backup of one in-memory account, a second in-memory account as
//! the destination, and a real application database for the job records.
//!
//! Used by `restore_engine.rs` (planning, matching, safe `APPEND`,
//! verification levels) and `restore_resilience.rs` (lost answers, stops,
//! reruns and flag sync). The test file must declare `mod common;` and
//! `mod memory_source;` beside this module.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use crate::common::{self, StepClock};
use crate::memory_source::{Call, FakeTime, Mailbox, MemFolder, MemMessage, MemorySource};
use mailsave_core::accounts::{Account, AuthMode, NewAccount, SecretStorage};
use mailsave_core::archive::{ArchiveReader, FsArchiveReader, FsArchiveWriter, SpecialUse};
use mailsave_core::backup::{
    BackupLimits, BackupOptions, FolderSelection, NoObserver, PlanRequest, RetryPolicy, RunEnd, RunParts, StopSignal,
    plan_backup, run_backup,
};
use mailsave_core::ids::{AccountId, JobId, ObjectHash};
use mailsave_core::imap::{ImapError, ServerDate};
use mailsave_core::jobs::{JobKind, NewJob};
use mailsave_core::persistence::{AppDatabase, ItemState};
use mailsave_core::restore::{
    NoRestoreObserver, PlanParts, RestoreError, RestoreFolderReport, RestoreObserver, RestoreOptions, RestoreParts,
    RestorePlan, RestorePolicies, RestoreReport, RestoreRequest, plan_restore, run_restore,
};
use mailsave_core::security::SecurityProfile;

pub fn account(name: &str, host: &str) -> Account {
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

pub fn msg(text: &str) -> MemMessage {
    MemMessage::new(
        format!("Message-ID: <{text}@example.test>\r\nSubject: {text}\r\n\r\n{text} body\r\n").as_bytes(),
        &[],
    )
}

pub fn flagged(text: &str, flags: &[&str]) -> MemMessage {
    let mut message = msg(text);
    message.flags = flags.iter().map(|flag| (*flag).to_owned()).collect();
    message
}

/// The source: read and flagged mail, a nested folder under a parent that
/// only groups, the same bytes three times in one folder, a Trash folder
/// and a message marked as deleted.
pub fn source_mailbox() -> Mailbox {
    let mut parent = MemFolder::new("Projects");
    parent.selectable = false;
    let mut trash = MemFolder::new("Trash").with(vec![msg("binned")]);
    trash.role = Some(SpecialUse::Trash);
    let mut dated = flagged("two", &["\\Flagged", "$Label1"]);
    dated.date = ServerDate::Valid(mailsave_core::clock::Timestamp::from_unix_seconds(1_500_000_000).unwrap());
    Mailbox {
        folders: vec![
            MemFolder::new("INBOX").with(vec![
                flagged("one", &["\\Seen"]),
                dated,
                msg("three"),
                flagged("gone", &["\\Deleted"]),
            ]),
            parent,
            MemFolder::new("Projects/2026").with(vec![msg("dup"), msg("dup"), msg("dup")]),
            trash,
        ],
        ..Mailbox::default()
    }
}

pub struct Harness {
    pub dir: tempfile::TempDir,
    pub archive_path: PathBuf,
    pub destination: MemorySource,
    /// The account the archive was backed up from.
    pub source_account: Account,
    pub account: Account,
    pub time: FakeTime,
    pub clock: StepClock,
    pub stop: StopSignal,
    pub database: AppDatabase,
    pub policies: RestorePolicies,
    pub options: RestoreOptions,
}

/// Backs `mailbox` up as `source_account` into the archive at `path`,
/// which is created if it is not there and added to if it is. Returns the
/// fake source, so a test can check that it was only read.
pub async fn back_up(source_account: &Account, mailbox: Mailbox, path: &Path) -> MemorySource {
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
            account: source_account,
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
        source_account,
        &planned.plan,
        if path.exists() {
            FsArchiveWriter::open(path, common::clock()).unwrap()
        } else {
            FsArchiveWriter::create(path, common::clock()).unwrap()
        },
    )
    .await;
    assert_eq!(done.end, RunEnd::Completed, "{:?}", done.report);
    done.archive.unwrap().close().unwrap();
    source
}

impl Harness {
    pub async fn new(source: Mailbox, destination: Mailbox) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("Old.mailarc");
        let source_account = account("Old", "old.example.test");
        back_up(&source_account, source, &archive_path).await;
        let destination = MemorySource::new(destination);
        destination.set_capabilities(&["IMAP4REV1", "UIDPLUS"]);
        let database = AppDatabase::open(&dir.path().join("data"), common::clock()).unwrap();
        Self {
            archive_path,
            destination,
            source_account,
            account: account("New", "new.example.test"),
            time: FakeTime::new(),
            clock: StepClock::new(),
            stop: StopSignal::new(),
            database,
            policies: RestorePolicies::default(),
            options: RestoreOptions::default(),
            dir,
        }
    }

    pub async fn try_plan(&mut self) -> Result<RestorePlan, RestoreError> {
        let archive = FsArchiveReader::open(&self.archive_path).unwrap();
        let transfers = self.database.transfers();
        let planned = plan_restore(
            PlanParts {
                connector: &mut self.destination,
                time: &mut self.time,
                clock: &self.clock,
                stop: &self.stop,
                retry: RetryPolicy::default(),
                keepalive_after: self.options.keepalive_after,
            },
            &RestoreRequest {
                archive_path: &self.archive_path,
                archived_account: None,
                destination: &self.account,
                policies: self.policies.clone(),
                max_message_bytes: 1 << 26,
            },
            &archive,
            &transfers,
        )
        .await?;
        assert!(
            !planned
                .commands
                .sent
                .iter()
                .any(|entry| ["CREATE", "APPEND"].contains(&entry.command.as_str()))
        );
        Ok(planned.plan)
    }

    pub async fn plan(&mut self) -> RestorePlan {
        self.try_plan().await.unwrap()
    }

    /// Backs the source up again, as it is now, into the same archive: the
    /// first half of a migration rerun.
    pub async fn back_up_again(&self, source: Mailbox) -> MemorySource {
        back_up(&self.source_account, source, &self.archive_path).await
    }

    /// A new restore job's record. Per-message records belong to a job.
    pub fn new_job(&self) -> JobId {
        self.database
            .jobs()
            .create(&NewJob {
                kind: JobKind::Restore,
                account_id: self.account.id(),
                account_name: "New".into(),
                archive_path: self.archive_path.to_string_lossy().into_owned(),
            })
            .unwrap()
            .id
    }

    pub async fn run_observed<O: RestoreObserver>(
        &mut self,
        plan: &RestorePlan,
        observer: &mut O,
    ) -> (RunEnd, RestoreReport, JobId) {
        let job = self.new_job();
        let (end, report) = self.run_as(job, plan, observer).await;
        (end, report, job)
    }

    /// Runs `plan` under an existing job: what continuing a stopped job
    /// does.
    pub async fn run_as<O: RestoreObserver>(
        &mut self,
        job: JobId,
        plan: &RestorePlan,
        observer: &mut O,
    ) -> (RunEnd, RestoreReport) {
        let archive = FsArchiveReader::open(&self.archive_path).unwrap();
        let transfers = self.database.transfers();
        let done = run_restore(
            RestoreParts {
                connector: &mut self.destination,
                time: &mut self.time,
                clock: &self.clock,
                stop: &self.stop,
                observer,
                options: self.options,
            },
            job,
            &self.account,
            plan,
            &archive,
            &transfers,
        )
        .await;
        (done.end, done.report)
    }

    /// The flag changes the destination was asked for: (folder, UID,
    /// added, removed).
    pub fn flag_changes(&self) -> Vec<(String, u32, Vec<String>, Vec<String>)> {
        self.destination
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::SetFlags(folder, uid, add, remove) => {
                    Some((String::from_utf8_lossy(&folder).into_owned(), uid, add, remove))
                }
                _ => None,
            })
            .collect()
    }

    /// The flags of the destination message with this subject, sorted.
    pub fn flags_of(&self, folder: &str, subject: &str) -> Vec<String> {
        let needle = format!("Subject: {subject}\r\n");
        self.destination.edit(|mailbox| {
            let mut flags = mailbox
                .folder(folder)
                .messages
                .values()
                .find(|message| String::from_utf8_lossy(&message.bytes).contains(&needle))
                .unwrap_or_else(|| panic!("no message {subject} in {folder}"))
                .flags
                .clone();
            flags.sort();
            flags
        })
    }

    pub async fn run(&mut self, plan: &RestorePlan) -> (RunEnd, RestoreReport) {
        let (end, report, _) = self.run_observed(plan, &mut NoRestoreObserver).await;
        (end, report)
    }

    /// Plan, then run: what `mailsave restore` does.
    pub async fn restore(&mut self) -> (RunEnd, RestoreReport) {
        let plan = self.plan().await;
        self.run(&plan).await
    }

    pub fn appends(&self) -> usize {
        self.destination
            .calls()
            .iter()
            .filter(|call| matches!(call, Call::Append(..)))
            .count()
    }

    /// The hashes of a destination folder's messages, sorted.
    pub fn hashes(&self, folder: &str) -> Vec<String> {
        let mut all: Vec<String> = self.destination.edit(|mailbox| {
            mailbox
                .folder(folder)
                .messages
                .values()
                .map(|message| ObjectHash::of(&message.bytes).to_hex())
                .collect()
        });
        all.sort();
        all
    }

    pub fn items(&self, job: JobId, state: ItemState) -> usize {
        self.database
            .transfers()
            .items_in_state(job, state, 1000)
            .unwrap()
            .len()
    }
}

/// The hashes of an archived folder's messages that are in scope by
/// default, sorted.
pub fn archived_hashes(path: &Path, folder: &str) -> Vec<String> {
    let reader = FsArchiveReader::open(path).unwrap();
    let account = reader.accounts().unwrap().remove(0);
    let folder = reader
        .folders(account.id())
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.display_name == folder)
        .unwrap();
    let mut all: Vec<String> = reader
        .messages(folder.id, None, 10_000)
        .unwrap()
        .into_iter()
        .filter(|message| !message.flags.contains("\\Deleted"))
        .map(|message| message.object_hash.to_hex())
        .collect();
    all.sort();
    all
}

pub fn folder<'r>(report: &'r RestoreReport, name: &str) -> &'r RestoreFolderReport {
    report
        .folders
        .iter()
        .find(|folder| folder.source_display_name == name)
        .unwrap_or_else(|| panic!("no folder {name} in the report"))
}

pub fn empty_destination() -> Mailbox {
    Mailbox {
        folders: vec![MemFolder::new("INBOX")],
        ..Mailbox::default()
    }
}

pub fn closed() -> ImapError {
    ImapError::ConnectionClosed { during: "APPEND" }
}
