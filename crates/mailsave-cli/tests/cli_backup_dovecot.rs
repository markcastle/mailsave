//! `mailsave backup` end to end against a real mail server: the local,
//! throwaway Dovecot of `tests/servers/dovecot` (acceptance tests A02, A22
//! and A29 for backup, through the real program).
//!
//! Marked `#[ignore]`: a plain `cargo test` reports it as ignored, never
//! as passed. Run it with:
//!
//! ```text
//! sudo tests/servers/dovecot/start.sh
//! MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_backup_dovecot -- --ignored
//! ```
//!
//! The mailbox is the synthetic A02 corpus, put on the server and read
//! back as the truth by raw IMAP that shares nothing with MailSave
//! (`mailsave-core/tests/common/corpus.rs`). The archive the program wrote
//! is then compared with that truth file by file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../mailsave-core/tests/common/corpus.rs"]
mod corpus;
mod support;

use std::path::{Path, PathBuf};

use corpus::{RawImap, Truth, commands_in, session_logs};
use mailsave_core::archive::{ArchiveReader, FsArchiveReader, SourcePresence};
use sha2::{Digest, Sha256};
use support::{Mailsave, assert_read_only};

const USER: &str = "dave";
const PASSWORD: &str = "dave-synthetic-pass";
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

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Compares one archived folder with the server's truth, reading the
/// `.eml` files themselves.
fn assert_folder_matches(archive: &Path, name: &str, truth: &[Truth]) {
    let reader = FsArchiveReader::open(archive).unwrap();
    let account = reader.accounts().unwrap().remove(0);
    let folder = reader
        .folders(account.id())
        .unwrap()
        .into_iter()
        .find(|folder| folder.display_name == name)
        .unwrap_or_else(|| panic!("the archive has no folder \"{name}\""));
    let stored: Vec<_> = reader
        .messages(folder.id, None, 1_000_000)
        .unwrap()
        .into_iter()
        .filter(|message| message.source_presence == SourcePresence::Present)
        .collect();
    assert_eq!(stored.len(), truth.len(), "occurrences in \"{name}\"");
    for wanted in truth {
        let message = stored
            .iter()
            .find(|message| message.source.uid.get() == wanted.uid)
            .unwrap_or_else(|| panic!("UID {} of \"{name}\" is not archived", wanted.uid));
        let hash = message.object_hash.to_hex();
        assert_eq!(
            hash,
            sha256_hex(&wanted.bytes),
            "SHA-256 of UID {} in \"{name}\"",
            wanted.uid
        );
        let file = archive.join("objects").join(&hash[..2]).join(format!("{hash}.eml"));
        assert!(
            std::fs::read(&file).unwrap() == wanted.bytes,
            "bytes of UID {} in \"{name}\"",
            wanted.uid
        );
        let mut flags: Vec<String> = message
            .flags
            .iter()
            .filter(|flag| !flag.eq_ignore_ascii_case("\\Recent"))
            .map(str::to_owned)
            .collect();
        flags.sort();
        assert_eq!(flags, wanted.flags, "flags of UID {} in \"{name}\"", wanted.uid);
    }
}

#[test]
#[ignore = "needs the local test Dovecot: tests/servers/dovecot/start.sh, then MAILSAVE_TEST_DOVECOT=127.0.0.1:11143"]
fn a02_a29_the_program_backs_up_the_synthetic_mailbox_exactly_and_a_rerun_stores_nothing() {
    let (host, port) = server();
    let corpus = corpus::corpus(SEED);
    let total: u64 = corpus.iter().map(|folder| folder.messages.len() as u64).sum();
    assert!(total > 1000);
    let mut raw = RawImap::sign_in(&format!("{host}:{port}"), USER, PASSWORD);
    raw.empty_the_account();
    raw.load(&corpus);
    let truth: Vec<(&str, Vec<Truth>)> = corpus
        .iter()
        .map(|folder| (folder.display_name, raw.truth(folder.wire_name)))
        .collect();

    let mailsave = Mailsave::new();
    let added = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "Dave",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        USER,
        "--security",
        "plaintext",
        "--accept-plaintext-risk",
        "--do-not-save-password",
    ]);
    assert_eq!(added.code, 0, "{added:?}");
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Dave.mailarc");
    let archive_text = archive.to_string_lossy().into_owned();

    // The first backup, as a person sees it.
    let logs_before = session_logs(&run_dir(), USER);
    let first = mailsave.run_with_password(&["backup", "Dave", "--archive", &archive_text], PASSWORD);
    assert_eq!(first.code, 0, "{first:?}");
    println!("---- mailsave backup (first run) ----\n{}", first.stdout);
    assert!(first.stdout.contains("The backup completed."), "{}", first.stdout);
    assert!(first.stdout.contains(&format!("{total} stored")), "{}", first.stdout);
    assert!(
        first.stdout.contains("The archive is complete as of this run."),
        "{}",
        first.stdout
    );

    // Every occurrence, exact bytes, flags, in every folder (Unicode names
    // and the empty folder included).
    for (name, messages) in &truth {
        assert_folder_matches(&archive, name, messages);
    }

    // A22 from the server's side: only reading commands arrived.
    let mut seen_commands = 0;
    for log in session_logs(&run_dir(), USER)
        .into_iter()
        .filter(|log| !logs_before.contains(log))
    {
        for (verb, line) in commands_in(&log) {
            assert!(corpus::READING_COMMANDS.contains(&verb.as_str()), "{verb}: {line}");
            seen_commands += 1;
        }
    }
    assert!(
        seen_commands > 1000,
        "the server logged MailSave's sessions ({seen_commands} commands)"
    );

    // A rerun with no changes: exit 0, nothing stored, as JSON.
    let rerun = mailsave.run_with_password(&["backup", "Dave", "--archive", &archive_text, "--json"], PASSWORD);
    assert_eq!(rerun.code, 0, "{rerun:?}");
    let rerun = rerun.json();
    assert_eq!(rerun["status"], "ok");
    assert_eq!(rerun["report"]["totals"]["stored"], 0);
    assert_eq!(rerun["report"]["totals"]["alreadyPresent"], total);
    assert_eq!(rerun["report"]["totals"]["flagsUpdated"], 0);
    assert_read_only(&rerun["report"]);

    // Verify, report and the archive summary.
    let verify = mailsave.run(&["verify", &archive_text]);
    assert_eq!(verify.code, 0, "{verify:?}");
    println!("---- mailsave verify ----\n{}", verify.stdout);
    let job = rerun["job"]["id"].as_str().unwrap();
    let report = mailsave.run(&["report", job]);
    assert_eq!(report.code, 0, "{report:?}");
    println!("---- mailsave report (the rerun) ----\n{}", report.stdout);
    let shown = mailsave.run(&["archives", "show", &archive_text]);
    assert_eq!(shown.code, 0, "{shown:?}");
    println!("---- mailsave archives show ----\n{}", shown.stdout);
    assert!(
        shown.stdout.contains("Gr\u{fc}\u{df}e"),
        "Unicode folder names are shown as people read them"
    );
    assert!(shown.stdout.contains("\u{65e5}\u{672c}\u{8a9e}"), "{}", shown.stdout);
    assert!(shown.stdout.contains("Empty: 0 messages"), "{}", shown.stdout);

    // The password is in nothing that was printed or stored.
    mailsave.assert_canary_nowhere(PASSWORD);
}
