//! The archive on its own thread.
//!
//! The archive is synchronous: SQLite and `fsync`. The network side is
//! async. They meet here. [`ArchiveThread`] owns the archive writer on a
//! dedicated operating-system thread and runs one closure on it at a time;
//! the async side awaits the answer.
//!
//! Why this shape:
//!
//! - **The async thread never blocks on the disk.** While a 60 MB message
//!   is being synced, timers and stop requests still run.
//! - **A slow disk slows the network down instead of filling memory.** The
//!   hand-over holds one request. The engine awaits each answer before it
//!   fetches the next message, so at most one fetched message exists at a
//!   time, whatever the disk does (RL-2, RL-4). There is no queue to grow.
//! - **One writer, in order.** Every archive call goes through the one
//!   thread, so the order of calls is the order they were made.
//!
//! The thread ends when the [`ArchiveThread`] is finished or dropped;
//! [`ArchiveThread::finish`] hands the archive back so it can be closed.

use std::thread::JoinHandle;

use tokio::sync::{mpsc, oneshot};

/// The archive thread ended before it could answer, which only happens if
/// a call on it panicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the part of MailSave that writes the archive stopped unexpectedly. Nothing that was already saved is lost; run the backup again"
)]
pub struct ArchiveThreadGone;

type Work<A> = Box<dyn FnOnce(&mut A) + Send>;

/// An archive handle living on its own thread.
#[derive(Debug)]
pub struct ArchiveThread<A> {
    sender: mpsc::Sender<Work<A>>,
    thread: JoinHandle<A>,
}

impl<A: Send + 'static> ArchiveThread<A> {
    /// Moves `archive` onto a new thread.
    ///
    /// # Errors
    ///
    /// The operating system's error if no thread can be started.
    pub fn start(archive: A) -> std::io::Result<Self> {
        // One request in hand-over at a time: see the module notes.
        let (sender, mut receiver) = mpsc::channel::<Work<A>>(1);
        let thread = std::thread::Builder::new()
            .name("mailsave-archive".to_owned())
            .spawn(move || {
                let mut archive = archive;
                while let Some(work) = receiver.blocking_recv() {
                    work(&mut archive);
                }
                archive
            })?;
        Ok(Self { sender, thread })
    }

    /// Runs `work` on the archive thread and waits for its result.
    ///
    /// # Errors
    ///
    /// [`ArchiveThreadGone`] if the thread has ended.
    pub async fn call<R, F>(&self, work: F) -> Result<R, ArchiveThreadGone>
    where
        R: Send + 'static,
        F: FnOnce(&mut A) -> R + Send + 'static,
    {
        let (answer, result) = oneshot::channel();
        let work: Work<A> = Box::new(move |archive| {
            // The caller may have stopped waiting; the work was still done.
            let _ = answer.send(work(archive));
        });
        self.sender.send(work).await.map_err(|_| ArchiveThreadGone)?;
        result.await.map_err(|_| ArchiveThreadGone)
    }

    /// Ends the thread and returns the archive, so it can be closed.
    ///
    /// # Errors
    ///
    /// [`ArchiveThreadGone`] if the thread panicked.
    pub fn finish(self) -> Result<A, ArchiveThreadGone> {
        drop(self.sender);
        self.thread.join().map_err(|_| ArchiveThreadGone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn calls_run_in_order_on_the_other_thread_and_the_value_comes_back() {
        let here = std::thread::current().id();
        let thread = ArchiveThread::start(Vec::<u32>::new()).unwrap();
        for n in 0..50 {
            let there = thread
                .call(move |list| {
                    list.push(n);
                    std::thread::current().id()
                })
                .await
                .unwrap();
            assert_ne!(there, here);
        }
        let length = thread.call(|list| list.len()).await.unwrap();
        assert_eq!(length, 50);
        let list = thread.finish().unwrap();
        assert_eq!(list, (0..50).collect::<Vec<u32>>());
    }

    #[tokio::test]
    async fn a_panic_on_the_thread_is_an_error_and_not_a_hang() {
        let thread = ArchiveThread::start(0u8).unwrap();
        let outcome = thread.call(|_| -> u8 { panic!("simulated bug") }).await;
        assert_eq!(outcome, Err(ArchiveThreadGone));
        assert_eq!(thread.call(|value| *value).await, Err(ArchiveThreadGone));
        assert_eq!(thread.finish(), Err(ArchiveThreadGone));
        assert!(ArchiveThreadGone.to_string().contains("run the backup again"));
    }
}
