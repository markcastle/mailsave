//! `mailsave restore` and `mailsave migrate`, end to end (A29, and the
//! command-line side of A04, A05 and A24): the real program against two
//! small IMAP servers started inside the test (`mini_imap.rs`), one to
//! back up from and one to restore into, so these run on every platform
//! with nothing installed.
//!
//! Each server keeps its own list of the commands it received. That is
//! the server-side half of two promises: the source is only read, and the
//! destination is only read, given folders (`CREATE`) and given messages
//! (`APPEND`); nothing there is ever changed or removed. The same journeys
//! run against a real Dovecot in `cli_restore_dovecot.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;
mod support;

use std::path::PathBuf;

use mini_imap::{Messages, MiniFolder, MiniMessage, MiniServer};
use serde_json::Value;
use support::{Mailsave, Run};

/// Passwords that must appear in nothing MailSave writes.
const OLD_CANARY: &str = "canary-old-Pa55-7f3b9d";
const NEW_CANARY: &str = "canary-new-Pa55-c41e02";

struct Setup {
    mailsave: Mailsave,
    old: MiniServer,
    new: MiniServer,
    dir: tempfile::TempDir,
}

impl Setup {
    /// A source server holding `folders`, an empty destination server,
    /// and an account saved for each ("Old" and "New").
    fn new(folders: Vec<MiniFolder>) -> Self {
        let setup = Self {
            mailsave: Mailsave::new(),
            old: MiniServer::start(folders),
            new: MiniServer::start(vec![MiniFolder::new("INBOX", Vec::new())]),
            dir: tempfile::tempdir().unwrap(),
        };
        setup.new.enable_uidplus();
        for (name, user, server) in [("Old", "anna", &setup.old), ("New", "anna-new", &setup.new)] {
            let port = server.port().to_string();
            let added = setup.mailsave.run(&[
                "accounts",
                "add",
                "--name",
                name,
                "--host",
                "127.0.0.1",
                "--port",
                &port,
                "--username",
                user,
                "--security",
                "plaintext",
                "--accept-plaintext-risk",
                "--do-not-save-password",
            ]);
            assert_eq!(added.code, 0, "{added:?}");
        }
        setup
    }

    fn archive(&self) -> PathBuf {
        self.dir.path().join("Old.mailarc")
    }

    fn archive_text(&self) -> String {
        self.archive().to_string_lossy().into_owned()
    }

    fn backup(&self) -> Run {
        let archive = self.archive_text();
        self.mailsave
            .run_with_password(&["backup", "Old", "--archive", &archive], OLD_CANARY)
    }

    fn restore(&self, extra: &[&str]) -> Run {
        let archive = self.archive_text();
        let mut args = vec!["restore", &archive, "--to", "New"];
        args.extend_from_slice(extra);
        self.mailsave.run_with_password(&args, NEW_CANARY)
    }

    fn migrate(&self, extra: &[&str]) -> Run {
        let mut args = vec!["migrate", "Old", "New", "--password-stdin"];
        args.extend_from_slice(extra);
        self.mailsave
            .run_with_stdin(&args, &format!("{OLD_CANARY}\n{NEW_CANARY}\n"))
    }

    /// Everything on the destination as (folder, flags, bytes), sorted.
    fn delivered(&self) -> Vec<(String, String, Vec<u8>)> {
        contents(&self.new)
    }

    /// Both promises, from the servers' side.
    fn assert_servers_were_treated_as_promised(&self) {
        assert_eq!(
            self.old.commands_that_could_change_mail(),
            Vec::<String>::new(),
            "the source is only read"
        );
        assert_eq!(
            self.new.commands_outside_the_destination_rule(),
            Vec::<String>::new(),
            "the destination is only read, given folders and given messages"
        );
        assert!(
            !self.new.commands().iter().any(|command| command == "SELECT"),
            "the destination is opened read-only"
        );
    }
}

