//! Shared helpers for the M0 IMAP client spike (see `docs/adr/0001-imap-client-library.md`).
//!
//! This is throwaway experiment code. It uses `anyhow` and `unwrap` freely; none of it is
//! meant to be copied into `mailsave-core` as is.

pub mod fake_server;
pub mod msgs;
pub mod next_driver;

use sha2::{Digest, Sha256};

/// Server address and synthetic credentials of the throwaway Dovecot (`dovecot/start.sh`).
pub const DOVECOT_ADDR: &str = "127.0.0.1:10143";
pub const USER: &str = "spike";
pub const PASS: &str = "spike-pass";

/// Short hex SHA-256 for printing.
pub fn sha(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Peak resident set size (VmHWM) and current RSS (VmRSS) of this process, in KiB.
pub fn mem_kib() -> (u64, u64) {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let get = |k: &str| {
        s.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    (get("VmHWM:"), get("VmRSS:"))
}

/// Describe the first difference between two byte strings, for the exact-bytes report.
pub fn diff(expected: &[u8], got: &[u8]) -> String {
    if expected == got {
        return "identical".into();
    }
    let i = expected.iter().zip(got).take_while(|(a, b)| a == b).count();
    let ctx = |b: &[u8]| {
        let s = i.saturating_sub(4);
        let e = (i + 8).min(b.len());
        format!("\"{}\"", b[s.min(e)..e].escape_ascii())
    };
    format!(
        "differs: len {} vs {}, first difference at byte {} (expected {} got {})",
        expected.len(),
        got.len(),
        i,
        ctx(expected),
        ctx(got)
    )
}

pub mod transport;
