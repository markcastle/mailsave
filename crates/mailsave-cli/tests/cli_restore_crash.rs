//! Killing `mailsave restore` at the two moments that matter for a
//! duplicate (acceptance test A10, for the restore pipeline):
//!
//! - after MailSave wrote down that it is about to send a message, and
//!   before it sent it (the message is **not** at the destination);
//! - after the destination accepted a message, and before MailSave wrote
//!   that down (the message **is** at the destination).
//!
//! From the record alone the two look the same: an intent with no
//! outcome. Each time the real program is stopped with a real `SIGKILL`,
//! and then continuing the job, or running the restore again, must leave
//! every message at the destination exactly once.
//!
//! The moment is chosen with the engine's test-only stopping points
//! (`mailsave_core::backup::hooks`), which exist only with the
//! `test-hooks` cargo feature. So this file is only built and run with:
//!
//! ```text
//! cargo test -p mailsave-cli --features test-hooks --test cli_restore_crash
//! ```
//!
//! CI runs exactly that. Unix only: the kill is `SIGKILL`.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;
mod support;

use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mini_imap::{Messages, MiniFolder, MiniServer, generated_message};
use support::Mailsave;

const PASSWORD: &str = "synthetic-pass";
const BODY_BYTES: usize = 2_000;
const INBOX: u32 = 6;
const OTHER: u32 = 3;

struct Setup {
    mailsave: Mailsave,
    _old: MiniServer,
    new: MiniServer,
    dir: tempfile::TempDir,
}

impl Setup {
    /// A source that has been backed up, and an empty destination.
    fn new() -> Self {
        let old = MiniServer::start(vec![
            MiniFolder::generated("INBOX", INBOX, BODY_BYTES),
            MiniFolder::generated("Other", OTHER, BODY_BYTES),
        ]);
        let new = MiniServer::start(vec![MiniFolder::new("INBOX", Vec::new())]);
        new.enable_uidplus();
        let mailsave = Mailsave::new();
        for (name, server) in [("Old", &old), ("New", &new)] {
            let added = mailsave.run(&[
                "accounts",
                "add",
                "--name",
                name,
                "--host",
                "127.0.0.1",
                "--port",
                &server.port().to_string(),
                "--username",
                "anna",
                "--security",
                "plaintext",
                "--accept-plaintext-risk",
                "--do-not-save-password",
            ]);
            assert_eq!(added.code, 0, "{added:?}");
        }
        let setup = Self {
            mailsave,
            _old: old,
            new,
            dir: tempfile::tempdir().unwrap(),
        };
        let backed_up = setup
            .mailsave
            .run_with_password(&["backup", "Old", "--archive", &setup.archive()], PASSWORD);
        assert_eq!(backed_up.code, 0, "{backed_up:?}");
        setup
    }

    fn archive(&self) -> String {
        self.dir.path().join("Old.mailarc").to_string_lossy().into_owned()
    }

