//! `mailsave restore` and `mailsave migrate` end to end against a real
//! mail server: the local, throwaway Dovecot of `tests/servers/dovecot`
//! (acceptance tests A03, A04 on Dovecot, A05, and A29 for restore and
//! migrate, and A06, A11, A22 and A28 for reruns and flag sync, through
//! the real program).
//!
//! Marked `#[ignore]`: a plain `cargo test` reports them as ignored, never
//! as passed. Run them with:
//!
//! ```text
//! sudo tests/servers/dovecot/start.sh
//! MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_restore_dovecot -- --ignored
//! ```
//!
//! The truth on both sides is read by raw IMAP that shares nothing with
//! MailSave (`mailsave-core/tests/common/corpus.rs`), and what MailSave
//! sent is read from the server's own session logs. So "the same" and
//! "nothing was changed" are the server's word, not the program's.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../mailsave-core/tests/common/corpus.rs"]
mod corpus;
#[path = "../../mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;
mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use corpus::{RawImap, Truth, session_logs};
use sha2::{Digest, Sha256};
use support::Mailsave;

const SEED: u64 = 0x4d61_696c_5361_7665;

fn server() -> (String, String) {
    let address = std::env::var("MAILSAVE_TEST_DOVECOT")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| {
            panic!("needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143")
        });
    let (host, port) = address.rsplit_once(':').expect("MAILSAVE_TEST_DOVECOT is host:port");
    (host.to_owned(), port.to_owned())
}

fn run_dir() -> PathBuf {
    PathBuf::from(std::env::var("MAILSAVE_TEST_DOVECOT_DIR").unwrap_or_else(|_| "/tmp/mailsave-test-dovecot".into()))
}

fn password(user: &str) -> String {
    format!("{user}-synthetic-pass")
}

fn sign_in(user: &str) -> RawImap {
    let (host, port) = server();
    RawImap::sign_in(&format!("{host}:{port}"), user, &password(user))
}

