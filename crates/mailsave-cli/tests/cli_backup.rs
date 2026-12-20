//! `mailsave backup`, `verify`, `jobs`, `report` and `archives`, end to
//! end: the real program against a small IMAP server started inside the
//! test (`mini_imap.rs`), so these run on every platform with nothing
//! installed.
//!
//! The server keeps its own list of the commands it received, which is the
//! server-side half of the read-only check (A22). The same journeys run
//! against a real Dovecot in `cli_backup_dovecot.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use mailsave_core::archive::{ArchiveReader, FsArchiveReader, object_relative_path};
use mailsave_core::ids::ObjectHash;
use mini_imap::{MiniFolder, MiniMessage, MiniServer, generated_message};
use serde_json::Value;
use support::{Mailsave, Run, assert_read_only};

/// A password that must appear in nothing MailSave writes.
const CANARY: &str = "canary-Pa55-7f3b9d";

struct Setup {
    mailsave: Mailsave,
    server: MiniServer,
    dir: tempfile::TempDir,
}

impl Setup {
    fn new(folders: Vec<MiniFolder>) -> Self {
        let setup = Self {
            mailsave: Mailsave::new(),
            server: MiniServer::start(folders),
            dir: tempfile::tempdir().unwrap(),
        };
        let port = setup.server.port().to_string();
        let added = setup.mailsave.run(&[
            "accounts",
            "add",
            "--name",
            "Mini",
            "--host",
            "127.0.0.1",
            "--port",
            &port,
            "--username",
            "anna",
            "--security",
            "plaintext",
            "--accept-plaintext-risk",
            "--do-not-save-password",
        ]);
        assert_eq!(added.code, 0, "{added:?}");
        setup
    }

    fn archive(&self) -> PathBuf {
        self.dir.path().join("Mini.mailarc")
    }

    fn archive_text(&self) -> String {
        self.archive().to_string_lossy().into_owned()
    }

    fn backup(&self, extra: &[&str]) -> Run {
        let archive = self.archive_text();
        let mut args = vec!["backup", "Mini", "--archive", &archive];
        args.extend_from_slice(extra);
        self.mailsave.run_with_password(&args, CANARY)
    }
}

fn small_mailbox() -> Vec<MiniFolder> {
    vec![
        MiniFolder::new(
            "INBOX",
            vec![
                MiniMessage::new(1, "\\Seen", b"Subject: one\r\n\r\nfirst\r\n"),
                MiniMessage::new(
                    2,
                    "\\Flagged $Label1",
                    b"Subject: two\r\n\r\nsecond, with a NUL \0 and a bare LF\n",
                ),
                MiniMessage::new(5, "", b"Subject: three\r\n\r\nno final newline"),
            ],
        ),
        MiniFolder::new(
            "Archive/2026",
            vec![MiniMessage::new(1, "", b"Subject: one\r\n\r\nfirst\r\n")],
        ),
        MiniFolder::new("Empty", Vec::new()),
    ]
}

/// Every occurrence in the archive as (folder, source UID, flags, bytes).
fn archived(path: &Path) -> Vec<(String, u32, String, Vec<u8>)> {
    let reader = FsArchiveReader::open(path).unwrap();
    let mut all = Vec::new();
    for account in reader.accounts().unwrap() {
        for folder in reader.folders(account.id()).unwrap() {
            for message in reader.messages(folder.id, None, 100_000).unwrap() {
                let bytes = reader.read_object(&message.object_hash, 1 << 26).unwrap();
                all.push((
                    folder.display_name.clone(),
                    message.source.uid.get(),
                    message.flags.to_text(),
                    bytes,
                ));
            }
        }
    }
    all.sort();
    all
}

