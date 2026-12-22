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
//!
//! A signal can have a *child* ([`StopSignal::child`]). The child sees
//! everything asked of its parent, and can be asked more on its own without
//! the parent hearing of it. A direct migration uses this: it pauses each
//! fetching round when the spool is full, and that must not look like the
//! person pressing Pause.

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
    /// The signal this one also listens to, if it is a child.
    parent: Option<StopSignal>,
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

    /// A signal that also hears every request made of this one. A request
    /// made of the child stays with the child.
    #[must_use]
    pub fn child(&self) -> Self {
        Self(Arc::new(Inner {
            parent: Some(self.clone()),
            ..Inner::default()
        }))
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
        let own = match self.0.level.load(Ordering::SeqCst) {
            NONE => StopRequest::None,
            PAUSE => StopRequest::Pause,
            _ => StopRequest::Cancel,
        };
        match &self.0.parent {
            Some(parent) => own.max(parent.requested()),
            None => own,
        }
    }

    /// True once [`StopSignal::stop_now`] was called.
    #[must_use]
    pub fn is_stop_now(&self) -> bool {
        self.0.now.load(Ordering::SeqCst) || self.0.parent.as_ref().is_some_and(StopSignal::is_stop_now)
    }

    /// Completes when [`StopSignal::stop_now`] is called; at once if it
    /// already was.
    pub async fn stopped_now(&self) {
        match &self.0.parent {
            // Boxed because a child waits on its parent, which may itself
            // be a child.
            Some(parent) => {
                let parent = Box::pin(parent.stopped_now());
                tokio::select! {
                    () = self.own_stop_now() => {}
                    () = parent => {}
                }
            }
            None => self.own_stop_now().await,
        }
    }

    /// Completes when `stop_now` is called on this very signal.
    async fn own_stop_now(&self) {
        loop {
            // Register for the wake-up before looking at the flag, so a
            // call between the two is not missed.
            let woken = self.0.wake.notified();
            if self.0.now.load(Ordering::SeqCst) {
                return;
            }
            woken.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_child_hears_its_parent_and_keeps_its_own_requests_to_itself() {
        let parent = StopSignal::new();
        let child = parent.child();
        child.request_pause();
        assert_eq!(child.requested(), StopRequest::Pause);
        assert_eq!(
            parent.requested(),
            StopRequest::None,
            "the parent never hears the child"
        );
        parent.request_cancel();
        assert_eq!(child.requested(), StopRequest::Cancel, "the stronger of the two");

        // A stop-now of the parent wakes a waiter on the child, and one on
        // a child of the child.
        let parent = StopSignal::new();
        let child = parent.child();
        let grandchild = child.child();
        let waiter = tokio::spawn({
            let grandchild = grandchild.clone();
            async move { grandchild.stopped_now().await }
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        parent.stop_now();
        waiter.await.unwrap();
        assert!(child.is_stop_now() && grandchild.is_stop_now());

        // A stop-now of the child stays with the child.
        let parent = StopSignal::new();
        let child = parent.child();
        child.stop_now();
        child.stopped_now().await;
        assert!(child.is_stop_now());
        assert!(!parent.is_stop_now());
    }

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
