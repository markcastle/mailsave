//! Memory bounds of a backup (acceptance test A20), measured on the real
//! program.
//!
//! What is measured: the peak resident set size of the `mailsave` process
//! (`VmHWM` in `/proc/<pid>/status`, the kernel's own high-water mark),
//! read every few milliseconds until the process exits. It covers
//! everything the process holds: the program itself, the async runtime,
//! SQLite, the IMAP library's buffers and the messages in flight. The
//! server is the test's own (`mini_imap.rs`) and makes each message from
//! its UID when asked, so nothing here depends on the server's memory.
//!
//! The limits asserted are deliberately loose multiples of what was
//! measured (the numbers are in `docs/STATUS.md`): they are there to catch
//! a change that makes memory grow with the size of a folder or holds a
//! message several times over, not to pin a number.
//!
//! Linux only, because `/proc` is how the peak is read. The engine code is
//! the same on every platform.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../mailsave-core/tests/common/mini_imap.rs"]
mod mini_imap;
mod support;

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mini_imap::{MiniFolder, MiniServer};
use support::Mailsave;

const MIB: u64 = 1024 * 1024;

/// What one measured run of the program did.
struct Measured {
    code: i32,
    stdout: String,
    peak_rss_bytes: u64,
    seconds: f64,
}

fn peak_rss(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let kilobytes: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kilobytes * 1024)
}

