//! The quirks corpus through the backup engine (acceptance test A30,
//! specification LG-10): every recorded odd server behaviour is met by a
//! real backup, and none of them fails the job.
//!
//! `imap_quirks_corpus.rs` replays each case against the IMAP adapter
//! alone. Here the same recorded responses are met by the engine: the
//! planner and the copying loop, writing into a real archive.
//!
//! The corpus files are conversations for one small client flow each
//! ("sign in, open INBOX, fetch one message"). A backup has a longer
//! conversation, so each case is spliced into one, without touching the
//! recorded server lines:
//!
//! - **Fetch cases.** The backup is given a two-message INBOX. An ordinary
//!   first message is scripted in front; the case's recorded answer then
//!   serves the fetch of the second, with `UID 1` rewritten to `UID 2` in
//!   the server's lines so that it answers the message asked for. A second,
//!   empty folder follows, to show the job went on. If the engine has to
//!   reconnect, the case's own conversation (sign in, open, fetch) is what
//!   the next connections replay.
//! - **List, examine and inventory cases.** The planner is run against the
//!   case; for list cases the plan is then run, so the folders reach an
//!   archive.
//! - **Sign-in cases.** The case's server is what the engine's connector
//!   signs in to.
//!
//! The `APPEND` cases and the two XOAUTH2 cases are not backup's to meet;
//! a test at the end names every file and where it is covered, so a new
//! case cannot be added without a decision.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/imap_fake.rs"]
mod imap_fake;
#[path = "common/memory_source.rs"]
mod memory_source;

use std::collections::VecDeque;
use std::path::PathBuf;

use common::StepClock;
use imap_fake::{FakeServer, Script, Step};
use mailsave_core::accounts::{Account, AuthMode, NewAccount, SecretStorage};
use mailsave_core::archive::{ArchiveReader, FolderWireName, FsArchiveReader, FsArchiveWriter};
use mailsave_core::backup::retry::classify_imap;
use mailsave_core::backup::{
    AccountSnapshot, BackupError, BackupLimits, BackupOptions, BackupPlan, BackupReport, ConnectProblem, FailureClass,
    FolderSelection, NoObserver, PlanEstimate, PlanRequest, Planned, PlannedFolder, RunEnd, RunParts, SecurityUsed,
    SourceConnection, SourceConnector, StopSignal, plan_backup, run_backup,
};
use mailsave_core::clock::Clock;
use mailsave_core::ids::{AccountId, JobId};
use mailsave_core::imap::{
    Credentials, ImapConnection, ImapError, MailboxReader, MechanismChoice, ReadOnlySession, SessionOptions,
};
use mailsave_core::security::SecurityProfile;
use memory_source::FakeTime;

/// A password that must never be sent where the case forbids it.
const PASSWORD: &str = "synthetic-Pa55word";

