//! Killing `mailsave backup` at chosen moments (acceptance test A10, for
//! the backup pipeline): after a message's bytes are durable but before
//! the index knows them, after the index commit, and in the middle of a
//! folder. Each time the real program is stopped with a real `SIGKILL`,
//! and then the archive must open, verify, and complete on the next run
//! with nothing lost and nothing stored twice.
//!
//! How the moment is chosen: the engine has test-only stopping points
//! (`mailsave_core::backup::hooks`) that exist only when built with the
//! `test-hooks` cargo feature. At the chosen point the program creates a
//! file and waits; this test sees the file and kills the process. So this
//! file is only built and run with:
//!
//! ```text
//! cargo test -p mailsave-cli --features test-hooks --test cli_backup_crash
//! ```
//!
//! CI runs exactly that. A plain `cargo test` does not build it, and
//! `cli_backup.rs` checks that a normal build ignores the hook variables.
//!
//! Unix only: the kill is `SIGKILL`. On Windows `TerminateProcess` would be
//! the equivalent; that has not been run.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;
mod support;

use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mailsave_core::archive::{ArchiveReader, FsArchiveReader};
use mini_imap::{MiniFolder, MiniServer, generated_message};
use support::Mailsave;

const PASSWORD: &str = "synthetic-pass";
const BODY_BYTES: usize = 3_000;
const INBOX: u32 = 8;
const OTHER: u32 = 4;

struct Setup {
    mailsave: Mailsave,
    _server: MiniServer,
    dir: tempfile::TempDir,
}

