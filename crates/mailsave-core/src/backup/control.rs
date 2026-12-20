//! Asking a running backup to stop.
//!
//! A [`StopSignal`] is shared between whoever asks (a Ctrl-C handler, a
//! Pause button, another process through the job database) and the engine.
//! There are three strengths:
//!
//! | Request | Effect |
//! |---|---|
//! | pause | The engine finishes the message it is on, closes the folder scan and the run cleanly, and the job becomes `paused`. |
//! | cancel | The same safe stop; the job becomes `cancelled`. Mail already archived stays (J-2). |
//! | stop now | Added to either: the engine does not wait for the message that is in flight. The network read is dropped at once. Whatever was committed stays committed, so the archive is as consistent as after a pause. |
//!
//! A request can only get stronger: a pause can become a cancel, never the
//! other way round.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use tokio::sync::Notify;

/// What the engine has been asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StopRequest {
    /// Keep going.
    None,
    /// Stop at the next safe boundary; the job can be resumed.
    Pause,
    /// Stop at the next safe boundary; the job is over.
    Cancel,
}

const NONE: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

#[derive(Debug, Default)]
struct Inner {
    level: AtomicU8,
    now: AtomicBool,
    wake: Notify,
}

/// A request to stop, shared by cloning.
#[derive(Debug, Clone, Default)]
pub struct StopSignal(Arc<Inner>);

impl StopSignal {
    /// A signal nobody has raised.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks for a pause at the next safe boundary (between two messages).
    pub fn request_pause(&self) {
        self.0.level.fetch_max(PAUSE, Ordering::SeqCst);
    }

    /// Asks for the job to end at the next safe boundary.
    pub fn request_cancel(&self) {
        self.0.level.fetch_max(CANCEL, Ordering::SeqCst);
    }

    /// Asks the engine not to wait for the message in flight. If nothing
    /// was asked before, this also asks for a pause.
    pub fn stop_now(&self) {
        self.request_pause();
        self.0.now.store(true, Ordering::SeqCst);
        self.0.wake.notify_waiters();
    }

    /// What has been asked for so far.
    #[must_use]
    pub fn requested(&self) -> StopRequest {
        match self.0.level.load(Ordering::SeqCst) {
            NONE => StopRequest::None,
            PAUSE => StopRequest::Pause,
            _ => StopRequest::Cancel,
        }
    }

    /// True once [`StopSignal::stop_now`] was called.
    #[must_use]
    pub fn is_stop_now(&self) -> bool {
        self.0.now.load(Ordering::SeqCst)
    }

    /// Completes when [`StopSignal::stop_now`] is called; at once if it
    /// already was.
    pub async fn stopped_now(&self) {
        loop {
            // Register for the wake-up before looking at the flag, so a
            // call between the two is not missed.
            let woken = self.0.wake.notified();
            if self.is_stop_now() {
                return;
            }
            woken.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_only_gets_stronger() {
        let signal = StopSignal::new();
        assert_eq!(signal.requested(), StopRequest::None);
        signal.request_pause();
        assert_eq!(signal.requested(), StopRequest::Pause);
        signal.request_cancel();
        assert_eq!(signal.requested(), StopRequest::Cancel);
        signal.request_pause();
        assert_eq!(signal.requested(), StopRequest::Cancel);
        assert!(!signal.is_stop_now());
        assert!(StopRequest::None < StopRequest::Pause && StopRequest::Pause < StopRequest::Cancel);
    }

    #[tokio::test]
    async fn stop_now_wakes_a_waiter_and_implies_a_pause() {
        let signal = StopSignal::new();
        let waiter = tokio::spawn({
            let signal = signal.clone();
            async move { signal.stopped_now().await }
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        signal.stop_now();
        waiter.await.unwrap();
        assert_eq!(signal.requested(), StopRequest::Pause);
        assert!(signal.is_stop_now());
        // Already raised: returns at once.
        signal.stopped_now().await;
        // A cancel asked for earlier stays a cancel.
        let cancelled = StopSignal::new();
        cancelled.request_cancel();
        cancelled.stop_now();
        assert_eq!(cancelled.requested(), StopRequest::Cancel);
    }
}