    /// Runs a restore that stops at `point`, then kills it with SIGKILL.
    /// Returns the interrupted job's ID.
    fn restore_killed_at(&self, point: &str) -> String {
        let hold_file = self.dir.path().join(format!("held-{}", point.replace(':', "-")));
        let mut child = Command::new(env!("CARGO_BIN_EXE_mailsave"))
            .arg("--data-dir")
            .arg(self.mailsave.data_dir())
            .args(["restore", &self.archive(), "--to", "New", "--password-stdin"])
            .env("MAILSAVE_TEST_HOLD_AT", point)
            .env("MAILSAVE_TEST_HOLD_FILE", &hold_file)
            .env_remove("MAILSAVE_DATA_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{PASSWORD}\n").as_bytes())
            .unwrap();
        let started = Instant::now();
        while !hold_file.exists() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "the program ended before reaching {point}"
            );
            assert!(started.elapsed() < Duration::from_secs(60), "{point} was never reached");
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert_eq!(status.signal(), Some(9), "the program was killed with SIGKILL");

        // The job is shown as interrupted and can be continued; its
        // report claims nothing it does not know.
        let jobs = self.mailsave.run(&["jobs", "list", "--json"]).json();
        let job = jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["kind"] == "restore" && job["state"] == "interrupted")
            .unwrap_or_else(|| panic!("no interrupted restore in {jobs}"))
            .clone();
        assert_eq!(job["resumable"], true);
        let id = job["id"].as_str().unwrap().to_owned();
        let report = self.mailsave.run(&["report", &id, "--format", "json"]);
        assert_eq!(report.code, 0, "{report:?}");
        let report: serde_json::Value = serde_json::from_str(&report.stdout).unwrap();
        assert_eq!(report["outcome"], "interrupted");
        assert_eq!(
            report["totals"]["unresolved"], 1,
            "the open intent is unresolved: {report}"
        );
        assert_eq!(report["verification"]["fullyVerified"], false);
        id
    }

    /// Every destination message as (folder, bytes), sorted.
    fn delivered(&self) -> Vec<(String, Vec<u8>)> {
        let mut all = self.new.edit(|folders| {
            let mut all = Vec::new();
            for folder in folders.iter() {
                if let Messages::List(messages) = &folder.messages {
                    for message in messages {
                        all.push((folder.name.clone(), message.bytes.clone()));
                    }
                }
            }
            all
        });
        all.sort();
        all
    }

    fn assert_everything_exactly_once(&self) {
        let mut expected = Vec::new();
        for (folder, count) in [("INBOX", INBOX), ("Other", OTHER)] {
            for uid in 1..=count {
                expected.push((folder.to_owned(), generated_message(uid, BODY_BYTES)));
            }
        }
        expected.sort();
        assert_eq!(self.delivered(), expected, "nothing lost, nothing twice");
        assert_eq!(
            self.new.commands_outside_the_destination_rule(),
            Vec::<String>::new(),
            "the destination was only read, given folders and given messages"
        );
    }
}