impl Setup {
    fn new() -> Self {
        let server = MiniServer::start(vec![
            MiniFolder::generated("INBOX", INBOX, BODY_BYTES),
            MiniFolder::generated("Other", OTHER, BODY_BYTES),
        ]);
        let mailsave = Mailsave::new();
        let added = mailsave.run(&[
            "accounts",
            "add",
            "--name",
            "Mini",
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
        Self {
            mailsave,
            _server: server,
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn archive(&self) -> PathBuf {
        self.dir.path().join("Mini.mailarc")
    }

    fn archive_text(&self) -> String {
        self.archive().to_string_lossy().into_owned()
    }

    /// Runs a backup that stops at `point`, then kills it with SIGKILL.
    fn backup_killed_at(&self, point: &str) {
        let hold_file = self.dir.path().join(format!("held-{}", point.replace(':', "-")));
        let mut child = Command::new(env!("CARGO_BIN_EXE_mailsave"))
            .arg("--data-dir")
            .arg(self.mailsave.data_dir())
            .args(["backup", "Mini", "--archive", &self.archive_text(), "--password-stdin"])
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
    }
}

/// Every occurrence as (folder, source UID, bytes).
fn archived(path: &Path) -> Vec<(String, u32, Vec<u8>)> {
    let reader = FsArchiveReader::open(path).unwrap();
    let mut all = Vec::new();
    for account in reader.accounts().unwrap() {
        for folder in reader.folders(account.id()).unwrap() {
            for message in reader.messages(folder.id, None, 100_000).unwrap() {
                let bytes = reader.read_object(&message.object_hash, 1 << 26).unwrap();
                all.push((folder.display_name.clone(), message.source.uid.get(), bytes));
            }
        }
    }
    all.sort();
    all
}

fn everything() -> Vec<(String, u32, Vec<u8>)> {
    let mut all = Vec::new();
    for (folder, count) in [("INBOX", INBOX), ("Other", OTHER)] {
        for uid in 1..=count {
            all.push((folder.to_owned(), uid, generated_message(uid, BODY_BYTES)));
        }
    }
    all.sort();
    all
}

/// Kills a backup at `point`, checks the state the kill left, and returns
/// the interrupted job's ID.
fn kill_and_inspect(setup: &Setup, point: &str, stored_at_kill: u64, orphans: u64) -> String {
    setup.backup_killed_at(point);

    // The archive opens and verifies. An object that was written but not
    // yet indexed is reported as a harmless leftover (exit 1), never as
    // damage.
    let verify = setup.mailsave.run(&["verify", &setup.archive_text(), "--json"]);
    assert_eq!(verify.code, if orphans > 0 { 1 } else { 0 }, "{point}: {verify:?}");
    let verification = &verify.json()["verification"];
    assert_eq!(verification["clean"], true, "{point}");
    assert_eq!(
        verification["orphans"].as_array().unwrap().len() as u64,
        orphans,
        "{point}"
    );

    // Nothing that was committed is lost, and it is exactly right.
    let now = archived(&setup.archive());
    assert_eq!(now.len() as u64, stored_at_kill, "{point}");
    assert!(now.iter().all(|entry| everything().contains(entry)), "{point}");
    // Verify counts distinct messages: the two folders hold some of the
    // same bytes, which are stored once.
    let mut distinct: Vec<&Vec<u8>> = now.iter().map(|entry| &entry.2).collect();
    distinct.sort();
    distinct.dedup();
    assert_eq!(verification["messagesChecked"], distinct.len() as u64, "{point}");

    // The job is shown as interrupted, with a report from the archive.
    let jobs = setup.mailsave.run(&["jobs", "list", "--json"]).json();
    let job = &jobs["jobs"][0];
    assert_eq!(job["state"], "interrupted", "{point}");
    assert_eq!(job["resumable"], true);
    let id = job["id"].as_str().unwrap().to_owned();
    let report = setup.mailsave.run(&["report", &id, "--format", "json"]);
    assert_eq!(report.code, 0, "{report:?}");
    let report: serde_json::Value = serde_json::from_str(&report.stdout).unwrap();
    assert_eq!(report["outcome"], "interrupted");
    assert_eq!(report["totals"]["stored"], stored_at_kill, "{point}");
    assert_eq!(report["archiveComplete"], false);
    assert!(report["verification"].is_null(), "nothing is claimed as verified");

    // The archive says it is incomplete.
    let shown = setup
        .mailsave
        .run(&["archives", "show", &setup.archive_text(), "--json"]);
    assert_eq!(shown.code, 1, "{shown:?}");
    assert_eq!(shown.json()["archive"]["complete"], false);
    id
}

fn assert_complete_exactly_once(setup: &Setup) {
    assert_eq!(archived(&setup.archive()), everything(), "nothing lost, nothing twice");
    let verify = setup.mailsave.run(&["verify", &setup.archive_text(), "--json"]);
    assert_eq!(verify.code, 0, "{verify:?}");
    let verification = &verify.json()["verification"];
    assert_eq!(
        verification["orphans"].as_array().unwrap().len(),
        0,
        "the leftover object was taken up"
    );
    let shown = setup
        .mailsave
        .run(&["archives", "show", &setup.archive_text(), "--json"])
        .json();
    assert_eq!(shown["archive"]["complete"], true);
}

#[test]
fn killed_after_the_object_was_written_and_before_the_index_knew_it() {
    let setup = Setup::new();
    // The third message's bytes are on disk; its index row is not.
    kill_and_inspect(&setup, "after_object_write:3", 2, 1);
    let rerun = setup.mailsave.run_with_password(
        &["backup", "Mini", "--archive", &setup.archive_text(), "--json"],
        PASSWORD,
    );
    assert_eq!(rerun.code, 0, "{rerun:?}");
    let report = &rerun.json()["report"];
    assert_eq!(report["totals"]["alreadyPresent"], 2);
    assert_eq!(report["totals"]["stored"], u64::from(INBOX + OTHER) - 2);
    assert_complete_exactly_once(&setup);
    // The dead run is recorded honestly, next to the one that finished.
    let runs = FsArchiveReader::open(&setup.archive()).unwrap().runs().unwrap();
    assert_eq!(runs[0].status.as_str(), "interrupted");
    assert!(!runs[0].inventory_complete);
    assert_eq!(runs[1].status.as_str(), "completed");
}

#[test]
fn killed_after_the_index_commit() {
    let setup = Setup::new();
    kill_and_inspect(&setup, "after_index_commit:3", 3, 0);
    let rerun = setup.mailsave.run_with_password(
        &["backup", "Mini", "--archive", &setup.archive_text(), "--json"],
        PASSWORD,
    );
    assert_eq!(rerun.code, 0, "{rerun:?}");
    assert_eq!(rerun.json()["report"]["totals"]["alreadyPresent"], 3);
    assert_complete_exactly_once(&setup);
}

#[test]
fn killed_in_the_middle_of_the_second_folder_and_resumed() {
    let setup = Setup::new();
    // All of INBOX and two messages of the second folder are done.
    let job = kill_and_inspect(&setup, &format!("mid_folder:{}", INBOX + 2), u64::from(INBOX) + 2, 0);
    // Resuming the interrupted job is an explicit act, and finishes it.
    let resumed = setup
        .mailsave
        .run_with_password(&["jobs", "resume", &job, "--json"], PASSWORD);
    assert_eq!(resumed.code, 0, "{resumed:?}");
    let resumed = resumed.json();
    assert_eq!(resumed["job"]["state"], "completed");
    assert_eq!(resumed["job"]["id"], job.as_str());
    assert_eq!(resumed["report"]["totals"]["stored"], u64::from(OTHER) - 2);
    assert_complete_exactly_once(&setup);
}

#[test]
fn killed_twice_in_a_row_still_recovers() {
    let setup = Setup::new();
    setup.backup_killed_at("after_object_write:2");
    setup.backup_killed_at("after_index_commit:2");
    let rerun = setup
        .mailsave
        .run_with_password(&["backup", "Mini", "--archive", &setup.archive_text()], PASSWORD);
    assert_eq!(rerun.code, 0, "{rerun:?}");
    assert_complete_exactly_once(&setup);
    let jobs = setup.mailsave.run(&["jobs", "list", "--json"]).json();
    let states: Vec<&str> = jobs["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["completed", "interrupted", "interrupted"]);
}
