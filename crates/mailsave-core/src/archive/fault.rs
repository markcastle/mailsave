//! Fault points for crash tests.
//!
//! The durable write sequence (see [`super::object_store`] and
//! [`super::writer`]) has a few places where a power cut leaves the archive
//! in a distinct state. The code calls [`Faults::check`] at each of them. In
//! a normal build that call does nothing. In a test build a test can arm one
//! point; the call then returns an error from exactly that place, without any
//! of the clean-up the real error paths do, which is what a crash looks like.
//!
//! This is the whole mechanism: one enum and one cell. It was chosen over a
//! file system trait because the interesting boundaries are between steps of
//! the sequence, and a trait wrapping every file call would add an abstraction
//! the product itself never needs.

use super::ArchiveError;

/// A place in the write sequence where a crash can be simulated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FaultPoint {
    /// The temporary file is written and synced, nothing is published.
    AfterTempWrite,
    /// The object is published under its final name, the index knows nothing.
    AfterPublish,
    /// The journal line is on disk, the index transaction is not committed.
    BeforeIndexCommit,
}

/// Holds the armed fault point, if any. Zero-sized outside tests.
#[derive(Debug, Default)]
pub(crate) struct Faults {
    #[cfg(test)]
    armed: std::cell::Cell<Option<FaultPoint>>,
}

impl Faults {
    /// Fails once if `point` is armed. Always succeeds outside tests.
    #[cfg_attr(not(test), allow(clippy::unnecessary_wraps, clippy::unused_self))]
    pub(crate) fn check(&self, point: FaultPoint) -> Result<(), ArchiveError> {
        #[cfg(test)]
        if self.armed.get() == Some(point) {
            self.armed.set(None);
            return Err(ArchiveError::InjectedFault);
        }
        let _ = point;
        Ok(())
    }

    /// Arms one fault point. The next call that reaches it fails.
    #[cfg(test)]
    pub(crate) fn arm(&self, point: FaultPoint) {
        self.armed.set(Some(point));
    }
}