#[test]
fn killed_before_the_upload_left_and_continued() {
    let setup = Setup::new();
    // Two messages are done; the third is announced and was never sent.
    let job = setup.restore_killed_at("restore_before_append:3");
    assert_eq!(setup.new.appended(), 2);
    let resumed = setup
        .mailsave
        .run_with_password(&["jobs", "resume", &job, "--json"], PASSWORD);
    assert_eq!(resumed.code, 0, "{resumed:?}");
    let resumed = resumed.json();
    assert_eq!(resumed["job"]["id"], job.as_str());
    assert_eq!(resumed["job"]["state"], "completed");
    let totals = &resumed["report"]["totals"];
    assert_eq!(totals["added"], u64::from(INBOX + OTHER), "{resumed}");
    assert_eq!(
        (totals["adopted"].as_u64(), totals["unresolved"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(setup.new.appended(), INBOX + OTHER);
    setup.assert_everything_exactly_once();
}

#[test]
fn killed_after_the_destination_took_the_message_and_continued() {
    let setup = Setup::new();
    // The third message is at the destination; MailSave never wrote down
    // that the server said yes.
    let job = setup.restore_killed_at("restore_after_append:3");
    assert_eq!(setup.new.appended(), 3);
    let resumed = setup
        .mailsave
        .run_with_password(&["jobs", "resume", &job, "--json"], PASSWORD);
    assert_eq!(resumed.code, 1, "done, with the adoption to read about: {resumed:?}");
    let resumed = resumed.json();
    assert_eq!(resumed["job"]["state"], "completed_with_warnings");
    let totals = &resumed["report"]["totals"];
    assert_eq!(totals["adopted"], 1, "{resumed}");
    assert_eq!(totals["added"], u64::from(INBOX + OTHER) - 1);
    assert_eq!(
        setup.new.appended(),
        INBOX + OTHER,
        "the third message was not sent again"
    );
    setup.assert_everything_exactly_once();
}

#[test]
fn killed_either_way_and_restored_again_as_a_new_job() {
    for (point, at_destination) in [("restore_before_append:4", 3), ("restore_after_append:4", 4)] {
        let setup = Setup::new();
        setup.restore_killed_at(point);
        assert_eq!(setup.new.appended(), at_destination, "{point}");
        let again = setup
            .mailsave
            .run_with_password(&["restore", &setup.archive(), "--to", "New", "--json"], PASSWORD);
        assert!(again.code == 0 || again.code == 1, "{point}: {again:?}");
        assert_eq!(setup.new.appended(), INBOX + OTHER, "{point}");
        setup.assert_everything_exactly_once();
    }
}

#[test]
fn killed_twice_in_a_row_still_ends_with_every_message_once() {
    let setup = Setup::new();
    setup.restore_killed_at("restore_after_append:2");
    // The second kill is in a new job, which first adopts what the first
    // left behind.
    let jobs_before = setup.mailsave.run(&["jobs", "list", "--json"]).json();
    assert_eq!(jobs_before["jobs"].as_array().unwrap().len(), 2);
    let mut child = Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .arg("--data-dir")
        .arg(setup.mailsave.data_dir())
        .args(["restore", &setup.archive(), "--to", "New", "--password-stdin"])
        .env("MAILSAVE_TEST_HOLD_AT", "restore_before_append:2")
        .env("MAILSAVE_TEST_HOLD_FILE", setup.dir.path().join("held-second"))
        .env_remove("MAILSAVE_DATA_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{PASSWORD}\n").as_bytes())
        .unwrap();
    let started = Instant::now();
    while !setup.dir.path().join("held-second").exists() {
        assert!(child.try_wait().unwrap().is_none(), "the second run ended early");
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let last = setup
        .mailsave
        .run_with_password(&["restore", &setup.archive(), "--to", "New"], PASSWORD);
    assert!(last.code == 0 || last.code == 1, "{last:?}");
    setup.assert_everything_exactly_once();
}

/// Runs `mailsave migrate --direct` with a spool that holds two of the
/// test messages, holds it at `point` and kills it with SIGKILL.
fn direct_migration_killed_at(setup: &Setup, point: &str) {
    let hold_file = setup
        .dir
        .path()
        .join(format!("held-direct-{}", point.replace(':', "-")));
    let mut child = Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .arg("--data-dir")
        .arg(setup.mailsave.data_dir())
        .args([
            "migrate",
            "Old",
            "New",
            "--direct",
            "--spool-size",
            "4K",
            "--password-stdin",
        ])
        .env("MAILSAVE_TEST_HOLD_AT", point)
        .env("MAILSAVE_TEST_HOLD_FILE", &hold_file)
        .env_remove("MAILSAVE_DATA_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{PASSWORD}\n{PASSWORD}\n").as_bytes())
        .unwrap();
    let started = Instant::now();
    while !hold_file.exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "the program ended before reaching {point}"
        );
        assert!(started.elapsed() < Duration::from_secs(60), "{point} was never reached");
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), Some(9), "the program was killed with SIGKILL");
}

/// A direct migration is killed at each moment that matters, in its
/// fetching half and in its delivering half, in a round after the first
/// (A10 for direct mode). Running the same command again must end with
/// every message at the destination exactly once and nothing left on
/// this computer.
#[test]
fn a_direct_migration_killed_at_any_moment_is_finished_by_running_it_again() {
    for point in [
        // Fetching, round two: the message file is written, its index
        // entry is not; then both are.
        "after_object_write:3",
        "after_index_commit:3",
        // Delivering, round two: announced and not sent; sent and not
        // written down.
        "restore_before_append:3",
        "restore_after_append:3",
    ] {
        let setup = Setup::new();
        direct_migration_killed_at(&setup, point);
        let again = setup.mailsave.run_with_stdin(
            &[
                "migrate",
                "Old",
                "New",
                "--direct",
                "--spool-size",
                "4K",
                "--password-stdin",
                "--json",
            ],
            &format!("{PASSWORD}\n{PASSWORD}\n"),
        );
        assert!(again.code == 0 || again.code == 1, "{point}: {again:?}");
        let value = again.json();
        assert_eq!(value["end"], "finished", "{point}: {value}");
        assert_eq!(value["totals"]["unresolved"], 0, "{point}: {value}");
        assert_eq!(value["totals"]["failed"], 0, "{point}: {value}");
        setup.assert_everything_exactly_once();
        assert_eq!(setup.new.appended(), INBOX + OTHER, "{point}: nothing was sent twice");
        assert_eq!(value["spool"]["keptMessages"], 0, "{point}: {value}");
    }
}