fn add_account(mailsave: &Mailsave, name: &str, user: &str) {
    let (host, port) = server();
    let added = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        name,
        "--host",
        &host,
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

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A folder as a multiset: how many messages have these bytes (by
/// SHA-256), these flags and this internal date. UIDs are left out: they
/// are the one thing that is the server's to choose.
fn multiset(truth: &[Truth]) -> BTreeMap<(String, Vec<String>, String), u32> {
    let mut counted = BTreeMap::new();
    for message in truth {
        *counted
            .entry((
                sha256_hex(&message.bytes),
                message.flags.clone(),
                message.internal_date.clone(),
            ))
            .or_insert(0) += 1;
    }
    counted
}

/// Every folder of an account that can hold messages, with its messages,
/// by wire name.
fn whole_account(raw: &mut RawImap) -> BTreeMap<String, Vec<Truth>> {
    let names: Vec<String> = raw
        .command("LIST \"\" \"*\"")
        .iter()
        .filter(|line| line.starts_with("* LIST") && !line.to_ascii_lowercase().contains("\\noselect"))
        .map(|line| {
            let name = line.rsplit_once("\" ").map_or("", |(_, name)| name);
            name.trim_matches('"').to_owned()
        })
        .collect();
    names
        .into_iter()
        .map(|name| {
            let truth = raw.truth(&name);
            (name, truth)
        })
        .collect()
}

fn assert_same_mail(source: &BTreeMap<String, Vec<Truth>>, destination: &BTreeMap<String, Vec<Truth>>) {
    assert_eq!(
        source.keys().collect::<Vec<_>>(),
        destination.keys().collect::<Vec<_>>(),
        "the same folders"
    );
    for (name, messages) in source {
        let there = &destination[name];
        assert_eq!(messages.len(), there.len(), "message count in \"{name}\"");
        assert_eq!(
            multiset(messages),
            multiset(there),
            "hashes, flags and internal dates in \"{name}\""
        );
    }
}

/// The verbs MailSave sent in the sessions of `user` that are not in `before`.
///
/// The server's log of a session also holds the messages that were
/// appended, line by line. A command is told from a line of a message by
/// its tag: MailSave's tags are a letter and digits, and no synthetic
/// message has a line that starts that way.
fn verbs_since(user: &str, before: &[PathBuf]) -> Vec<String> {
    let mut verbs = Vec::new();
    for log in session_logs(&run_dir(), user)
        .into_iter()
        .filter(|log| !before.contains(log))
    {
        let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
        for line in text.lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(_time), Some(tag), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            let is_tag = tag.len() >= 2
                && tag.starts_with(|c: char| c.is_ascii_uppercase())
                && tag[1..].chars().all(|c| c.is_ascii_digit());
            if !is_tag {
                continue;
            }
            let upper = rest.to_ascii_uppercase();
            let mut words = upper.split(' ');
            let first = words.next().unwrap_or_default();
            verbs.push(if first == "UID" {
                format!("UID {}", words.next().unwrap_or_default())
            } else {
                first.to_owned()
            });
        }
    }
    verbs
}

/// A22 for a destination, from the server's side: reading commands, and
/// `CREATE` and `APPEND`. Nothing that changes or removes what is there.
fn assert_destination_rule(user: &str, before: &[PathBuf]) -> (usize, usize) {
    let verbs = verbs_since(user, before);
    for verb in &verbs {
        assert!(
            corpus::READING_COMMANDS.contains(&verb.as_str()) || verb == "CREATE" || verb == "APPEND",
            "{verb} was sent to the destination"
        );
        assert_ne!(verb, "SELECT", "the destination is only ever opened read-only");
    }
    (
        verbs.iter().filter(|verb| *verb == "APPEND").count(),
        verbs.iter().filter(|verb| *verb == "CREATE").count(),
    )
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a04_a03_a29_a_migration_into_an_empty_account_is_exact_and_the_archive_restores_elsewhere_on_its_own() {
    let corpus = corpus::corpus(SEED);
    let total: u64 = corpus.iter().map(|folder| folder.messages.len() as u64).sum();
    assert!(total > 1000);
    let mut frank = sign_in("frank");
    frank.empty_the_account();
    frank.load(&corpus);
    let source = whole_account(&mut frank);
    let mut grace = sign_in("grace");
    grace.empty_the_account();
    let mut heidi = sign_in("heidi");
    heidi.empty_the_account();

    let mailsave = Mailsave::new();
    add_account(&mailsave, "Frank", "frank");
    add_account(&mailsave, "Grace", "grace");
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Frank.mailarc");
    let archive_text = archive.to_string_lossy().into_owned();
    let passwords = format!("{}\n{}\n", password("frank"), password("grace"));
    // The corpus has messages marked as deleted; a migration that is
    // compared message by message has to take them along.
    let migrate = [
        "migrate",
        "Frank",
        "Grace",
        "--archive",
        &archive_text,
        "--include-deleted",
        "--include-trash",
        "--include-junk",
        "--no-role-mapping",
        "--password-stdin",
    ];

    // ---- A04: migrate into an empty, byte-preserving account ----
    let (frank_logs, grace_logs) = (session_logs(&run_dir(), "frank"), session_logs(&run_dir(), "grace"));
    let first = mailsave.run_with_stdin(&migrate, &passwords);
    println!(
        "---- mailsave migrate (first run) ----\n{}\n{}",
        first.stdout, first.stderr
    );
    assert!(first.code == 0 || first.code == 1, "{first:?}");
    let delivered = whole_account(&mut grace);
    // Messages that were marked as deleted arrive without that mark
    // (PL-5); everything else about them is compared.
    let mut expected = source.clone();
    for messages in expected.values_mut() {
        for message in messages.iter_mut() {
            message.flags.retain(|flag| !flag.eq_ignore_ascii_case("\\Deleted"));
        }
    }
    assert_same_mail(&expected, &delivered);

    let as_json = mailsave.run_with_stdin(&[migrate.as_slice(), &["--json"]].concat(), &passwords);
    assert_eq!(as_json.code, 0, "a second run has nothing to warn about: {as_json:?}");
    let value = as_json.json();
    assert_eq!(value["status"], "ok");
    assert_eq!(value["restore"]["report"]["totals"]["added"], 0, "{value}");
    assert_eq!(
        value["restore"]["report"]["totals"]["alreadyRestored"], total,
        "{value}"
    );
    assert_same_mail(&expected, &whole_account(&mut grace));

    // The first run's report: every added message fetched back, V4.
    let jobs = mailsave.run(&["jobs", "list", "--json"]).json();
    let first_restore = jobs["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|job| job["kind"] == "restore")
        .min_by_key(|job| job["createdAt"].as_str().unwrap().to_owned())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let report = mailsave.run(&["report", &first_restore, "--json"]).json()["report"].clone();
    println!(
        "---- verification of the first restore ----\n{}",
        report["verification"]
    );
    assert_eq!(report["totals"]["added"], total, "{}", report["totals"]);
    assert_eq!(
        report["totals"]["verifiedExact"], total,
        "V4 for every message: {}",
        report["totals"]
    );
    assert_eq!(report["totals"]["failed"], 0);
    assert_eq!(report["verification"]["lowestLevel"], "exact");
    assert_eq!(report["verification"]["bytePreserving"], "yes");
    let words = mailsave.run(&["report", &first_restore]);
    println!("---- mailsave report (the first restore) ----\n{}", words.stdout);

    // From the servers' side: the source was only read, the destination
    // was only read, given folders and given messages.
    for verb in verbs_since("frank", &frank_logs) {
        assert!(
            corpus::READING_COMMANDS.contains(&verb.as_str()),
            "{verb} was sent to the source"
        );
    }
    let (appends, creates) = assert_destination_rule("grace", &grace_logs);
    assert_eq!(appends as u64, total, "one APPEND for each message, over both runs");
    assert!(creates > 0);

    // ---- A03: the closed archive, copied away, restores on its own ----
    let elsewhere = tempfile::tempdir().unwrap();
    let copy = elsewhere.path().join("Copy of Frank.mailarc");
    copy_dir(&archive, &copy);
    let copy_text = copy.to_string_lossy().into_owned();
    // "A second machine": a MailSave that has never heard of the source
    // account, its own data folder, and only the copy of the archive.
    let second = Mailsave::new();
    add_account(&second, "Heidi", "heidi");
    let frank_logs = session_logs(&run_dir(), "frank");
    let heidi_logs = session_logs(&run_dir(), "heidi");
    let shown = second.run(&["archives", "show", &copy_text]);
    assert_eq!(shown.code, 0, "{shown:?}");
    let verified = second.run(&["verify", &copy_text]);
    println!("---- mailsave verify (the copy) ----\n{}", verified.stdout);
    assert_eq!(verified.code, 0, "{verified:?}");
    let restored = second.run_with_password(
        &[
            "restore",
            &copy_text,
            "--to",
            "Heidi",
            "--include-deleted",
            "--include-trash",
            "--include-junk",
            "--no-role-mapping",
        ],
        &password("heidi"),
    );
    println!(
        "---- mailsave restore (from the copy) ----\n{}\n{}",
        restored.stdout, restored.stderr
    );
    assert_eq!(restored.code, 0, "{restored:?}");
    assert_same_mail(&expected, &whole_account(&mut heidi));
    assert_eq!(
        session_logs(&run_dir(), "frank"),
        frank_logs,
        "the source was not contacted: no session of its user was opened"
    );
    assert_destination_rule("heidi", &heidi_logs);

    for user in ["frank", "grace"] {
        mailsave.assert_canary_nowhere(&password(user));
    }
    second.assert_canary_nowhere(&password("heidi"));
}

#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a05_a_migration_into_a_partly_filled_account_keeps_every_copy_and_touches_nothing_that_was_there() {
    const TWICE: &[u8] =
        b"Message-ID: <twice@example.test>\r\nSubject: sent twice\r\n\r\nThe same message, two times.\r\n";
    const ONCE: &[u8] = b"Message-ID: <once@example.test>\r\nSubject: once\r\n\r\nOnly here once.\r\n";
    const THIRD: &[u8] = b"Subject: no message id\r\n\r\nNothing to go by but the bytes.\r\n";
    const THEIRS: &[u8] = b"Message-ID: <theirs@example.test>\r\nSubject: theirs\r\n\r\nNever in the archive.\r\n";

    // Every message gets the same chosen arrival time. Left to the server,
    // the two accounts' copies can fall either side of a second, and the
    // run then reports one more "different metadata" than this test says.
    const ARRIVED: &str = "01-Dec-2026 10:00:00 +0000";

    let mut ivan = sign_in("ivan");
    ivan.empty_the_account();
    ivan.append_dated("INBOX", "\\Seen", ARRIVED, TWICE);
    ivan.append_dated("INBOX", "\\Seen", ARRIVED, TWICE);
    ivan.append_dated("INBOX", "\\Flagged", ARRIVED, ONCE);
    ivan.append_dated("INBOX", "", ARRIVED, THIRD);
    ivan.command("CREATE \"Projects\"");
    ivan.append_dated("Projects", "\\Answered", ARRIVED, ONCE);
    let source = whole_account(&mut ivan);

    // The destination already has one of the two copies, a message of the
    // archive under other flags, mail of its own, and a folder of its own.
    let mut judy = sign_in("judy");
    judy.empty_the_account();
    judy.append_dated("INBOX", "\\Seen", ARRIVED, TWICE);
    judy.append_dated("INBOX", "\\Seen $Mine", ARRIVED, THIRD);
    judy.append_dated("INBOX", "\\Flagged", ARRIVED, THEIRS);
    judy.command("CREATE \"Keep\"");
    judy.append_dated("Keep", "", ARRIVED, THEIRS);
    let before = whole_account(&mut judy);

    let mailsave = Mailsave::new();
    add_account(&mailsave, "Ivan", "ivan");
    add_account(&mailsave, "Judy", "judy");
    let dir = tempfile::tempdir().unwrap();
    let archive_text = dir.path().join("Ivan.mailarc").to_string_lossy().into_owned();
    let passwords = format!("{}\n{}\n", password("ivan"), password("judy"));
    let judy_logs = session_logs(&run_dir(), "judy");
    let run = mailsave.run_with_stdin(
        &[
            "migrate",
            "Ivan",
            "Judy",
            "--archive",
            &archive_text,
            "--password-stdin",
            "--json",
        ],
        &passwords,
    );
    assert!(run.code == 0 || run.code == 1, "{run:?}");
    let value = run.json();
    let totals = &value["restore"]["report"]["totals"];
    println!("---- totals ----\n{totals}");
    assert_eq!(totals["inScope"], 5);
    assert_eq!(
        totals["matchedExisting"], 2,
        "one copy of the pair, and the message with other flags"
    );
    assert_eq!(totals["added"], 3, "the other copy, ONCE in INBOX, ONCE in Projects");
    assert_eq!(
        totals["matchedWithDifferentMetadata"], 1,
        "the difference is reported, not repaired"
    );
    assert_eq!(totals["failed"], 0);

    let after = whole_account(&mut judy);
    // Nothing that was there was changed or removed: same UID, same
    // flags, same date, same bytes, message by message.
    for (folder, messages) in &before {
        for message in messages {
            assert!(
                after[folder].contains(message),
                "UID {} of \"{folder}\" is not as it was",
                message.uid
            );
        }
    }
    assert_eq!(after["Keep"], before["Keep"]);
    // Multiplicity (MT-3): the source's two copies are two copies here.
    let count = |folder: &str, bytes: &[u8]| after[folder].iter().filter(|message| message.bytes == bytes).count();
    assert_eq!(count("INBOX", TWICE), 2);
    assert_eq!(count("INBOX", ONCE), 1);
    assert_eq!(count("INBOX", THIRD), 1, "matched by content, so not added again");
    assert_eq!(count("INBOX", THEIRS), 1);
    assert_eq!(after["INBOX"].len(), 5);
    assert_eq!(count("Projects", ONCE), 1);
    assert_eq!(source["Projects"].len(), after["Projects"].len());

    let (appends, creates) = assert_destination_rule("judy", &judy_logs);
    assert_eq!((appends, creates), (3, 1));

    // Again: nothing more is added.
    let again = mailsave.run_with_stdin(
        &[
            "migrate",
            "Ivan",
            "Judy",
            "--archive",
            &archive_text,
            "--password-stdin",
            "--json",
        ],
        &passwords,
    );
    let totals = again.json()["restore"]["report"]["totals"].clone();
    assert_eq!(totals["added"], 0, "{totals}");
    assert_eq!(whole_account(&mut judy), after);
}

#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a_message_with_a_nul_byte_is_sent_as_it_is_and_what_the_server_made_of_it_is_reported() {
    use mini_imap::{MiniFolder, MiniMessage, MiniServer};
    const PLAIN: &[u8] = b"Subject: plain\r\n\r\nNothing unusual.\r\n";
    const WITH_NUL: &[u8] = b"Subject: nul\r\n\r\nA NUL \0 in the body.\r\n";
    // Dovecot stores no NUL itself, so the archive is made from the
    // tests' own server, which serves the byte as it is.
    let old = MiniServer::start(vec![MiniFolder::new(
        "INBOX",
        vec![MiniMessage::new(1, "", PLAIN), MiniMessage::new(2, "\\Seen", WITH_NUL)],
    )]);
    let mut ken = sign_in("ken");
    ken.empty_the_account();

    let mailsave = Mailsave::new();
    let port = old.port().to_string();
    let added = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "Old",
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
    add_account(&mailsave, "Ken", "ken");
    let dir = tempfile::tempdir().unwrap();
    let archive_text = dir.path().join("Old.mailarc").to_string_lossy().into_owned();
    let backup = mailsave.run_with_password(&["backup", "Old", "--archive", &archive_text], "any");
    assert_eq!(backup.code, 0, "{backup:?}");

    let ken_logs = session_logs(&run_dir(), "ken");
    let run = mailsave.run_with_password(&["restore", &archive_text, "--to", "Ken", "--json"], &password("ken"));
    println!(
        "---- restore of a message with a NUL byte ----\n{}\n{}",
        run.stdout, run.stderr
    );
    assert_eq!(run.code, 0, "{run:?}");
    let value = run.json();
    let report = &value["report"];
    let totals = &report["totals"];
    // Sent with its NUL (the server takes binary literals), not refused
    // and not altered by MailSave.
    assert_eq!(
        (&totals["added"], &totals["failed"]),
        (&serde_json::json!(2), &serde_json::json!(0)),
        "{totals}"
    );
    // Dovecot stores 0x80 where the NUL was. That is reported for what it
    // is: one exact copy, one equivalent, and never "all exact" (VF-6).
    assert_eq!(totals["verifiedExact"], 1, "{totals}");
    assert_eq!(totals["verifiedEquivalent"], 1, "{totals}");
    assert_eq!(report["verification"]["lowestLevel"], "equivalent");
    assert_eq!(report["verification"]["bytePreserving"], "mostly");
    assert!(
        report["verification"]["summary"]
            .as_str()
            .unwrap()
            .contains("Equivalent is not exact"),
        "{report}"
    );
    let delivered = whole_account(&mut ken);
    let stored: Vec<&[u8]> = delivered["INBOX"]
        .iter()
        .map(|message| message.bytes.as_slice())
        .collect();
    assert!(stored.contains(&PLAIN));
    assert!(
        stored.contains(&corpus::as_dovecot_stores(WITH_NUL).as_slice()),
        "the server holds the message with its one known change"
    );
    assert_destination_rule("ken", &ken_logs);

    // A rerun finds both again, the changed one by its signature.
    let again = mailsave.run_with_password(&["restore", &archive_text, "--to", "Ken", "--json"], &password("ken"));
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(again.json()["report"]["totals"]["added"], 0);
    assert_eq!(whole_account(&mut ken)["INBOX"].len(), 2);
}

/// Deletes a folder and makes it again, empty and with a new
/// UIDVALIDITY. The folder is closed first: Dovecot hangs up on a
/// session whose open folder is deleted.
fn recreate(raw: &mut RawImap, wire_name: &str) {
    raw.command("UNSELECT");
    let before = uid_validity(raw, wire_name);
    raw.command(&format!("DELETE \"{wire_name}\""));
    raw.command(&format!("CREATE \"{wire_name}\""));
    assert_ne!(uid_validity(raw, wire_name), before, "the folder is a new one");
}

fn uid_validity(raw: &mut RawImap, wire_name: &str) -> String {
    raw.command(&format!("STATUS \"{wire_name}\" (UIDVALIDITY)"))
        .into_iter()
        .find(|line| line.contains("UIDVALIDITY"))
        .unwrap_or_else(|| panic!("no UIDVALIDITY for {wire_name}"))
}

/// A22 for a destination of a run that syncs flags, from the server's
/// side: reading, `CREATE`, `APPEND`, and on top `SELECT` and
/// `UID STORE` that adds or removes named flags and never names
/// `\Deleted`. Returns how many `APPEND`s and `UID STORE`s were sent.
fn assert_flag_sync_rule(user: &str, before: &[PathBuf]) -> (usize, usize) {
    let verbs = verbs_since(user, before);
    for verb in &verbs {
        assert!(
            corpus::READING_COMMANDS.contains(&verb.as_str())
                || ["CREATE", "APPEND", "SELECT", "UID STORE"].contains(&verb.as_str()),
            "{verb} was sent to the destination"
        );
    }
    for log in session_logs(&run_dir(), user)
        .into_iter()
        .filter(|log| !before.contains(log))
    {
        let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).to_ascii_uppercase();
        for line in text.lines().filter(|line| line.contains(" UID STORE ")) {
            assert!(!line.contains("\\DELETED"), "a flag change named \\Deleted: {line}");
            assert!(
                line.contains(" +FLAGS.SILENT ") || line.contains(" -FLAGS.SILENT "),
                "a flag change that is not add or remove: {line}"
            );
        }
    }
    (
        verbs.iter().filter(|verb| *verb == "APPEND").count(),
        verbs.iter().filter(|verb| *verb == "UID STORE").count(),
    )
}