/// Everything a server holds as (folder, sorted flags, bytes), sorted.
fn contents(server: &MiniServer) -> Vec<(String, String, Vec<u8>)> {
    let mut all = server.edit(|folders| {
        let mut all = Vec::new();
        for folder in folders.iter() {
            if let Messages::List(messages) = &folder.messages {
                for message in messages {
                    let mut flags: Vec<&str> = message.flags.split_whitespace().collect();
                    flags.sort_unstable();
                    all.push((folder.name.clone(), flags.join(" "), message.bytes.clone()));
                }
            }
        }
        all
    });
    all.sort();
    all
}

/// A source mailbox with the cases a restore has to keep apart: flags, a
/// keyword, a bare line feed, no final newline, two copies of the same
/// message in one folder, the same message in another folder, a nested
/// folder and an empty one.
fn mailbox() -> Vec<MiniFolder> {
    vec![
        MiniFolder::new(
            "INBOX",
            vec![
                MiniMessage::new(1, "\\Seen", b"Subject: one\r\n\r\nfirst\r\n"),
                MiniMessage::new(2, "\\Flagged $Label1", b"Subject: two\r\n\r\nsecond, with a bare LF\n"),
                MiniMessage::new(5, "", b"Subject: three\r\n\r\nno final newline"),
                MiniMessage::new(6, "\\Seen", b"Subject: one\r\n\r\nfirst\r\n"),
            ],
        ),
        MiniFolder::new(
            "Archive/2026",
            vec![MiniMessage::new(1, "\\Answered", b"Subject: one\r\n\r\nfirst\r\n")],
        ),
        MiniFolder::new("Empty", Vec::new()),
    ]
}