#[test]
fn a_first_backup_a_rerun_and_the_commands_around_them() {
    let setup = Setup::new(small_mailbox());

    // A dry run reads the account and writes nothing.
    let dry = setup.backup(&["--dry-run"]);
    assert_eq!(dry.code, 0, "{dry:?}");
    assert!(dry.stdout.contains("Estimate: 4 messages to fetch"), "{}", dry.stdout);
    assert!(dry.stdout.contains("This was a dry run"), "{}", dry.stdout);
    assert!(!setup.archive().exists(), "a dry run creates no archive");
    assert_eq!(setup.server.bodies_sent(), 0, "a dry run fetches no message");
    let dry = setup.backup(&["--dry-run", "--json"]).json();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["plan"]["estimate"]["isEstimate"], true);
    assert_eq!(dry["plan"]["estimate"]["messagesToFetch"], 4);
    assert_read_only(&dry);

    // The first backup.
    let first = setup.backup(&[]);
    assert_eq!(first.code, 0, "{first:?}");
    assert!(first.stdout.contains("The backup completed."), "{}", first.stdout);
    assert!(first.stdout.contains("4 stored"), "{}", first.stdout);
    assert!(first.stdout.contains("read back exactly"), "{}", first.stdout);
    assert!(first.stdout.contains("The archive is complete"), "{}", first.stdout);
    assert!(first.stdout.contains("all read-only"), "{}", first.stdout);
    assert!(
        first.stdout.contains("Change this account's password"),
        "SEC-6: {}",
        first.stdout
    );
    assert!(
        first.stderr.contains("is running"),
        "progress goes to standard error: {}",
        first.stderr
    );

    // What is in the archive is exactly what the server holds.
    assert_eq!(
        archived(&setup.archive()),
        [
            (
                "Archive/2026".to_owned(),
                1,
                String::new(),
                b"Subject: one\r\n\r\nfirst\r\n".to_vec()
            ),
            (
                "INBOX".to_owned(),
                1,
                "\\Seen".to_owned(),
                b"Subject: one\r\n\r\nfirst\r\n".to_vec()
            ),
            (
                "INBOX".to_owned(),
                2,
                "$Label1 \\Flagged".to_owned(),
                b"Subject: two\r\n\r\nsecond, with a NUL \0 and a bare LF\n".to_vec()
            ),
            (
                "INBOX".to_owned(),
                5,
                String::new(),
                b"Subject: three\r\n\r\nno final newline".to_vec()
            ),
        ]
    );
    let bodies_after_first = setup.server.bodies_sent();
    assert_eq!(bodies_after_first, 4);

    // A rerun stores nothing and fetches no message.
    let rerun = setup.backup(&["--json"]);
    assert_eq!(rerun.code, 0, "{rerun:?}");
    assert!(
        rerun.stderr.is_empty(),
        "with --json nothing but the object is printed: {}",
        rerun.stderr
    );
    let rerun = rerun.json();
    assert_eq!(rerun["command"], "backup");
    assert_eq!(rerun["status"], "ok");
    assert_eq!(rerun["job"]["state"], "completed");
    assert_eq!(rerun["report"]["totals"]["stored"], 0);
    assert_eq!(rerun["report"]["totals"]["alreadyPresent"], 4);
    assert_eq!(rerun["report"]["archiveComplete"], true);
    assert_eq!(rerun["report"]["securityProfile"], "plaintext");
    assert_eq!(rerun["report"]["security"]["encrypted"], false);
    assert_eq!(rerun["report"]["verification"]["level"], "exact");
    assert_eq!(rerun["plan"]["estimate"]["messagesToFetch"], 0);
    assert!(
        rerun["plan"]["folders"][0].get("uids").is_none(),
        "the UID lists stay out of the output"
    );
    assert_read_only(&rerun["report"]);
    assert_eq!(setup.server.bodies_sent(), bodies_after_first);

    // The server's own record: only reading commands ever arrived (A22).
    assert_eq!(setup.server.commands_that_could_change_mail(), Vec::<String>::new());
    assert!(setup.server.commands().contains(&"EXAMINE".to_owned()));

    // Jobs, reports and archives.
    let jobs = setup.mailsave.run(&["jobs", "list", "--json"]).json();
    let jobs = jobs["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2, "a dry run is not a job");
    let job = jobs[0]["id"].as_str().unwrap().to_owned();
    let listed = setup.mailsave.run(&["jobs", "list"]);
    assert!(
        listed.stdout.contains(&job[..8]) && listed.stdout.contains("completed"),
        "{}",
        listed.stdout
    );
    let shown = setup.mailsave.run(&["jobs", "show", &job[..8]]);
    assert_eq!(shown.code, 0, "{shown:?}");
    assert!(shown.stdout.contains("State: completed"), "{}", shown.stdout);
    assert!(shown.stdout.contains("INBOX [completed]"), "{}", shown.stdout);
    let shown = setup.mailsave.run(&["jobs", "show", &job, "--json"]).json();
    assert_eq!(shown["folders"].as_array().unwrap().len(), 3);

    let report = setup.mailsave.run(&["report", &job[..8]]);
    assert_eq!(report.code, 0, "{report:?}");
    assert!(report.stdout.contains("The backup completed."), "{}", report.stdout);
    let as_json = setup.mailsave.run(&["report", &job, "--format", "json"]);
    let document: Value = serde_json::from_str(&as_json.stdout).unwrap();
    assert_eq!(document["reportVersion"], 1);
    assert_eq!(document["jobId"], job.as_str());
    let csv = setup.mailsave.run(&["report", &job, "--format", "csv"]);
    let lines: Vec<&str> = csv.stdout.lines().collect();
    assert!(lines[0].starts_with("record,folder,state,discovered"), "{}", csv.stdout);
    assert!(lines[1].starts_with("summary,,completed,4,0,4,"), "{}", csv.stdout);
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("folder,INBOX,completed,3,0,3,")),
        "{}",
        csv.stdout
    );
    let wrapped = setup
        .mailsave
        .run(&["report", &job, "--format", "csv", "--json"])
        .json();
    assert!(wrapped["csv"].as_str().unwrap().starts_with("record,"));
    let missing = setup.mailsave.run(&["report", "ffffffff"]);
    assert_eq!(missing.code, 2, "{missing:?}");
    assert!(missing.stderr.contains("There is no job"), "{}", missing.stderr);

    let archives = setup.mailsave.run(&["archives", "list"]);
    assert!(
        archives.stdout.contains("4 messages") || archives.stdout.contains("3 messages"),
        "{}",
        archives.stdout
    );
    assert!(archives.stdout.contains("complete"), "{}", archives.stdout);
    let shown = setup.mailsave.run(&["archives", "show", &setup.archive_text()]);
    assert_eq!(shown.code, 0, "{shown:?}");
    assert!(shown.stdout.contains("Account \"Mini\""), "{}", shown.stdout);
    assert!(shown.stdout.contains("complete as of its last run"), "{}", shown.stdout);
    assert!(shown.stdout.contains("INBOX: 3 messages"), "{}", shown.stdout);
    assert!(
        shown.stdout.contains("not encrypted"),
        "the archive is plaintext and says so: {}",
        shown.stdout
    );
    let shown = setup
        .mailsave
        .run(&["archives", "show", &setup.archive_text(), "--json"])
        .json();
    assert_eq!(shown["archive"]["complete"], true);
    assert_eq!(
        shown["archive"]["storedMessages"], 3,
        "the same bytes in two folders are stored once"
    );
    assert_eq!(shown["archive"]["accounts"][0]["lastRun"]["status"], "completed");
    assert_eq!(shown["archive"]["accounts"][0]["folders"][0]["displayName"], "INBOX");

    // A17: the password is in nothing that was printed or written.
    setup.mailsave.assert_canary_nowhere(CANARY);
    let mut pending = vec![setup.archive()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                assert!(
                    !bytes.windows(CANARY.len()).any(|window| window == CANARY.as_bytes()),
                    "{}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn verify_tells_a_corrupt_message_from_a_missing_one_and_exits_2() {
    let setup = Setup::new(small_mailbox());
    assert_eq!(setup.backup(&[]).code, 0);
    let archive = setup.archive_text();

    let clean = setup.mailsave.run(&["verify", &archive]);
    assert_eq!(clean.code, 0, "{clean:?}");
    assert!(
        clean.stdout.contains("all 3 stored messages are intact"),
        "{}",
        clean.stdout
    );

    // A23: corrupt one stored message and remove another.
    let corrupt = ObjectHash::of(b"Subject: one\r\n\r\nfirst\r\n");
    let missing = ObjectHash::of(b"Subject: three\r\n\r\nno final newline");
    let corrupt_path = setup.archive().join(object_relative_path(&corrupt));
    let missing_path = setup.archive().join(object_relative_path(&missing));
    let mut bytes = std::fs::read(&corrupt_path).unwrap();
    bytes[0] ^= 0x01;
    std::fs::write(&corrupt_path, &bytes).unwrap();
    std::fs::remove_file(&missing_path).unwrap();

    let damaged = setup.mailsave.run(&["verify", &archive]);
    assert_eq!(damaged.code, 2, "{damaged:?}");
    let text = &damaged.stderr;
    assert!(text.contains("2 of 3 stored messages are damaged or missing"), "{text}");
    assert!(
        text.contains("3 archived messages cannot be restored exactly"),
        "two folders share one of them: {text}"
    );
    let corrupt_line = text
        .lines()
        .position(|line| line.contains("CORRUPT"))
        .expect("a CORRUPT line");
    let missing_line = text
        .lines()
        .position(|line| line.contains("MISSING"))
        .expect("a MISSING line");
    assert!(
        text.lines().nth(corrupt_line + 1).unwrap().contains(&corrupt.to_hex()),
        "{text}"
    );
    assert!(
        text.lines().nth(missing_line + 1).unwrap().contains(&missing.to_hex()),
        "{text}"
    );
    assert!(text.contains("Nothing was changed"), "{text}");
    assert_eq!(std::fs::read(&corrupt_path).unwrap(), bytes, "verify repairs nothing");

    let damaged = setup.mailsave.run(&["verify", &archive, "--json"]);
    assert_eq!(damaged.code, 2);
    let json = damaged.json();
    assert_eq!(json["status"], "failed");
    let verification = &json["verification"];
    assert_eq!(verification["clean"], false);
    assert_eq!(
        (verification["missing"].as_u64(), verification["corrupt"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(verification["messagesAffected"], 3);
    let problems = verification["problems"].as_array().unwrap();
    let kind_of = |hash: &ObjectHash| {
        problems
            .iter()
            .find(|p| p["objectHash"] == hash.to_hex().as_str())
            .unwrap()["problem"]
            .clone()
    };
    assert_eq!(kind_of(&corrupt), "corrupt");
    assert_eq!(kind_of(&missing), "missing");

    // Something that is not an archive is said to be one.
    let not_archive = setup.mailsave.run(&["verify", &setup.dir.path().to_string_lossy()]);
    assert_eq!(not_archive.code, 2, "{not_archive:?}");

    // A later backup does not paper over the damage: the index says the
    // messages are archived, so they are not fetched again, and verify
    // keeps saying what is wrong. Nothing is repaired silently.
    let again = setup.backup(&[]);
    assert_eq!(again.code, 0, "{again:?}");
    let after = setup.mailsave.run(&["verify", &archive, "--json"]);
    assert_eq!(after.code, 2);
    let after = after.json();
    assert_eq!(
        (
            after["verification"]["missing"].as_u64(),
            after["verification"]["corrupt"].as_u64()
        ),
        (Some(1), Some(1))
    );
    assert!(text.contains("does not repair an archive"), "{text}");
}

/// The test-only stopping points are compiled out of a normal build: the
/// environment variables that drive them do nothing.
#[cfg(not(feature = "test-hooks"))]
#[test]
fn a_normal_build_ignores_the_test_hook_environment() {
    let setup = Setup::new(small_mailbox());
    let hold_file = setup.dir.path().join("held");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .arg("--data-dir")
        .arg(setup.mailsave.data_dir())
        .args(["backup", "Mini", "--archive", &setup.archive_text(), "--password-stdin"])
        .env("MAILSAVE_TEST_HOLD_AT", "after_object_write")
        .env("MAILSAVE_TEST_HOLD_FILE", &hold_file)
        .env_remove("MAILSAVE_DATA_DIR")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(format!("{CANARY}\n").as_bytes())?;
            child.wait_with_output()
        })
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "the backup ran to its end: {output:?}");
    assert!(!hold_file.exists(), "nothing honoured the hook");
    assert!(!mailsave_core::backup::hooks::compiled_in());
}

#[test]
fn verify_can_rebuild_a_lost_index_from_the_journals() {
    let setup = Setup::new(small_mailbox());
    assert_eq!(setup.backup(&[]).code, 0);
    let before = archived(&setup.archive());
    std::fs::remove_file(setup.archive().join("index.sqlite")).unwrap();
    let lost = setup.mailsave.run(&["verify", &setup.archive_text()]);
    assert_eq!(lost.code, 2, "{lost:?}");

    let rebuilt = setup
        .mailsave
        .run(&["verify", &setup.archive_text(), "--rebuild-index"]);
    assert_eq!(rebuilt.code, 0, "{rebuilt:?}");
    assert!(
        rebuilt.stdout.contains("The index was rebuilt from 1 journals"),
        "{}",
        rebuilt.stdout
    );
    assert!(
        rebuilt.stdout.contains("all 3 stored messages are intact"),
        "{}",
        rebuilt.stdout
    );
    assert_eq!(archived(&setup.archive()), before);
    let json = setup
        .mailsave
        .run(&["verify", &setup.archive_text(), "--rebuild-index", "--json"])
        .json();
    assert_eq!(json["indexRebuilt"]["runsReplayed"], 1);
    assert!(
        json["indexRebuilt"]["previousIndex"].is_string(),
        "the old index is kept, not deleted"
    );
}

#[test]
fn a_connection_cut_in_the_middle_of_a_message_is_survived_with_exact_bytes() {
    let mut folders = small_mailbox();
    folders.push(MiniFolder::generated("Big", 6, 200_000));
    let setup = Setup::new(folders);
    // A07: the server hangs up half-way through the third message body.
    setup.server.drop_during_body(3);
    let run = setup.backup(&["--json"]);
    assert_eq!(run.code, 0, "{run:?}");
    let report = &run.json()["report"];
    assert_eq!(report["totals"]["stored"], 10);
    assert_eq!(report["totals"]["failed"], 0);
    assert!(report["connection"]["connections"].as_u64().unwrap() >= 2, "{report}");
    assert!(report["connection"]["retries"].as_u64().unwrap() >= 1, "{report}");
    assert_read_only(report);
    // Every generated message arrived whole, the cut one included.
    let stored = archived(&setup.archive());
    for uid in 1..=6u32 {
        let found = stored
            .iter()
            .find(|(folder, n, _, _)| folder == "Big" && *n == uid)
            .unwrap();
        assert_eq!(found.3, generated_message(uid, 200_000), "UID {uid}");
    }
    assert_eq!(setup.mailsave.run(&["verify", &setup.archive_text()]).code, 0);
    assert_eq!(setup.server.commands_that_could_change_mail(), Vec::<String>::new());
}

#[test]
fn a_message_over_the_limit_fails_with_its_size_and_the_rest_is_backed_up() {
    let mut folders = small_mailbox();
    folders.push(MiniFolder::generated("Big", 2, 300_000));
    let setup = Setup::new(folders);
    let run = setup.backup(&["--max-message-size", "100K"]);
    assert_eq!(run.code, 1, "completed with warnings: {run:?}");
    assert!(
        run.stdout.contains("The backup completed, with warnings."),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("Could not be stored:"), "{}", run.stdout);
    assert!(
        run.stdout.contains("larger than the per-message limit of 102400 bytes"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("the server says it is 300000 bytes"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("4 stored"), "{}", run.stdout);
    let json = setup.backup(&["--max-message-size", "100K", "--json"]).json();
    assert_eq!(json["status"], "warnings");
    assert_eq!(json["job"]["state"], "completed_with_warnings");
    assert_eq!(json["report"]["failures"][0]["code"], "too_large");
    assert_eq!(json["report"]["failures"][0]["announcedBytes"], 300_000);
    assert_eq!(json["plan"]["estimate"]["messagesOverLimit"], 2);

    // With a limit that fits, they are stored.
    let run = setup.backup(&["--max-message-size", "1M"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stdout.contains("2 stored"), "{}", run.stdout);

    for (size, complaint) in [("many", "not a size"), ("5X", "not a unit"), ("0", "more than zero")] {
        let wrong = setup.backup(&["--max-message-size", size]);
        assert_eq!(wrong.code, 2, "{size}: {wrong:?}");
        assert!(wrong.stderr.contains(complaint), "{size}: {}", wrong.stderr);
    }
}

#[test]
fn mistakes_are_explained_and_exit_2_before_anything_is_written() {
    let setup = Setup::new(small_mailbox());
    let unknown_folder = setup.backup(&["--folder", "Nope"]);
    assert_eq!(unknown_folder.code, 2, "{unknown_folder:?}");
    assert!(
        unknown_folder.stderr.contains("no folder named Nope"),
        "{}",
        unknown_folder.stderr
    );
    assert!(!setup.archive().exists());

    let not_an_archive = setup.dir.path().join("mail-backup");
    let wrong_name = setup.mailsave.run_with_password(
        &["backup", "Mini", "--archive", &not_an_archive.to_string_lossy()],
        CANARY,
    );
    assert_eq!(wrong_name.code, 2, "{wrong_name:?}");
    assert!(wrong_name.stderr.contains(".mailarc"), "{}", wrong_name.stderr);
    assert!(!not_an_archive.exists());

    let unknown_account = setup
        .mailsave
        .run_with_password(&["backup", "Nobody", "--archive", &setup.archive_text()], CANARY);
    assert_eq!(unknown_account.code, 2, "{unknown_account:?}");

    // One named folder is backed up alone.
    let one = setup.backup(&["--folder", "Archive/2026", "--json"]);
    assert_eq!(one.code, 0, "{one:?}");
    assert_eq!(one.json()["report"]["totals"]["stored"], 1);
    assert_eq!(archived(&setup.archive()).len(), 1);

    // No password and nobody to ask: the job says what it needs (exit 3).
    let no_password = setup
        .mailsave
        .run(&["backup", "Mini", "--archive", &setup.archive_text()]);
    assert_eq!(no_password.code, 3, "{no_password:?}");
    assert!(
        no_password.stderr.contains("--password-stdin"),
        "{}",
        no_password.stderr
    );
}

#[test]
fn a_server_that_marks_mail_as_read_stops_the_backup_and_needs_the_person() {
    let setup = Setup::new(small_mailbox());
    setup.server.mark_seen_on_fetch(true);
    let run = setup.backup(&[]);
    assert_eq!(run.code, 3, "{run:?}");
    assert!(run.stderr.contains("marked a message as read"), "{}", run.stderr);
    assert!(run.stderr.contains("stopped reading this account"), "{}", run.stderr);
    // Only the messages up to the first unread one were touched.
    assert!(setup.server.bodies_sent() <= 2, "{}", setup.server.bodies_sent());
    let json = setup.mailsave.run(&["jobs", "list", "--json"]).json();
    assert_eq!(json["jobs"][0]["state"], "needs_attention");
    assert_eq!(json["jobs"][0]["errorCode"], "server_ignores_peek");
    assert_eq!(setup.server.commands_that_could_change_mail(), Vec::<String>::new());
}

/// Starts the program without waiting for it.
fn spawn_backup(setup: &Setup, extra: &[&str]) -> std::process::Child {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .arg("--data-dir")
        .arg(setup.mailsave.data_dir())
        .args(["backup", "Mini", "--archive", &setup.archive_text(), "--password-stdin"])
        .args(extra)
        .env_remove("MAILSAVE_DATA_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{CANARY}\n").as_bytes())
        .unwrap();
    child
}

/// Waits until a job is in `state`, and returns its ID.
fn wait_for_job(setup: &Setup, state: &str) -> String {
    for _ in 0..600 {
        let jobs = setup.mailsave.run(&["jobs", "list", "--json"]).json();
        if let Some(job) = jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["state"] == state)
        {
            return job["id"].as_str().unwrap().to_owned();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no job reached the state {state}");
}

#[test]
fn a_job_paused_from_another_terminal_stops_cleanly_and_resume_finishes_it() {
    let setup = Setup::new(vec![MiniFolder::generated("INBOX", 40, 2_000)]);
    setup.server.delay_per_body(Duration::from_millis(100));
    let running = spawn_backup(&setup, &["--json"]);
    let job = wait_for_job(&setup, "running");

    // While it runs: a second backup would queue, and the job cannot be resumed.
    let resume_running = setup.mailsave.run_with_password(&["jobs", "resume", &job], CANARY);
    assert_eq!(resume_running.code, 3, "{resume_running:?}");
    assert!(
        resume_running.stderr.contains("another MailSave window or command"),
        "{}",
        resume_running.stderr
    );

    // Pause only once something is stored: a second body on its way means
    // the first is in the archive (one message at a time).
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while setup.server.bodies_sent() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let paused = setup.mailsave.run(&["jobs", "pause", &job[..8]]);
    assert_eq!(paused.code, 0, "{paused:?}");
    assert!(paused.stdout.contains("Asked job"), "{}", paused.stdout);

    let output = running.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(3),
        "a paused job needs the person: {output:?}"
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["job"]["state"], "paused");
    assert_eq!(json["report"]["outcome"], "paused");
    let stored_so_far = json["report"]["totals"]["stored"].as_u64().unwrap();
    assert!((1..40).contains(&stored_so_far), "{stored_so_far}");
    assert_eq!(
        setup.mailsave.run(&["verify", &setup.archive_text()]).code,
        0,
        "a paused archive verifies"
    );
    let shown = setup.mailsave.run(&["archives", "show", &setup.archive_text()]);
    assert_eq!(shown.code, 1, "an incomplete archive is a warning: {shown:?}");
    assert!(shown.stdout.contains("INCOMPLETE"), "{}", shown.stdout);
    let listed = setup.mailsave.run(&["jobs", "list"]);
    assert!(listed.stdout.contains("mailsave jobs resume"), "{}", listed.stdout);

    setup.server.delay_per_body(Duration::ZERO);
    let resumed = setup
        .mailsave
        .run_with_password(&["jobs", "resume", &job[..8], "--json"], CANARY);
    assert_eq!(resumed.code, 0, "{resumed:?}");
    let resumed = resumed.json();
    assert_eq!(resumed["command"], "jobs resume");
    assert_eq!(resumed["job"]["state"], "completed");
    assert_eq!(
        resumed["report"]["totals"]["stored"].as_u64().unwrap() + stored_so_far,
        40
    );
    assert_eq!(setup.server.bodies_sent(), 40, "no message was fetched twice");
    assert_eq!(archived(&setup.archive()).len(), 40);

    // A finished job can be neither resumed nor cancelled.
    assert_eq!(
        setup.mailsave.run_with_password(&["jobs", "resume", &job], CANARY).code,
        3
    );
    let cancel = setup.mailsave.run(&["jobs", "cancel", &job]);
    assert_eq!(cancel.code, 3, "{cancel:?}");
    assert!(cancel.stderr.contains("finished"), "{}", cancel.stderr);
}

#[test]
fn a_second_backup_started_while_one_runs_waits_its_turn() {
    let setup = Setup::new(vec![MiniFolder::generated("INBOX", 10, 2_000)]);
    setup.server.delay_per_body(Duration::from_millis(100));
    let first = spawn_backup(&setup, &[]);
    wait_for_job(&setup, "running");
    // A15: the second job queues, then runs when the first is done.
    let second = setup.backup(&[]);
    let first = first.wait_with_output().unwrap();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    assert_eq!(second.code, 0, "{second:?}");
    assert!(
        second.stderr.contains("Another MailSave job is running"),
        "{}",
        second.stderr
    );
    assert!(
        second.stdout.contains("0 stored"),
        "the first job had stored everything: {}",
        second.stdout
    );
    assert_eq!(setup.server.bodies_sent(), 10);
    let jobs = setup.mailsave.run(&["jobs", "list", "--json"]).json();
    assert!(
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|job| job["state"] == "completed")
    );
}

#[cfg(unix)]
#[test]
fn ctrl_c_pauses_at_a_safe_boundary_and_says_so() {
    let setup = Setup::new(vec![MiniFolder::generated("INBOX", 40, 2_000)]);
    setup.server.delay_per_body(Duration::from_millis(100));
    let running = spawn_backup(&setup, &[]);
    wait_for_job(&setup, "running");
    std::thread::sleep(Duration::from_millis(300));
    let interrupt = std::process::Command::new("kill")
        .args(["-INT", &running.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupt.success());
    let output = running.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(stderr.contains("Pausing after the message being copied"), "{stderr}");
    assert!(stderr.contains("The backup was paused"), "{stderr}");
    assert!(stderr.contains("mailsave jobs resume"), "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(setup.mailsave.run(&["verify", &setup.archive_text()]).code, 0);
    let stored = archived(&setup.archive()).len();
    assert!((1..40).contains(&stored), "{stored}");
    // A paused job can be cancelled; what it copied stays.
    let job = wait_for_job(&setup, "paused");
    let cancelled = setup.mailsave.run(&["jobs", "cancel", &job]);
    assert_eq!(cancelled.code, 0, "{cancelled:?}");
    assert!(cancelled.stdout.contains("is cancelled"), "{}", cancelled.stdout);
    assert_eq!(archived(&setup.archive()).len(), stored);
}