#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a06_a11_a22_a28_a_migration_rerun_adds_only_new_mail_and_syncs_flags_only_where_it_may() {
    const A: &[u8] = b"Message-ID: <a@example.test>\r\nSubject: a\r\n\r\nRead at first.\r\n";
    const B: &[u8] = b"Message-ID: <b@example.test>\r\nSubject: b\r\n\r\nChanged on both sides.\r\n";
    const C: &[u8] = b"Message-ID: <c@example.test>\r\nSubject: c\r\n\r\nAlready at the destination.\r\n";
    const D: &[u8] = b"Message-ID: <d@example.test>\r\nSubject: d\r\n\r\nIn another folder.\r\n";
    const E: &[u8] = b"Message-ID: <e@example.test>\r\nSubject: e\r\n\r\nArrives later.\r\n";
    let uid_of = |truth: &[Truth], bytes: &[u8]| truth.iter().find(|message| message.bytes == bytes).unwrap().uid;
    let flags_of = |truth: &[Truth], bytes: &[u8]| -> Vec<String> {
        truth
            .iter()
            .find(|message| message.bytes == bytes)
            .unwrap()
            .flags
            .clone()
    };

    let mut laura = sign_in("laura");
    laura.empty_the_account();
    laura.append("INBOX", "\\Seen", A);
    laura.append("INBOX", "", B);
    laura.append("INBOX", "\\Flagged", C);
    laura.command("CREATE \"Work\"");
    laura.append("Work", "$Label1", D);
    let mut mike = sign_in("mike");
    mike.empty_the_account();
    mike.append("INBOX", "", C);

    let mailsave = Mailsave::new();
    add_account(&mailsave, "Laura", "laura");
    add_account(&mailsave, "Mike", "mike");
    let dir = tempfile::tempdir().unwrap();
    let archive_text = dir.path().join("Laura.mailarc").to_string_lossy().into_owned();
    let passwords = format!("{}\n{}\n", password("laura"), password("mike"));
    let migrate = |extra: &[&str]| {
        let mut args = vec![
            "migrate",
            "Laura",
            "Mike",
            "--archive",
            &archive_text,
            "--password-stdin",
            "--json",
        ];
        args.extend_from_slice(extra);
        let run = mailsave.run_with_stdin(&args, &passwords);
        assert!(run.code == 0 || run.code == 1, "{run:?}");
        run.json()["restore"]["report"].clone()
    };
    let laura_logs = session_logs(&run_dir(), "laura");
    let mike_logs = session_logs(&run_dir(), "mike");

    // The first migration: three added, one found there.
    let first = migrate(&[]);
    assert_eq!(
        (
            first["totals"]["added"].as_u64(),
            first["totals"]["matchedExisting"].as_u64()
        ),
        (Some(3), Some(1))
    );
    let (appends, _) = assert_destination_rule("mike", &mike_logs);
    assert_eq!(appends, 3, "a first run changes no flag and opens nothing for writing");

    // Time passes. At the source: E arrives, A is no longer read but
    // flagged, B is answered, C is read. At the destination: somebody
    // flags B.
    let source = laura.truth("INBOX");
    laura.append("INBOX", "", E);
    laura.set_flags("INBOX", uid_of(&source, A), "\\Flagged");
    laura.set_flags("INBOX", uid_of(&source, B), "\\Answered");
    laura.set_flags("INBOX", uid_of(&source, C), "\\Flagged \\Seen");
    let there = mike.truth("INBOX");
    mike.set_flags("INBOX", uid_of(&there, B), "\\Flagged");
    let source_before = whole_account(&mut laura);
    let c_before = mike
        .truth("INBOX")
        .into_iter()
        .find(|message| message.bytes == C)
        .unwrap();
    let mike_logs = session_logs(&run_dir(), "mike");

    let second = migrate(&[]);
    println!("---- totals of the rerun ----\n{}", second["totals"]);
    // A06: only the new message is added.
    assert_eq!(second["totals"]["added"], 1, "{second}");
    assert_eq!(
        second["totals"]["alreadyRestored"], 4,
        "three it added and the one it had found there"
    );
    // A28: A follows the source; B was changed by somebody and is left;
    // C was never MailSave's and is exactly as it was.
    assert_eq!(second["totals"]["flagsUpdated"], 1, "{second}");
    assert_eq!(second["totals"]["flagsChangedElsewhere"], 1, "{second}");
    let after = mike.truth("INBOX");
    assert_eq!(flags_of(&after, A), ["\\Flagged"]);
    assert_eq!(flags_of(&after, B), ["\\Flagged"]);
    assert!(
        after.contains(&c_before),
        "the message that was already there is untouched"
    );
    assert_eq!(after.len(), 4);
    // The source received no write: it is as it was, and its sessions
    // only read.
    assert_eq!(whole_account(&mut laura), source_before);
    for verb in verbs_since("laura", &laura_logs) {
        assert!(
            corpus::READING_COMMANDS.contains(&verb.as_str()),
            "{verb} was sent to the source"
        );
    }
    // A22, from the destination server's own logs.
    let (appends, stores) = assert_flag_sync_rule("mike", &mike_logs);
    assert_eq!(appends, 1);
    assert!(
        (1..=2).contains(&stores),
        "one message, flags added and removed: {stores}"
    );
    assert_eq!(second["commands"]["withinDestinationRule"], true);

    // Once more: nothing to add, nothing to change, nothing written.
    let mike_logs = session_logs(&run_dir(), "mike");
    let third = migrate(&[]);
    assert_eq!(
        (
            third["totals"]["added"].as_u64(),
            third["totals"]["flagsUpdated"].as_u64()
        ),
        (Some(0), Some(0))
    );
    assert_eq!(
        third["totals"]["flagsChangedElsewhere"], 1,
        "B is still somebody else's"
    );
    let (appends, stores) = assert_flag_sync_rule("mike", &mike_logs);
    assert_eq!((appends, stores), (0, 0));
    assert_eq!(mike.truth("INBOX"), after);

    // A11: the destination folder "Work" is deleted and made again, so
    // its UIDVALIDITY is new and the old place of D means nothing. With D
    // put back by hand it is found by content; nothing is added twice.
    let work_before = mike.truth("Work");
    assert_eq!(work_before.len(), 1);
    recreate(&mut mike, "Work");
    mike.append("Work", "", D);
    let fourth = migrate(&[]);
    assert_eq!(fourth["totals"]["added"], 0, "{fourth}");
    assert_eq!(mike.truth("Work").len(), 1, "D is there once");
    // Emptied instead: D is copied again, once.
    recreate(&mut mike, "Work");
    let fifth = migrate(&[]);
    assert_eq!(fifth["totals"]["added"], 1, "{fifth}");
    let work = mike.truth("Work");
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].bytes, D);

    // A11 at the source: "Work" is deleted and made again there with the
    // same message. Every UID is new; the mail is not copied again.
    recreate(&mut laura, "Work");
    laura.append("Work", "$Label1", D);
    let sixth = migrate(&[]);
    assert_eq!(sixth["totals"]["added"], 0, "{sixth}");
    assert_eq!(mike.truth("Work").len(), 1, "D is still there once");
}