fn measure(mailsave: &Mailsave, args: &[&str]) -> Measured {
    let started = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .arg("--data-dir")
        .arg(mailsave.data_dir())
        .args(args)
        .arg("--password-stdin")
        .env_remove("MAILSAVE_DATA_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"synthetic-pass\n").unwrap();
    let mut peak = 0;
    let status = loop {
        if let Some(now) = peak_rss(child.id()) {
            peak = peak.max(now);
        }
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut stdout = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut stdout).unwrap();
    Measured {
        code: status.code().unwrap(),
        stdout,
        peak_rss_bytes: peak,
        seconds: started.elapsed().as_secs_f64(),
    }
}

fn setup(folders: Vec<MiniFolder>) -> (Mailsave, MiniServer, tempfile::TempDir) {
    let server = MiniServer::start(folders);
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
    (mailsave, server, tempfile::tempdir().unwrap())
}

#[test]
fn a_100_000_message_inventory_does_not_make_memory_grow_with_the_folder() {
    // The same plan for a folder of 1,000 and of 100,000 messages.
    let plan = |count: u32| {
        let (mailsave, _server, dir) = setup(vec![MiniFolder::generated("INBOX", count, 400)]);
        let archive = dir.path().join("Mini.mailarc").to_string_lossy().into_owned();
        let run = measure(
            &mailsave,
            &["backup", "Mini", "--archive", &archive, "--dry-run", "--json"],
        );
        assert_eq!(run.code, 0, "{}", run.stdout);
        let json: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!(json["plan"]["estimate"]["messagesToFetch"], count);
        assert_eq!(json["plan"]["estimate"]["bytesToFetch"], u64::from(count) * 400);
        run
    };
    let small = plan(1_000);
    let large = plan(100_000);
    println!(
        "A20 inventory: 1,000 messages peak {:.1} MiB in {:.1} s; 100,000 messages peak {:.1} MiB in {:.1} s",
        small.peak_rss_bytes as f64 / MIB as f64,
        small.seconds,
        large.peak_rss_bytes as f64 / MIB as f64,
        large.seconds
    );
    // A hundred times the messages may cost the list of UIDs (four bytes
    // each, held a few times over while it is sorted and compared) and
    // little else. Holding per-message metadata for the whole folder would
    // be tens of megabytes.
    let growth = large.peak_rss_bytes.saturating_sub(small.peak_rss_bytes);
    assert!(
        growth < 16 * MIB,
        "memory grew by {growth} bytes for 99,000 more messages"
    );
    assert!(large.peak_rss_bytes < 96 * MIB, "{} bytes", large.peak_rss_bytes);
}

#[test]
fn large_messages_stay_within_the_in_flight_budget() {
    const MESSAGE: u64 = 16 * MIB;
    // A baseline with small messages, then six messages of 16 MiB.
    let run = |count: u32, body: usize| {
        let (mailsave, _server, dir) = setup(vec![MiniFolder::generated("INBOX", count, body)]);
        let archive = dir.path().join("Mini.mailarc").to_string_lossy().into_owned();
        let run = measure(
            &mailsave,
            &[
                "backup",
                "Mini",
                "--archive",
                &archive,
                "--max-message-size",
                "32M",
                "--json",
            ],
        );
        assert_eq!(run.code, 0, "{}", run.stdout);
        let json: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!(json["report"]["totals"]["stored"], count);
        assert_eq!(json["report"]["verification"]["messagesIntact"], count);
        run
    };
    let baseline = run(6, 2_000);
    let large = run(6, MESSAGE as usize);
    let extra = large.peak_rss_bytes.saturating_sub(baseline.peak_rss_bytes);
    println!(
        "A20 large messages: baseline peak {:.1} MiB; six 16 MiB messages peak {:.1} MiB ({:.2} x one message on top) in {:.1} s, {:.1} MiB/s",
        baseline.peak_rss_bytes as f64 / MIB as f64,
        large.peak_rss_bytes as f64 / MIB as f64,
        extra as f64 / MESSAGE as f64,
        large.seconds,
        6.0 * 16.0 / large.seconds
    );
    // One message at a time: the IMAP library holds a message about twice
    // while it is received (ADR 0001), and the engine holds it once more
    // while it is written. Six messages must not add up.
    assert!(
        extra < 4 * MESSAGE,
        "six 16 MiB messages cost {extra} bytes of extra memory: more than four times one message"
    );
}

/// The whole journey at size: plan, copy and verify 100,000 messages.
/// Slow (minutes, because every message is synced to disk), so it is not
/// part of the usual run.
#[test]
#[ignore = "slow: backs up 100,000 messages; run with --ignored to measure"]
fn a_100_000_message_backup_runs_in_flat_memory() {
    const COUNT: u32 = 100_000;
    let (mailsave, _server, dir) = setup(vec![MiniFolder::generated("INBOX", COUNT, 400)]);
    let archive = dir.path().join("Mini.mailarc").to_string_lossy().into_owned();
    let first = measure(&mailsave, &["backup", "Mini", "--archive", &archive, "--json"]);
    assert_eq!(first.code, 0, "{}", first.stdout);
    let json: serde_json::Value = serde_json::from_str(&first.stdout).unwrap();
    assert_eq!(json["report"]["totals"]["stored"], COUNT);
    assert_eq!(json["report"]["verification"]["messagesIntact"], COUNT);
    let rerun = measure(&mailsave, &["backup", "Mini", "--archive", &archive, "--json"]);
    assert_eq!(rerun.code, 0, "{}", rerun.stdout);
    let json: serde_json::Value = serde_json::from_str(&rerun.stdout).unwrap();
    assert_eq!(json["report"]["totals"]["stored"], 0);
    assert_eq!(json["report"]["totals"]["alreadyPresent"], COUNT);
    println!(
        "A20 full backup: 100,000 messages in {:.0} s ({:.0} messages/s), peak {:.1} MiB; rerun {:.1} s, peak {:.1} MiB",
        first.seconds,
        f64::from(COUNT) / first.seconds,
        first.peak_rss_bytes as f64 / MIB as f64,
        rerun.seconds,
        rerun.peak_rss_bytes as f64 / MIB as f64
    );
    assert!(first.peak_rss_bytes < 128 * MIB, "{} bytes", first.peak_rss_bytes);
    assert!(rerun.peak_rss_bytes < 128 * MIB, "{} bytes", rerun.peak_rss_bytes);
}
