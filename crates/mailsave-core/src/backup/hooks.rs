//! Test-only stopping points inside a backup or a restore (acceptance
//! test A10).
//!
//! To prove that a kill at any moment leaves a usable archive, and a
//! destination with no message twice, a test has
//! to kill the real program at a known moment. The engine therefore calls
//! [`reach`] at the interesting places. In a normal build that function is
//! empty and compiles to nothing.
//!
//! With the `test-hooks` cargo feature, and only then, [`reach`] looks at
//! two environment variables:
//!
//! - `MAILSAVE_TEST_HOLD_AT`: the name of a point, optionally followed by
//!   `:n` to mean the n-th time it is reached (default the first);
//! - `MAILSAVE_TEST_HOLD_FILE`: a file to create when that moment comes.
//!
//! When the moment comes the function creates the file and then waits for
//! ever. The test sees the file and sends the process a real `SIGKILL`.
//! Nothing here calls `exit` or simulates a crash: the kill is real.
//!
//! The feature cannot reach a shipped program by accident: no default
//! feature set includes it, the release tooling never names it (a test
//! checks both), and the crate refuses to compile with it in a build
//! without debug assertions, which every release profile is.

#[cfg(all(feature = "test-hooks", not(debug_assertions)))]
compile_error!("the `test-hooks` feature is for tests only and must never be part of a release build");

/// A place in a backup or a restore where a test may stop the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPoint {
    /// A message's bytes are durable in the object store; the index does
    /// not know it yet.
    AfterObjectWrite,
    /// The message's index row and journal line are committed.
    AfterIndexCommit,
    /// A folder is partly done: a message of it has been handled.
    MidFolder,
    /// A restore has written down that it is about to send a message
    /// and has not sent it.
    RestoreBeforeAppend,
    /// The destination has accepted a message; the restore has not
    /// written that down yet.
    RestoreAfterAppend,
}

impl HookPoint {
    /// The name used in `MAILSAVE_TEST_HOLD_AT`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::AfterObjectWrite => "after_object_write",
            Self::AfterIndexCommit => "after_index_commit",
            Self::MidFolder => "mid_folder",
            Self::RestoreBeforeAppend => "restore_before_append",
            Self::RestoreAfterAppend => "restore_after_append",
        }
    }
}

/// True if this build honours the test hooks. Always false in a shipped
/// program.
#[must_use]
pub const fn compiled_in() -> bool {
    cfg!(feature = "test-hooks")
}

/// Marks that the backup reached `point`. Does nothing unless the crate
/// was built with `test-hooks` and the environment asks for this point.
#[cfg(not(feature = "test-hooks"))]
#[inline(always)]
pub fn reach(_point: HookPoint) {}

/// Marks that the backup reached `point`: if the environment asks for this
/// point, creates the hold file and waits to be killed.
#[cfg(feature = "test-hooks")]
pub fn reach(point: HookPoint) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static REACHED: [AtomicU64; 5] = [
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
    ];

    let Ok(wanted) = std::env::var("MAILSAVE_TEST_HOLD_AT") else {
        return;
    };
    let (name, nth) = match wanted.split_once(':') {
        Some((name, nth)) => (name, nth.parse::<u64>().unwrap_or(1)),
        None => (wanted.as_str(), 1),
    };
    if name != point.name() {
        return;
    }
    let slot = match point {
        HookPoint::AfterObjectWrite => 0,
        HookPoint::AfterIndexCommit => 1,
        HookPoint::MidFolder => 2,
        HookPoint::RestoreBeforeAppend => 3,
        HookPoint::RestoreAfterAppend => 4,
    };
    if REACHED[slot].fetch_add(1, Ordering::SeqCst) + 1 != nth {
        return;
    }
    if let Ok(file) = std::env::var("MAILSAVE_TEST_HOLD_FILE") {
        let _ = std::fs::write(file, point.name());
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_points_have_distinct_names() {
        let names = [
            HookPoint::AfterObjectWrite.name(),
            HookPoint::AfterIndexCommit.name(),
            HookPoint::MidFolder.name(),
            HookPoint::RestoreBeforeAppend.name(),
            HookPoint::RestoreAfterAppend.name(),
        ];
        assert_eq!(
            names,
            [
                "after_object_write",
                "after_index_commit",
                "mid_folder",
                "restore_before_append",
                "restore_after_append"
            ]
        );
    }

    #[cfg(not(feature = "test-hooks"))]
    #[test]
    fn a_normal_build_has_no_hooks_and_reaching_a_point_does_nothing() {
        assert!(!compiled_in());
        // Returns at once whatever the environment says: nothing reads it.
        reach(HookPoint::AfterObjectWrite);
        reach(HookPoint::AfterIndexCommit);
        reach(HookPoint::MidFolder);
        reach(HookPoint::RestoreBeforeAppend);
        reach(HookPoint::RestoreAfterAppend);
    }
}