/// The message files MailSave holds for direct migrations.
fn spooled_files(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .map(|entry| entry.unwrap().path())
        .map(|path| {
            if path.is_dir() {
                spooled_files(&path)
            } else {
                usize::from(path.extension().is_some_and(|extension| extension == "eml"))
            }
        })
        .sum()
}

#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a31_a_migration_via_archive_and_a_direct_one_give_identical_destinations_and_equivalent_reports() {
    let corpus = corpus::corpus(SEED);
    let total: u64 = corpus.iter().map(|folder| folder.messages.len() as u64).sum();
    let mut nina = sign_in("nina");
    nina.empty_the_account();
    nina.load(&corpus);
    let source = whole_account(&mut nina);
    let mut oscar = sign_in("oscar");
    oscar.empty_the_account();
    let mut peggy = sign_in("peggy");
    peggy.empty_the_account();

    let mailsave = Mailsave::new();
    for (name, user) in [("Nina", "nina"), ("Oscar", "oscar"), ("Peggy", "peggy")] {
        add_account(&mailsave, name, user);
    }
    let dir = tempfile::tempdir().unwrap();
    let archive_text = dir.path().join("Nina.mailarc").to_string_lossy().into_owned();
    let everything = [
        "--include-deleted",
        "--include-trash",
        "--include-junk",
        "--no-role-mapping",
        "--password-stdin",
        "--json",
    ];
    let (nina_logs, peggy_logs) = (session_logs(&run_dir(), "nina"), session_logs(&run_dir(), "peggy"));

    // One way: through an archive that is kept.
    let mut args = vec!["migrate", "Nina", "Oscar", "--archive", &archive_text];
    args.extend_from_slice(&everything);
    let kept = mailsave.run_with_stdin(&args, &format!("{}\n{}\n", password("nina"), password("oscar")));
    assert!(kept.code == 0 || kept.code == 1, "{kept:?}");
    let via_archive = kept.json()["restore"]["report"]["totals"].clone();

    // The other way: directly, through a spool of 256 KB.
    let mut args = vec!["migrate", "Nina", "Peggy", "--direct", "--spool-size", "256K"];
    args.extend_from_slice(&everything);
    let passwords = format!("{}\n{}\n", password("nina"), password("peggy"));
    let moved = mailsave.run_with_stdin(&args, &passwords);
    assert_eq!(moved.code, kept.code, "{moved:?}");
    let direct = moved.json();
    println!(
        "---- mailsave migrate --direct ----\nrounds: {}\nfetched: {}\nspool: {}\ntotals: {}",
        direct["rounds"], direct["fetched"], direct["spool"], direct["totals"]
    );
    assert_eq!(direct["end"], "finished", "{direct}");
    assert!(
        direct["rounds"].as_u64().unwrap() > 1,
        "the spool was filled more than once: {direct}"
    );

    // MG-2, A31: identical destination contents ...
    let through_archive = whole_account(&mut oscar);
    let directly = whole_account(&mut peggy);
    assert_same_mail(&through_archive, &directly);
    assert_eq!(directly.values().map(|folder| folder.len() as u64).sum::<u64>(), total);
    // ... and reports that say the same.
    assert_eq!(direct["totals"], via_archive, "{direct}");
    assert_eq!(direct["totals"]["added"], total);
    assert_eq!(direct["totals"]["verifiedExact"], total);

    // No archive is kept: nothing of the mail is left on this computer.
    assert_eq!(spooled_files(&mailsave.data_dir().join("spool")), 0);
    assert_eq!(direct["spool"]["keptMessages"], 0);

    // The source is as it was and was only read; the destination was only
    // read, given folders and given messages (A22).
    assert_same_mail(&source, &whole_account(&mut nina));
    for verb in verbs_since("nina", &nina_logs) {
        assert!(
            corpus::READING_COMMANDS.contains(&verb.as_str()),
            "{verb} was sent to the source"
        );
    }
    let (appends, _) = assert_destination_rule("peggy", &peggy_logs);
    assert_eq!(appends as u64, total, "one APPEND for each message");

    // A rerun fetches nothing, adds nothing and leaves nothing behind.
    let again = mailsave.run_with_stdin(&args, &passwords);
    assert_eq!(again.code, moved.code, "{again:?}");
    let again = again.json();
    assert_eq!(
        (again["fetched"]["messages"].as_u64(), again["totals"]["added"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(again["totals"]["alreadyRestored"], total);
    assert_same_mail(&directly, &whole_account(&mut peggy));
    for user in ["nina", "oscar", "peggy"] {
        mailsave.assert_canary_nowhere(&password(user));
    }
}