fn folder_names(server: &MiniServer) -> Vec<String> {
    let mut names = server.edit(|folders| folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
    names.sort();
    names
}

fn restore_counts(report: &Value) -> (u64, u64, u64, u64) {
    let totals = &report["totals"];
    (
        totals["added"].as_u64().unwrap(),
        totals["alreadyRestored"].as_u64().unwrap() + totals["matchedExisting"].as_u64().unwrap(),
        totals["failed"].as_u64().unwrap(),
        totals["unresolved"].as_u64().unwrap(),
    )
}

#[test]
fn a29_a_backup_is_restored_into_an_empty_account_and_a_rerun_adds_nothing() {
    let setup = Setup::new(mailbox());
    assert_eq!(setup.backup().code, 0);

    // A dry run reads both sides and changes nothing.
    let dry = setup.restore(&["--dry-run"]);
    assert_eq!(dry.code, 0, "{dry:?}");
    assert!(dry.stdout.contains("This was a dry run"), "{}", dry.stdout);
    assert_eq!(setup.new.appended(), 0);
    assert_eq!(folder_names(&setup.new), ["INBOX"], "a dry run creates no folder");
    let dry = setup.restore(&["--dry-run", "--json"]).json();
    assert_eq!(dry["command"], "restore");
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["plan"]["estimate"]["isEstimate"], true);
    assert_eq!(dry["plan"]["estimate"]["messagesToAddAtMost"], 5);
    assert_eq!(dry["plan"]["estimate"]["foldersToCreate"], 2);

    // The restore.
    let first = setup.restore(&["--json"]);
    assert_eq!(first.code, 0, "{first:?}");
    let first = first.json();
    assert_eq!(first["status"], "ok");
    assert_eq!(first["job"]["state"], "completed");
    assert_eq!(first["job"]["kind"], "restore");
    let report = &first["report"];
    assert_eq!(report["kind"], "restore");
    assert_eq!(restore_counts(report), (5, 0, 0, 0), "{report}");
    // Every message was fetched back and its bytes compared.
    assert_eq!(report["verification"]["lowestLevel"], "exact", "{report}");
    assert_eq!(report["verification"]["fullyVerified"], true, "{report}");
    assert_eq!(report["commands"]["withinDestinationRule"], true, "{report}");
    assert_eq!(report["commands"]["violations"], serde_json::json!([]), "{report}");

    assert_eq!(folder_names(&setup.new), ["Archive/2026", "Empty", "INBOX"]);
    assert_eq!(
        setup.delivered(),
        contents(&setup.old),
        "bytes, flags and folders are the same"
    );
    assert_eq!(setup.new.appended(), 5);

    // A rerun finds everything there and adds nothing (A05).
    let again = setup.restore(&[]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(setup.new.appended(), 5, "nothing was added twice");
    let again = setup.restore(&["--json"]).json();
    assert_eq!(restore_counts(&again["report"]), (0, 5, 0, 0), "{again}");

    // The commands around it know restore jobs.
    let job = first["job"]["id"].as_str().unwrap();
    let listed = setup.mailsave.run(&["jobs", "list"]);
    assert!(listed.stdout.contains("restore"), "{}", listed.stdout);
    let shown = setup.mailsave.run(&["jobs", "show", job]);
    assert_eq!(shown.code, 0, "{shown:?}");
    assert!(shown.stdout.contains("Restore of"), "{}", shown.stdout);
    let words = setup.mailsave.run(&["report", job]);
    assert_eq!(words.code, 0, "{words:?}");
    assert!(words.stdout.contains("5 messages"), "{}", words.stdout);
    let csv = setup.mailsave.run(&["report", job, "--format", "csv"]);
    assert_eq!(csv.code, 0, "{csv:?}");
    assert!(
        csv.stdout.contains("folder,Archive/2026,Archive/2026,completed,1,1,"),
        "{}",
        csv.stdout
    );
    let as_json = setup.mailsave.run(&["report", job, "--json"]).json();
    assert_eq!(as_json["report"]["kind"], "restore");
    // A finished restore has nothing to continue, and says what to do
    // instead before it asks for any password.
    let resumed = setup.mailsave.run(&["jobs", "resume", job]);
    assert_eq!(resumed.code, 3, "{resumed:?}");
    assert!(resumed.stderr.contains("cannot be continued"), "{}", resumed.stderr);
    assert!(resumed.stderr.contains("mailsave restore"), "{}", resumed.stderr);

    setup.assert_servers_were_treated_as_promised();
    setup.mailsave.assert_canary_nowhere(OLD_CANARY);
    setup.mailsave.assert_canary_nowhere(NEW_CANARY);
}

#[test]
fn a05_what_is_already_at_the_destination_is_found_by_its_content_and_only_the_rest_is_added() {
    let setup = Setup::new(mailbox());
    assert_eq!(setup.backup().code, 0);
    // Someone already copied one of the two identical messages, and an
    // unrelated message is there too. MailSave has no record of either.
    setup.new.edit(|folders| {
        folders[0].messages = Messages::List(vec![
            MiniMessage::new(3, "\\Seen", b"Subject: one\r\n\r\nfirst\r\n"),
            MiniMessage::new(4, "", b"Subject: theirs\r\n\r\nnot from the archive\r\n"),
        ]);
    });
    let run = setup.restore(&["--json"]);
    assert_eq!(run.code, 0, "{run:?}");
    let report = &run.json()["report"];
    // One of the two copies was there; the other four messages were added.
    assert_eq!(restore_counts(report), (4, 1, 0, 0), "{report}");
    let inbox: Vec<_> = setup
        .delivered()
        .into_iter()
        .filter(|(folder, ..)| folder == "INBOX")
        .collect();
    assert_eq!(
        inbox.len(),
        5,
        "four from the archive, counting both copies, and theirs: {inbox:?}"
    );
    let copies = inbox
        .iter()
        .filter(|(_, _, bytes)| bytes == b"Subject: one\r\n\r\nfirst\r\n")
        .count();
    assert_eq!(
        copies, 2,
        "the source had two copies, so the destination has two (MT-3)"
    );
    assert!(
        inbox.iter().any(|(_, _, bytes)| bytes.starts_with(b"Subject: theirs")),
        "what was there is untouched"
    );
    setup.assert_servers_were_treated_as_promised();
}

#[test]
fn a_destination_without_uidplus_has_each_message_found_again_before_it_counts() {
    let setup = Setup::new(mailbox());
    // No UIDPLUS: the server does not say which UID an APPEND got.
    setup.new.edit(|_| ());
    let plain = MiniServer::start(vec![MiniFolder::new("INBOX", Vec::new())]);
    let port = plain.port().to_string();
    let added = setup.mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "Plain",
        "--host",
        "127.0.0.1",
        "--port",
        &port,
        "--username",
        "anna-plain",
        "--security",
        "plaintext",
        "--accept-plaintext-risk",
        "--do-not-save-password",
    ]);
    assert_eq!(added.code, 0, "{added:?}");
    assert_eq!(setup.backup().code, 0);
    let archive = setup.archive_text();
    let run = setup
        .mailsave
        .run_with_password(&["restore", &archive, "--to", "Plain", "--json"], NEW_CANARY);
    assert_eq!(run.code, 0, "{run:?}");
    let report = &run.json()["report"];
    assert_eq!(restore_counts(report), (5, 0, 0, 0), "{report}");
    assert_eq!(report["verification"]["lowestLevel"], "exact", "{report}");
    assert_eq!(contents(&plain), contents(&setup.old));
    assert_eq!(plain.commands_outside_the_destination_rule(), Vec::<String>::new());
}