fn account() -> Account {
    Account::new(NewAccount {
        id: AccountId::parse("11111111-2222-4333-8444-555555555555").unwrap(),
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

/// A connector whose every connection is one scripted server.
struct Scripted {
    scripts: VecDeque<Script>,
    servers: Vec<FakeServer>,
    choice: MechanismChoice,
}

impl Scripted {
    fn new(scripts: Vec<Script>) -> Self {
        Self {
            scripts: scripts.into(),
            servers: Vec::new(),
            choice: MechanismChoice::Auto { link_encrypted: true },
        }
    }

    /// Everything the client sent on every connection so far.
    fn client_lines(&self) -> Vec<String> {
        self.servers.iter().flat_map(FakeServer::lines_so_far).collect()
    }
}

fn problem(error: &ImapError) -> ConnectProblem {
    ConnectProblem {
        class: classify_imap(error),
        code: "scripted".into(),
        message: error.to_string(),
        remedy: String::new(),
    }
}

impl SourceConnector for Scripted {
    type Session = ReadOnlySession;

    async fn connect(&mut self) -> Result<SourceConnection<ReadOnlySession>, ConnectProblem> {
        let script = self.scripts.pop_front().ok_or_else(|| ConnectProblem {
            class: FailureClass::Network,
            code: "no_more_scripts".into(),
            message: "The test has no further scripted connection.".into(),
            remedy: String::new(),
        })?;
        let (stream, server) = imap_fake::spawn(script);
        self.servers.push(server);
        let mut connection = ImapConnection::open(Box::new(stream), SessionOptions::default())
            .await
            .map_err(|error| problem(&error))?;
        let credentials = Credentials::Password {
            username: "anna",
            password: PASSWORD,
        };
        connection
            .authenticate(&credentials, self.choice)
            .await
            .map_err(|error| problem(&error))?;
        let session = connection.into_read_only_session().map_err(|error| problem(&error))?;
        Ok(SourceConnection {
            session,
            security: SecurityUsed {
                profile: "strict".into(),
                transport: "implicit_tls".into(),
                encrypted: true,
                tls_version: Some("TLS 1.3".into()),
                cipher_suite: None,
            },
        })
    }
}

fn send(line: &str) -> Step {
    Step::Send(format!("{line}\r\n").into_bytes())
}

fn expect(text: &str) -> Step {
    Step::Expect(text.to_owned())
}

/// A server that greets, accepts the sign-in and then answers everything
/// with a bare OK (the fake's fallback).
fn plain_server() -> Script {
    imap_fake::parse("S: * OK [CAPABILITY IMAP4rev1] fake ready\nC: LOGIN\nS: {tag} OK logged in\n")
}

const GOOD_BODY: &[u8] = b"Subject: ordinary\r\n\r\nfine\r\n";

/// Replaces `UID 1` with `UID 2` in what the server sends.
fn renumbered(step: &Step) -> Step {
    match step {
        Step::Send(bytes) => {
            let text = bytes.clone();
            let mut out = Vec::with_capacity(text.len());
            let mut at = 0;
            while at < text.len() {
                if text[at..].starts_with(b"UID 1") && !text[at + 5..].first().is_some_and(u8::is_ascii_digit) {
                    out.extend_from_slice(b"UID 2");
                    at += 5;
                } else {
                    out.push(text[at]);
                    at += 1;
                }
            }
            Step::Send(out)
        }
        other => other.clone(),
    }
}

/// The case's conversation with its fetched message as UID 2: what a
/// reconnecting engine meets (sign in, open INBOX, fetch UID 2).
fn as_second_message(case: &Script) -> Script {
    let fetch = case
        .steps
        .iter()
        .position(|step| matches!(step, Step::Expect(text) if text.starts_with("FETCH")))
        .expect("a fetch case has a C: FETCH line");
    let mut steps: Vec<Step> = case.steps[..fetch].to_vec();
    steps.extend(case.steps[fetch..].iter().map(renumbered));
    Script {
        scenario: case.scenario.clone(),
        expect_body: case.expect_body.clone(),
        steps,
    }
}

/// The first connection of a backup of a two-message INBOX: the UID list,
/// an ordinary first message (with the read-state check around it), and
/// then the case's recorded answer for the second message.
fn spliced(case: &Script) -> Script {
    let second = as_second_message(case);
    let fetch = second
        .steps
        .iter()
        .position(|step| matches!(step, Step::Expect(text) if text.starts_with("FETCH")))
        .unwrap();
    let metadata = format!(
        "* 1 FETCH (UID 1 FLAGS () INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE {})",
        GOOD_BODY.len()
    );
    let mut steps: Vec<Step> = second.steps[..fetch].to_vec();
    steps.extend([
        // The folder's UIDs.
        expect("FETCH 1:*"),
        send("* 1 FETCH (UID 1)"),
        send("* 2 FETCH (UID 2)"),
        send("{tag} OK listed"),
        // The first message: flags before, the message, flags after (LG-8).
        expect("FETCH 1 (UID FLAGS INTERNALDATE RFC822.SIZE)"),
        send(&metadata),
        send("{tag} OK described"),
        expect("FETCH 1 (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])"),
        Step::Send(
            format!(
                "* 1 FETCH (UID 1 FLAGS () INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE {} BODY[] {{{}}}\r\n",
                GOOD_BODY.len(),
                GOOD_BODY.len()
            )
            .into_bytes(),
        ),
        Step::Send(GOOD_BODY.to_vec()),
        send(")"),
        send("{tag} OK fetched"),
        expect("FETCH 1 (UID FLAGS INTERNALDATE RFC822.SIZE)"),
        send(&metadata),
        send("{tag} OK described"),
    ]);
    // The case's own answer now serves the second message.
    steps.extend(second.steps[fetch..].iter().cloned());
    Script {
        scenario: second.scenario,
        expect_body: second.expect_body,
        steps,
    }
}

fn hex(name: &[u8]) -> String {
    FolderWireName::new(name.to_vec()).unwrap().to_hex()
}

fn planned(name: &str, epoch: Option<u32>, uids: &str, count: u64) -> PlannedFolder {
    PlannedFolder {
        wire_name_hex: hex(name.as_bytes()),
        display_name: name.to_owned(),
        delimiter: Some('/'),
        attributes: Vec::new(),
        special_use: None,
        epoch,
        read_only_confirmed: true,
        uids: uids.to_owned(),
        uid_count: count,
        already_archived: 0,
        messages_to_fetch: count,
        bytes_to_fetch: 0,
        messages_without_size: 0,
        messages_over_limit: 0,
        largest_announced_bytes: 0,
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    archive: PathBuf,
    clock: StepClock,
    account: Account,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            archive: dir.path().join("Quirks.mailarc"),
            _dir: dir,
            clock: StepClock::new(),
            account: account(),
        }
    }

    /// The plan of a backup of a two-message INBOX and an empty folder.
    fn two_message_plan(&self) -> BackupPlan {
        BackupPlan {
            plan_version: 1,
            plan_id: "quirks".into(),
            created_at: self.clock.now().to_rfc3339(),
            account: AccountSnapshot::of(&self.account),
            security: SecurityUsed {
                profile: "strict".into(),
                transport: "implicit_tls".into(),
                encrypted: true,
                tls_version: None,
                cipher_suite: None,
            },
            archive_path: self.archive.to_string_lossy().into_owned(),
            archive_exists: false,
            selection: FolderSelection::AllSelectable,
            limits: BackupLimits::default(),
            capabilities: Vec::new(),
            folders: vec![planned("INBOX", Some(42), "1:2", 2), planned("Other", None, "", 0)],
            skipped_folders: Vec::new(),
            estimate: PlanEstimate {
                is_estimate: true,
                messages_on_server: 2,
                messages_already_archived: 0,
                messages_to_fetch: 2,
                bytes_to_fetch: 0,
                messages_without_size: 0,
                messages_over_limit: 0,
                free_disk_bytes: None,
                disk_space: "unknown".into(),
            },
            warnings: Vec::new(),
        }
    }

    async fn plan(&self, connector: &mut Scripted) -> Result<Planned, BackupError> {
        plan_backup(
            connector,
            &mut FakeTime::new(),
            &self.clock,
            &StopSignal::new(),
            &BackupOptions::default(),
            &PlanRequest {
                account: &self.account,
                archive_path: &self.archive,
                selection: FolderSelection::AllSelectable,
                limits: BackupLimits::default(),
            },
            None,
        )
        .await
    }

    async fn run(&self, connector: &mut Scripted, plan: &BackupPlan) -> (RunEnd, BackupReport) {
        let archive = FsArchiveWriter::create(&self.archive, common::clock()).unwrap();
        let done = run_backup(
            RunParts {
                connector,
                time: &mut FakeTime::new(),
                clock: &self.clock,
                stop: &StopSignal::new(),
                observer: &mut NoObserver,
                options: BackupOptions::default(),
            },
            JobId::new_random(),
            &self.account,
            plan,
            archive,
        )
        .await;
        done.archive.unwrap().close().unwrap();
        (done.end, done.report)
    }

    /// The bytes archived for a source UID of INBOX, if it was stored.
    fn archived(&self, uid: u32) -> Option<(Vec<u8>, String)> {
        let reader = FsArchiveReader::open(&self.archive).unwrap();
        let account = reader.accounts().unwrap().remove(0);
        let inbox = reader
            .folders(account.id())
            .unwrap()
            .into_iter()
            .find(|folder| folder.display_name == "INBOX")?;
        let message = reader
            .messages(inbox.id, None, 100)
            .unwrap()
            .into_iter()
            .find(|message| message.source.uid.get() == uid)?;
        Some((
            reader.read_object(&message.object_hash, 1 << 26).unwrap(),
            message.internal_date.origin.as_str().to_owned(),
        ))
    }
}

/// What a fetch case must lead to for the message it concerns.
enum Expected {
    /// Stored, and if the case names the bytes, exactly those.
    Stored,
    /// Not stored, with one of these reasons; the job goes on.
    Failed(&'static [&'static str]),
}

/// Runs a backup whose second message is answered by the corpus case.
async fn backup_meets(case_file: &str, expected: Expected, quirk: Option<&str>) -> (Harness, BackupReport) {
    let case = imap_fake::load(case_file);
    let harness = Harness::new();
    let mut connector = Scripted::new(vec![
        spliced(&case),
        // What a reconnecting engine meets: the case again, three times,
        // and then a server that works.
        as_second_message(&case),
        as_second_message(&case),
        as_second_message(&case),
        plain_server(),
    ]);
    let plan = harness.two_message_plan();
    let (end, report) = harness.run(&mut connector, &plan).await;

    // One bad message never fails the job (LG-2).
    assert!(
        matches!(end, RunEnd::Completed | RunEnd::CompletedWithWarnings),
        "{case_file}: the job ended as {end:?}: {:?}",
        report.error
    );
    let inbox = &report.folders[0];
    assert_eq!(inbox.state, "completed", "{case_file}: {:?}", inbox.error);
    assert_eq!(
        report.folders[1].state, "completed",
        "{case_file}: the job went on to the next folder"
    );
    assert_eq!(
        harness.archived(1).unwrap().0,
        GOOD_BODY,
        "{case_file}: the ordinary message is stored"
    );
    assert!(report.commands.read_only, "{case_file}");
    assert!(
        report.commands.sent.iter().all(|entry| entry.command != "STORE"),
        "{case_file}"
    );
    match expected {
        Expected::Stored => {
            assert_eq!(end, RunEnd::Completed, "{case_file}");
            assert_eq!((inbox.counts.stored, inbox.counts.failed), (2, 0), "{case_file}");
            let (bytes, _) = harness
                .archived(2)
                .unwrap_or_else(|| panic!("{case_file}: the message is not archived"));
            if let Some(body) = &case.expect_body {
                assert!(
                    &bytes == body,
                    "{case_file}: the archived bytes are not the bytes the server sent"
                );
            }
            assert_eq!(report.verification.as_ref().unwrap().messages_intact, 2, "{case_file}");
        }
        Expected::Failed(codes) => {
            assert_eq!(end, RunEnd::CompletedWithWarnings, "{case_file}");
            assert_eq!((inbox.counts.stored, inbox.counts.failed), (1, 1), "{case_file}");
            let failure = &report.failures[0];
            assert_eq!(failure.uid, 2, "{case_file}");
            assert!(
                codes.contains(&failure.code.as_str()),
                "{case_file}: failed as {}",
                failure.code
            );
            assert!(harness.archived(2).is_none(), "{case_file}");
        }
    }
    if let Some(kind) = quirk {
        assert!(
            report.quirks.iter().any(|seen| seen.kind == kind),
            "{case_file}: the report does not mention {kind}: {:?}",
            report.quirks
        );
    }
    let verify = FsArchiveReader::open(&harness.archive)
        .unwrap()
        .verify(&mut |_| {})
        .unwrap();
    assert!(verify.is_clean(), "{case_file}");
    (harness, report)
}

#[tokio::test]
async fn case_01_a_wrong_size_is_tolerated_and_the_fetched_bytes_are_stored() {
    backup_meets("01-wrong-rfc822-size.imap", Expected::Stored, Some("size_mismatch")).await;
}

#[tokio::test]
async fn cases_02_and_03_an_unusable_internal_date_is_replaced_and_the_substitution_recorded() {
    for case in ["02-invalid-internaldate.imap", "03-internaldate-nil.imap"] {
        let (harness, _) = backup_meets(case, Expected::Stored, Some("internal_date_unusable")).await;
        let (_, origin) = harness.archived(2).unwrap();
        assert_ne!(
            origin, "server",
            "{case}: the archive says the date is not the server's (LG-5)"
        );
    }
}

#[tokio::test]
async fn cases_04_05_06_and_12_odd_but_harmless_responses_do_not_cost_a_message() {
    backup_meets("04-unknown-response-code.imap", Expected::Stored, None).await;
    backup_meets(
        "05-unknown-untagged-response.imap",
        Expected::Stored,
        Some("unrecognised_response"),
    )
    .await;
    backup_meets(
        "06-missing-space-in-fetch.imap",
        Expected::Stored,
        Some("fetch_recovered"),
    )
    .await;
    backup_meets("12-bare-lf-response-lines.imap", Expected::Stored, None).await;
}

#[tokio::test]
async fn cases_10_and_11_awkward_message_bytes_reach_the_archive_exactly() {
    backup_meets("10-fetch-nul-in-literal.imap", Expected::Stored, None).await;
    backup_meets("11-fetch-hostile-literal-bytes.imap", Expected::Stored, None).await;
}

#[tokio::test]
async fn case_13_a_huge_literal_announcement_and_a_hang_up_fail_that_message_only() {
    let (_, report) = backup_meets(
        "13-huge-literal-announcement.imap",
        Expected::Failed(&["too_large", "connection_lost_each_time"]),
        None,
    )
    .await;
    // Nothing of the 400 MB the server announced was ever held or stored.
    assert_eq!(report.totals.bytes_stored, GOOD_BODY.len() as u64);
}

#[tokio::test]
async fn case_14_a_placeholder_greeting_does_not_disturb_a_backup() {
    backup_meets("14-dovecot-waiting-greeting.imap", Expected::Stored, None).await;
}

#[tokio::test]
async fn case_16_a_nil_body_fails_that_message_only() {
    backup_meets("16-body-nil.imap", Expected::Failed(&["body_missing"]), None).await;
}

#[tokio::test]
async fn case_25_a_response_without_a_uid_is_accepted_for_the_one_message_asked_for() {
    backup_meets(
        "25-fetch-response-without-uid.imap",
        Expected::Stored,
        Some("fetch_without_uid"),
    )
    .await;
}

#[tokio::test]
async fn case_33_a_server_that_hangs_up_on_one_message_every_time_costs_that_message_only() {
    let (_, report) = backup_meets(
        "33-bye-during-fetch.imap",
        Expected::Failed(&["connection_lost_each_time"]),
        None,
    )
    .await;
    assert_eq!(report.connection.retries, 3, "the fetch was tried four times");
    assert!(
        report.failures[0].reason.contains("lost every time"),
        "{}",
        report.failures[0].reason
    );
}

/// Plans against a list case and runs the plan, so that the folders the
/// server listed reach an archive. Returns the plan and the report.
async fn folders_reach_the_archive(case_file: &str) -> (Harness, BackupPlan, BackupReport) {
    let harness = Harness::new();
    // What the adapter itself makes of the listing, for comparison.
    let listed = {
        let mut probe = Scripted::new(vec![imap_fake::load(case_file)]);
        let mut session = probe.connect().await.unwrap().session;
        session.list_folders().await.unwrap()
    };
    let mut connector = Scripted::new(vec![imap_fake::load(case_file)]);
    let planned = harness
        .plan(&mut connector)
        .await
        .unwrap_or_else(|error| panic!("{case_file}: {error}"));
    assert!(planned.commands.read_only, "{case_file}");
    let plan = planned.plan;
    let selectable: Vec<_> = listed.folders.iter().filter(|folder| folder.selectable).collect();
    assert_eq!(
        plan.folders.len(),
        selectable.len(),
        "{case_file}: every folder that can be opened is planned"
    );
    for (planned, listed) in plan.folders.iter().zip(&selectable) {
        assert_eq!(
            planned.wire_name_hex,
            listed.wire_name.to_hex(),
            "{case_file}: exact wire bytes (LG-6)"
        );
        assert_eq!(planned.display_name, listed.display_name, "{case_file}");
    }
    assert_eq!(
        plan.skipped_folders
            .iter()
            .filter(|folder| folder.reason == "not_selectable")
            .count(),
        listed.folders.len() - selectable.len(),
        "{case_file}: a parent that holds no mail is not opened (IM-8)"
    );

    let mut connector = Scripted::new(vec![plain_server()]);
    let (end, report) = harness.run(&mut connector, &plan).await;
    assert_eq!(end, RunEnd::Completed, "{case_file}: {:?}", report.error);
    let reader = FsArchiveReader::open(&harness.archive).unwrap();
    let archived = reader.folders(reader.accounts().unwrap()[0].id()).unwrap();
    assert_eq!(archived.len(), selectable.len(), "{case_file}");
    for (stored, listed) in archived.iter().zip(&selectable) {
        assert_eq!(
            stored.wire_name, listed.wire_name,
            "{case_file}: the archive keeps the exact wire bytes"
        );
        assert_eq!(stored.display_name, listed.display_name, "{case_file}");
        assert_eq!(stored.delimiter, listed.delimiter, "{case_file}");
    }
    (harness, plan, report)
}

#[tokio::test]
async fn cases_07_08_09_and_21_folder_names_in_odd_encodings_keep_their_bytes_into_the_archive() {
    for case in [
        "07-list-8bit-quoted-name.imap",
        "08-list-8bit-atom-name.imap",
        "09-list-invalid-mutf7.imap",
        "21-list-raw-utf8-name.imap",
    ] {
        let (_, plan, _) = folders_reach_the_archive(case).await;
        assert!(!plan.folders.is_empty(), "{case}");
    }
    // Case 07 is a Latin-1 name: the byte 0xE9 is in the archive as it came.
    let (harness, _, _) = folders_reach_the_archive("07-list-8bit-quoted-name.imap").await;
    let reader = FsArchiveReader::open(&harness.archive).unwrap();
    let folders = reader.folders(reader.accounts().unwrap()[0].id()).unwrap();
    assert!(folders.iter().any(|folder| folder.wire_name.as_bytes().contains(&0xe9)));
}

#[tokio::test]
async fn cases_17_24_31_and_32_odd_listings_are_planned_and_backed_up() {
    for case in [
        "17-list-nil-delimiter-noselect.imap",
        "24-xlist-roles.imap",
        "31-list-literal-duplicate-and-root.imap",
        "32-dovecot-special-use-list.imap",
    ] {
        folders_reach_the_archive(case).await;
    }
}

/// The case with a folder listing scripted in front of its `C:` line that
/// starts with `before`, because a backup lists folders first.
fn with_listing_before(case: &Script, before: &str) -> Script {
    let at = case
        .steps
        .iter()
        .position(|step| matches!(step, Step::Expect(text) if text.starts_with(before)))
        .unwrap();
    let mut steps = case.steps[..at].to_vec();
    steps.extend([expect("LIST"), send("* LIST () \"/\" INBOX"), send("{tag} OK listed")]);
    steps.extend(case.steps[at..].iter().cloned());
    Script {
        scenario: case.scenario.clone(),
        expect_body: None,
        steps,
    }
}

#[tokio::test]
async fn case_15_a_namespace_answer_is_understood_by_the_planner() {
    let harness = Harness::new();
    let mut connector = Scripted::new(vec![imap_fake::load("15-namespace-dovecot.imap")]);
    let planned = harness.plan(&mut connector).await.unwrap();
    assert!(planned.commands.sent.iter().any(|entry| entry.command == "NAMESPACE"));
    assert!(planned.commands.read_only);
}

#[tokio::test]
async fn case_23_a_uidvalidity_of_zero_is_planned_as_sent_and_recorded() {
    let harness = Harness::new();
    let case = with_listing_before(&imap_fake::load("23-uidvalidity-zero.imap"), "EXAMINE");
    let mut connector = Scripted::new(vec![case]);
    let planned = harness.plan(&mut connector).await.unwrap();
    assert_eq!(planned.plan.folders.len(), 1);
    assert_eq!(
        planned.plan.folders[0].epoch,
        Some(0),
        "kept as the server sent it (LG-7)"
    );
    assert!(
        planned
            .quirks
            .iter()
            .any(|quirk| quirk.kind == "mailbox_number_recovered"),
        "{:?}",
        planned.quirks
    );
}

#[tokio::test]
async fn case_26_one_unreadable_response_in_an_inventory_does_not_fail_the_plan() {
    let harness = Harness::new();
    let case = with_listing_before(&imap_fake::load("26-inventory-one-bad-response.imap"), "EXAMINE");
    let mut connector = Scripted::new(vec![case]);
    let planned = harness.plan(&mut connector).await.unwrap();
    let inbox = &planned.plan.folders[0];
    assert_eq!(inbox.uids, "2:3,5,8", "all four messages are in the captured inventory");
    assert_eq!(inbox.messages_to_fetch, 4);
    // One message's response could not be read: it has no announced size,
    // and that is said, not hidden.
    assert_eq!(inbox.messages_without_size, 1);
    assert_eq!(
        inbox.messages_over_limit, 1,
        "the one announced as 4 GB is flagged before the run"
    );
    assert!(planned.plan.skipped_folders.is_empty());
    assert!(
        planned.quirks.iter().any(|quirk| quirk.kind == "fetch_unreadable"),
        "{:?}",
        planned.quirks
    );
    assert!(
        planned
            .plan
            .warnings
            .iter()
            .any(|warning| warning.code == "messages_over_limit")
    );
}

#[tokio::test]
async fn case_27_a_server_that_forbids_password_sign_in_stops_the_backup_and_gets_no_password() {
    let harness = Harness::new();
    let mut connector = Scripted::new(vec![imap_fake::load("27-logindisabled.imap")]);
    let error = harness.plan(&mut connector).await.unwrap_err();
    assert!(
        matches!(&error, BackupError::Source(failure) if failure.class == FailureClass::Auth),
        "{error}"
    );
    assert!(error.to_string().contains("LOGINDISABLED"), "{error}");
    assert!(
        connector.client_lines().iter().all(|line| !line.contains(PASSWORD)),
        "the password was not sent"
    );
    assert_eq!(connector.servers.len(), 1, "a refused sign-in is not tried again");
    assert!(!harness.archive.exists());
}

#[tokio::test]
async fn case_28_cram_md5_signs_a_backup_in_without_sending_the_password() {
    let harness = Harness::new();
    let mut connector = Scripted::new(vec![imap_fake::load("28-authenticate-cram-md5.imap")]);
    // An unencrypted link: CRAM-MD5 is preferred where it is offered (SEC-8).
    connector.choice = MechanismChoice::Auto { link_encrypted: false };
    let planned = harness.plan(&mut connector).await.unwrap();
    assert!(planned.commands.read_only);
    assert!(connector.client_lines().iter().all(|line| !line.contains(PASSWORD)));
}

#[tokio::test]
async fn case_29_a_preauthenticated_connection_is_planned_without_credentials() {
    let harness = Harness::new();
    let case = with_listing_before(&imap_fake::load("29-preauth-greeting.imap"), "EXAMINE");
    let mut connector = Scripted::new(vec![case]);
    let planned = harness.plan(&mut connector).await.unwrap();
    assert_eq!(planned.plan.folders.len(), 1);
    assert!(
        planned.quirks.iter().any(|quirk| quirk.kind == "pre_authenticated"),
        "{:?}",
        planned.quirks
    );
    let lines = connector.client_lines();
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("LOGIN") && !line.contains(PASSWORD)),
        "{lines:?}"
    );
}

/// Where each corpus file is covered. A file that is in neither list fails
/// this test, so adding a case means deciding where backup meets it.
#[test]
fn every_corpus_case_is_met_by_a_backup_or_is_named_as_not_backups_to_meet() {
    const MET_HERE: &[&str] = &[
        "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15", "16", "17", "21",
        "23", "24", "25", "26", "27", "28", "29", "31", "32", "33",
    ];
    // 18, 19, 20: answers to APPEND. A backup never writes to a server.
    // 22, 30: XOAUTH2 sign-in. A Microsoft account stops before sign-in
    // until OAuth exists (M5); the adapter's own corpus test covers the
    // exchange.
    const NOT_BACKUPS: &[&str] = &["18", "19", "20", "22", "30"];
    let source = include_str!("backup_quirks.rs");
    for file in imap_fake::corpus_files() {
        let number = &file[..2];
        let met = MET_HERE.contains(&number);
        let excluded = NOT_BACKUPS.contains(&number);
        assert!(met ^ excluded, "{file} is not accounted for in backup_quirks.rs");
        if met {
            assert!(
                source.contains(&format!("\"{file}\"")),
                "{file} is listed as met but no test loads it"
            );
        }
    }
}