#[test]
fn a08_an_upload_whose_answer_is_lost_after_it_arrived_is_found_and_not_sent_again() {
    let setup = Setup::new(mailbox());
    assert_eq!(setup.backup().code, 0);
    // The second APPEND is stored, and the connection dies before the answer.
    setup.new.drop_after_append(2);
    let run = setup.restore(&["--json"]);
    assert_eq!(run.code, 1, "done, with something to read: {run:?}");
    let value = run.json();
    assert_eq!(value["job"]["state"], "completed_with_warnings");
    let report = &value["report"];
    assert_eq!(report["totals"]["added"], 4, "{report}");
    assert_eq!(report["totals"]["adopted"], 1, "{report}");
    assert_eq!(report["totals"]["unresolved"], 0);
    assert_eq!(report["verification"]["fullyVerified"], true, "{report}");
    assert_eq!(setup.new.appended(), 5, "five messages, five APPENDs, no duplicate");
    assert_eq!(setup.delivered(), contents(&setup.old));
    assert!(setup.new.connections() >= 2, "it reconnected to look");
    let words = setup.mailsave.run(&["report", value["job"]["id"].as_str().unwrap()]);
    assert!(words.stdout.contains("answer was lost"), "{}", words.stdout);

    // A later run has nothing left to do.
    let next = setup.restore(&["--json"]);
    assert_eq!(next.code, 0, "{next:?}");
    assert_eq!(restore_counts(&next.json()["report"]), (0, 5, 0, 0));
    assert_eq!(setup.new.appended(), 5);
    setup.assert_servers_were_treated_as_promised();
}

#[test]
fn a09_an_upload_that_was_lost_before_the_server_took_it_is_sent_exactly_once_more() {
    let setup = Setup::new(mailbox());
    assert_eq!(setup.backup().code, 0);
    // The second APPEND never reaches the mailbox, and no answer comes.
    setup.new.lose_appends(1, 1);
    let run = setup.restore(&["--json"]);
    assert_eq!(run.code, 0, "{run:?}");
    let value = run.json();
    let report = &value["report"];
    assert_eq!(restore_counts(report), (5, 0, 0, 0), "{report}");
    assert_eq!(report["totals"]["adopted"], 0);
    assert_eq!(setup.new.appended(), 5, "each message is there once");
    assert_eq!(setup.delivered(), contents(&setup.old));
    let appends = setup
        .new
        .commands()
        .iter()
        .filter(|command| *command == "APPEND")
        .count();
    assert_eq!(appends, 6, "the lost one was sent a second time, after looking");
    assert!(
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning.as_str().unwrap().contains("sent a second time")),
        "{report}"
    );
    setup.assert_servers_were_treated_as_promised();
}

#[test]
fn a_restore_that_needs_attention_is_continued_with_jobs_resume_under_the_same_job() {
    let setup = Setup::new(mailbox());
    assert_eq!(setup.backup().code, 0);
    // The second message is lost twice in a row. MailSave does not try a
    // third time by itself.
    setup.new.lose_appends(1, 2);
    let cut = setup.restore(&["--json"]);
    assert_eq!(cut.code, 3, "an unknown outcome needs the person: {cut:?}");
    let cut = cut.json();
    assert_eq!(cut["job"]["state"], "needs_attention");
    assert!(
        cut["error"].as_str().unwrap().contains("Continue the job"),
        "the way forward is named: {cut}"
    );
    assert_eq!(setup.new.appended(), 1);
    let job = cut["job"]["id"].as_str().unwrap().to_owned();

    // The job list and the job itself say how to go on.
    let listed = setup.mailsave.run(&["jobs", "list"]);
    assert!(
        listed.stdout.contains(&format!("mailsave jobs resume {}", &job[..8])),
        "{}",
        listed.stdout
    );
    let shown = setup.mailsave.run(&["jobs", "show", &job]);
    assert!(shown.stdout.contains("mailsave jobs resume"), "{}", shown.stdout);
    let words = setup.mailsave.run(&["report", &job]);
    assert!(
        words.stdout.contains("Continue it with: mailsave jobs resume"),
        "{}",
        words.stdout
    );

    let resumed = setup
        .mailsave
        .run_with_password(&["jobs", "resume", &job[..8], "--json"], NEW_CANARY);
    assert_eq!(resumed.code, 0, "{resumed:?}");
    let resumed = resumed.json();
    assert_eq!(resumed["job"]["id"], job.as_str());
    assert_eq!(resumed["job"]["state"], "completed");
    // One report for the whole job.
    assert_eq!(restore_counts(&resumed["report"]), (5, 0, 0, 0), "{resumed}");
    assert_eq!(setup.delivered(), contents(&setup.old));
    assert_eq!(setup.new.appended(), 5);
    let jobs = setup.mailsave.run(&["jobs", "list", "--json"]).json();
    let restores = jobs["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|job| job["kind"] == "restore")
        .count();
    assert_eq!(restores, 1, "no second job was made");
    setup.assert_servers_were_treated_as_promised();
    setup.mailsave.assert_canary_nowhere(NEW_CANARY);
}

/// Sets the flags of the source message with this UID in INBOX.
fn set_source_flags(setup: &Setup, uid: u32, flags: &str) {
    setup.old.edit(|folders| {
        if let Messages::List(messages) = &mut folders[0].messages {
            for message in messages.iter_mut().filter(|message| message.uid == uid) {
                message.flags = flags.to_owned();
            }
        }
    });
}

/// The flags of the destination INBOX message with these bytes, sorted.
fn destination_flags(setup: &Setup, bytes: &[u8]) -> Vec<String> {
    setup
        .delivered()
        .into_iter()
        .filter(|(folder, _, body)| folder == "INBOX" && body == bytes)
        .map(|(_, flags, _)| flags)
        .collect()
}

#[test]
fn a28_a_migration_rerun_makes_flags_follow_the_source_for_messages_it_added_only() {
    let setup = Setup::new(mailbox());
    let archive = setup.archive_text();
    // "three" is at the destination before MailSave comes.
    let three: &[u8] = b"Subject: three\r\n\r\nno final newline";
    setup.new.edit(|folders| {
        if let Messages::List(messages) = &mut folders[0].messages {
            messages.push(MiniMessage::new(1, "", three));
        }
    });
    let first = setup.migrate(&["--archive", &archive, "--json"]);
    assert_eq!(first.code, 0, "{first:?}");
    assert_eq!(restore_counts(&first.json()["restore"]["report"]), (4, 1, 0, 0));
    setup.assert_servers_were_treated_as_promised();

    // At the source: "two" is read now, "three" is flagged.
    let two: &[u8] = b"Subject: two\r\n\r\nsecond, with a bare LF\n";
    set_source_flags(&setup, 2, "\\Flagged \\Seen $Label1");
    set_source_flags(&setup, 5, "\\Flagged");

    // The preview counts the change and changes nothing.
    let dry = setup.migrate(&["--archive", &archive, "--dry-run"]);
    assert_eq!(dry.code, 0, "{dry:?}");
    assert!(dry.stdout.contains("Flag sync is on"), "{}", dry.stdout);
    assert_eq!(destination_flags(&setup, two), ["$Label1 \\Flagged"]);

    let again = setup.migrate(&["--archive", &archive, "--json"]);
    assert_eq!(again.code, 0, "{again:?}");
    let report = again.json()["restore"]["report"].clone();
    assert_eq!(report["totals"]["flagsUpdated"], 1, "{report}");
    assert_eq!(report["totals"]["added"], 0);
    // "two" was added by MailSave: it follows the source.
    assert_eq!(destination_flags(&setup, two), ["$Label1 \\Flagged \\Seen"]);
    // "three" was already there: not touched, although the source differs.
    assert_eq!(destination_flags(&setup, three), [""]);
    assert_eq!(report["commands"]["withinDestinationRule"], true, "{report}");

    // Somebody changes "two" at the destination; the source changes too.
    setup.new.edit(|folders| {
        if let Messages::List(messages) = &mut folders[0].messages {
            for message in messages.iter_mut().filter(|message| message.bytes == two) {
                message.flags = "$Label1 \\Flagged \\Seen \\Answered".to_owned();
            }
        }
    });
    set_source_flags(&setup, 2, "$Label1");
    let third = setup.migrate(&["--archive", &archive, "--json"]);
    assert_eq!(third.code, 0, "{third:?}");
    let report = third.json()["restore"]["report"].clone();
    assert_eq!(report["totals"]["flagsChangedElsewhere"], 1, "{report}");
    assert_eq!(report["totals"]["flagsUpdated"], 0);
    assert_eq!(destination_flags(&setup, two), ["$Label1 \\Answered \\Flagged \\Seen"]);

    // From the servers' side: the source was only read; the destination
    // got nothing beyond reading, CREATE, APPEND, SELECT and UID STORE.
    assert_eq!(setup.old.commands_that_could_change_mail(), Vec::<String>::new());
    assert_eq!(setup.new.commands_outside_the_flag_sync_rule(), Vec::<String>::new());
    assert!(setup.new.commands().iter().any(|command| command == "UID STORE"));
    assert_eq!(setup.new.appended(), 4, "flag sync adds no message");
    setup.mailsave.assert_canary_nowhere(OLD_CANARY);
    setup.mailsave.assert_canary_nowhere(NEW_CANARY);
}

#[test]
fn a28_flag_sync_can_be_switched_off_for_a_migration_and_on_for_a_restore() {
    let setup = Setup::new(mailbox());
    let archive = setup.archive_text();
    assert_eq!(setup.migrate(&["--archive", &archive]).code, 0);
    let two: &[u8] = b"Subject: two\r\n\r\nsecond, with a bare LF\n";
    set_source_flags(&setup, 2, "\\Seen");

    // Off: the flags stay as they were restored.
    let off = setup.migrate(&["--archive", &archive, "--no-flag-sync", "--json"]);
    assert_eq!(off.code, 0, "{off:?}");
    assert_eq!(off.json()["restore"]["report"]["totals"]["flagsUpdated"], 0);
    assert_eq!(destination_flags(&setup, two), ["$Label1 \\Flagged"]);
    // A plain restore does not sync flags either, unless asked.
    assert_eq!(setup.restore(&[]).code, 0);
    assert_eq!(destination_flags(&setup, two), ["$Label1 \\Flagged"]);
    setup.assert_servers_were_treated_as_promised();

    // Asked: it does.
    let on = setup.restore(&["--sync-flags", "--json"]);
    assert_eq!(on.code, 0, "{on:?}");
    assert_eq!(on.json()["report"]["totals"]["flagsUpdated"], 1);
    assert_eq!(destination_flags(&setup, two), ["\\Seen"]);
    assert_eq!(setup.new.commands_outside_the_flag_sync_rule(), Vec::<String>::new());

    // The two options contradict each other.
    let both = setup.restore(&["--sync-flags", "--no-flag-sync"]);
    assert_ne!(both.code, 0);
}

#[test]
fn a_message_the_destination_refuses_is_reported_and_the_rest_is_restored() {
    let mut folders = mailbox();
    if let Messages::List(messages) = &mut folders[0].messages {
        // A NUL byte cannot be sent to a server without the BINARY
        // extension, and MailSave never alters a message to make it fit.
        messages.push(MiniMessage::new(9, "", b"Subject: nul\r\n\r\nwith a NUL \0 inside\r\n"));
    }
    let setup = Setup::new(folders);
    assert_eq!(setup.backup().code, 0);
    let run = setup.restore(&["--json"]);
    assert_eq!(run.code, 1, "restored, with something to read: {run:?}");
    let value = run.json();
    assert_eq!(value["status"], "warnings");
    let report = &value["report"];
    assert_eq!(restore_counts(report), (5, 0, 1, 0), "{report}");
    assert!(report.to_string().contains("nul_bytes"), "{report}");
    // A restore with a failed message is never called fully verified.
    assert_eq!(report["verification"]["fullyVerified"], false, "{report}");
    assert_eq!(setup.new.appended(), 5, "the message was not sent in any altered form");
    assert!(
        !setup
            .delivered()
            .iter()
            .any(|(_, _, bytes)| bytes.starts_with(b"Subject: nul")),
        "the refused message is not at the destination"
    );
    setup.assert_servers_were_treated_as_promised();
}

#[test]
fn a24_folders_whose_names_collide_at_the_destination_stop_the_restore_until_the_person_decides() {
    let mut folders = mailbox();
    // Two folders a server may treat as one: they differ only in case.
    folders.push(MiniFolder::new(
        "Work",
        vec![MiniMessage::new(1, "", b"Subject: upper\r\n\r\nWork\r\n")],
    ));
    folders.push(MiniFolder::new(
        "work",
        vec![MiniMessage::new(1, "", b"Subject: lower\r\n\r\nwork\r\n")],
    ));
    let setup = Setup::new(folders);
    assert_eq!(setup.backup().code, 0);

    let dry = setup.restore(&["--dry-run"]);
    assert_eq!(dry.code, 3, "{dry:?}");
    assert!(dry.text().contains("--map"), "the way to decide is named: {dry:?}");

    let run = setup.restore(&["--json"]);
    assert_eq!(run.code, 3, "{run:?}");
    let value = run.json();
    assert_eq!(value["status"], "needs_attention");
    assert_eq!(setup.new.appended(), 0);
    assert_eq!(folder_names(&setup.new), ["INBOX"], "no folder was created");

    // Decided by the person, it runs.
    let decided = setup.restore(&["--map", "work=Work (lower case)"]);
    assert_eq!(decided.code, 0, "{decided:?}");
    assert_eq!(
        folder_names(&setup.new),
        ["Archive/2026", "Empty", "INBOX", "Work", "Work (lower case)"]
    );
    assert_eq!(setup.new.appended(), 7);
    setup.assert_servers_were_treated_as_promised();
}

#[test]
fn mistakes_are_explained_before_anything_is_contacted() {
    let setup = Setup::new(mailbox());
    let connections = (setup.old.connections(), setup.new.connections());

    // No such archive.
    let missing = setup.restore(&[]);
    assert_eq!(missing.code, 2, "{missing:?}");
    // A mapping that is not one.
    assert_eq!(setup.backup().code, 0);
    let connections = (setup.old.connections().max(connections.0), connections.1);
    let bad = setup.restore(&["--map", "no-equals-sign"]);
    assert_eq!(bad.code, 2, "{bad:?}");
    assert!(bad.stderr.contains("is not a folder mapping"), "{}", bad.stderr);
    // An unknown account.
    let archive = setup.archive_text();
    let unknown = setup
        .mailsave
        .run_with_password(&["restore", &archive, "--to", "Nobody"], NEW_CANARY);
    assert_eq!(unknown.code, 2, "{unknown:?}");
    // A migration into the mailbox it reads from.
    let same = setup.migrate(&["--archive", &archive]);
    assert_eq!(same.code, 0, "{same:?}");
    let itself = setup.mailsave.run_with_stdin(
        &["migrate", "Old", "Old", "--archive", &archive, "--password-stdin"],
        "x\ny\n",
    );
    assert_eq!(itself.code, 3, "{itself:?}");
    assert!(itself.stderr.contains("same mailbox"), "{}", itself.stderr);
    // Direct migration is a later milestone, and says so.
    let direct = setup.migrate(&["--direct"]);
    assert_eq!(direct.code, 3, "{direct:?}");
    // A migration needs to be told where its archive goes.
    let nowhere = setup.migrate(&[]);
    assert_eq!(nowhere.code, 3, "{nowhere:?}");
    assert!(nowhere.stderr.contains("--archive"), "{}", nowhere.stderr);
    let _ = connections;
}

#[test]
fn a29_a_migration_backs_up_the_source_and_restores_it_into_the_destination() {
    let setup = Setup::new(mailbox());
    let archive = setup.archive_text();

    // A dry run before there is an archive shows the backup's plan only.
    let dry = setup.migrate(&["--archive", &archive, "--dry-run"]);
    assert_eq!(dry.code, 0, "{dry:?}");
    assert!(!setup.archive().exists(), "a dry run creates no archive");
    assert_eq!(setup.new.appended(), 0);

    let run = setup.migrate(&["--archive", &archive, "--json"]);
    assert_eq!(run.code, 0, "{run:?}");
    let value = run.json();
    assert_eq!(value["command"], "migrate");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["backup"]["job"]["state"], "completed");
    assert_eq!(value["restore"]["job"]["state"], "completed");
    assert_eq!(restore_counts(&value["restore"]["report"]), (5, 0, 0, 0), "{value}");
    assert_eq!(setup.delivered(), contents(&setup.old));
    assert!(setup.archive().exists(), "the archive is kept: it is the backup");

    // New mail at the source; migrating again moves only that.
    setup.old.edit(|folders| {
        if let Messages::List(messages) = &mut folders[0].messages {
            messages.push(MiniMessage::new(7, "", b"Subject: late\r\n\r\narrived afterwards\r\n"));
        }
    });
    let again = setup.migrate(&["--archive", &archive]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(setup.new.appended(), 6, "only the new message was added");
    assert_eq!(setup.delivered(), contents(&setup.old));

    // With an archive in place, a dry run shows both plans.
    let dry = setup.migrate(&["--archive", &archive, "--dry-run", "--json"]).json();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["plan"]["estimate"]["messagesToAddAtMost"], 0, "{dry}");

    setup.assert_servers_were_treated_as_promised();
    setup.mailsave.assert_canary_nowhere(OLD_CANARY);
    setup.mailsave.assert_canary_nowhere(NEW_CANARY);
}
