//! Progress of a running backup, as snapshots a front end can show.
//!
//! The engine keeps exact counters and publishes a [`BackupProgress`]
//! snapshot through a [`ProgressSink`]. Three rules from the specification
//! shape this file:
//!
//! - **Real numbers (UI-1, UI-2).** Every count is a count of messages or
//!   bytes that were really seen. Totals taken from the plan can still
//!   change and are marked as estimates.
//! - **A moving average, and no guess before it means something (UI-3).**
//!   [`Throughput`] averages over the last ten seconds and gives no rate
//!   until three seconds of work are behind it; without a rate there is no
//!   remaining-time figure.
//! - **About four snapshots a second (RL-8).** [`Coalescer`] lets one
//!   snapshot through per quarter second and drops the ones in between,
//!   because each snapshot is complete and a newer one replaces an older
//!   one. Final and user-action snapshots always go through.
//!
//! Snapshots are hints. The job record and the archive are the truth.

use std::collections::VecDeque;
use std::time::Duration;

use serde::Serialize;

/// The shortest time between two ordinary progress snapshots: about four
/// a second (RL-8).
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// The message counts of a backup, each shown separately (UI-2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MessageCounts {
    /// Messages the server listed in the folders handled so far.
    pub discovered: u64,
    /// New messages stored in the archive by this run.
    pub stored: u64,
    /// Messages the archive already had.
    pub already_present: u64,
    /// Messages matched by content to an archived copy after the server
    /// renumbered the folder (a UIDVALIDITY change).
    pub rebound: u64,
    /// Archived messages whose flags were brought up to date.
    pub flags_updated: u64,
    /// Messages that were in the plan and gone when they were asked for.
    pub vanished: u64,
    /// Messages that could not be fetched or stored. Each has a reason in
    /// the report.
    pub failed: u64,
    /// Messages left for the next run: they arrived after the plan was
    /// made, or the run was stopped before reaching them.
    pub skipped: u64,
}

/// One snapshot of a backup's progress.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BackupProgress {
    /// The job this is about.
    pub job_id: String,
    /// Increases with every snapshot of a job, so a late one can be told
    /// from a newer one.
    pub revision: u64,
    /// `connecting`, `copying`, `verifying` or `finished`.
    pub phase: &'static str,
    /// Folders in the plan.
    pub folders_total: u64,
    /// Folders finished, whatever their outcome.
    pub folders_done: u64,
    /// The display name of the folder being worked on.
    pub current_folder: Option<String>,
    /// The message counts so far.
    pub messages: MessageCounts,
    /// Messages still to look at, from the plan. An estimate.
    pub messages_pending: u64,
    /// Bytes stored by this run. Real.
    pub bytes_stored: u64,
    /// Bytes the plan expects this run to download, from the sizes the
    /// server announced. An estimate.
    pub bytes_expected: u64,
    /// Always true: `messagesPending` and `bytesExpected` come from the
    /// plan and from sizes the server announced (UI-1, PL-3).
    pub totals_are_estimates: bool,
    /// Bytes per second over the last few seconds, once that is meaningful.
    pub bytes_per_second: Option<u64>,
    /// Seconds left at the current rate, once that is meaningful. Based on
    /// the estimates above, so an estimate itself.
    pub seconds_remaining: Option<u64>,
    /// Seconds since the run started.
    pub seconds_elapsed: u64,
}

/// Where snapshots go: a callback, a channel, anything.
///
/// Called on the thread that drives the engine, between two steps of the
/// work, so it must return quickly and must not block.
pub trait ProgressSink: Send {
    /// Takes one snapshot.
    fn publish(&mut self, progress: &BackupProgress);
}

impl<F: FnMut(&BackupProgress) + Send> ProgressSink for F {
    fn publish(&mut self, progress: &BackupProgress) {
        self(progress);
    }
}

/// A sink that sends each snapshot into a Tokio channel, for a front end
/// on another thread. A full channel or a receiver that is gone drops the
/// snapshot: the engine never waits for a reader.
#[derive(Debug, Clone)]
pub struct ChannelSink(pub tokio::sync::mpsc::Sender<BackupProgress>);

impl ProgressSink for ChannelSink {
    fn publish(&mut self, progress: &BackupProgress) {
        let _ = self.0.try_send(progress.clone());
    }
}

/// A sink that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn publish(&mut self, _progress: &BackupProgress) {}
}

/// Lets about four snapshots a second through (RL-8).
#[derive(Debug)]
pub struct Coalescer<S> {
    sink: S,
    last: Option<Duration>,
}

impl<S: ProgressSink> Coalescer<S> {
    /// Wraps a sink.
    pub fn new(sink: S) -> Self {
        Self { sink, last: None }
    }

    /// Publishes `progress` if a quarter second has passed since the last
    /// one; otherwise drops it. `now` is the time since the run started.
    /// Returns whether it was published.
    pub fn offer(&mut self, now: Duration, progress: &BackupProgress) -> bool {
        if self
            .last
            .is_some_and(|last| now.saturating_sub(last) < PROGRESS_INTERVAL)
        {
            return false;
        }
        self.publish(now, progress);
        true
    }

    /// Publishes `progress` whatever the time: for the last snapshot of a
    /// run and for the answer to a user action.
    pub fn publish(&mut self, now: Duration, progress: &BackupProgress) {
        self.last = Some(now);
        self.sink.publish(progress);
    }
}

/// A moving average of bytes per second (UI-3).
#[derive(Debug, Clone, Default)]
pub struct Throughput {
    /// (time, total bytes at that time), oldest first.
    samples: VecDeque<(Duration, u64)>,
}

impl Throughput {
    /// The stretch of time the average covers.
    pub const WINDOW: Duration = Duration::from_secs(10);
    /// The shortest stretch that gives a rate worth showing.
    pub const MIN_SPAN: Duration = Duration::from_secs(3);

    /// An average with nothing recorded.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `total_bytes` had been stored by `now`.
    pub fn record(&mut self, now: Duration, total_bytes: u64) {
        self.samples.push_back((now, total_bytes));
        // Keep one sample older than the window as the far end of the span.
        while self.samples.len() > 2
            && self
                .samples
                .get(1)
                .is_some_and(|(time, _)| now.saturating_sub(*time) >= Self::WINDOW)
        {
            self.samples.pop_front();
        }
    }

    /// Bytes per second over the window, or `None` until at least
    /// [`Throughput::MIN_SPAN`] of work has been recorded.
    #[must_use]
    pub fn bytes_per_second(&self) -> Option<u64> {
        let (first_time, first_bytes) = *self.samples.front()?;
        let (last_time, last_bytes) = *self.samples.back()?;
        let span = last_time.saturating_sub(first_time);
        if span < Self::MIN_SPAN {
            return None;
        }
        let bytes = last_bytes.saturating_sub(first_bytes);
        Some((bytes as f64 / span.as_secs_f64()) as u64)
    }

    /// Seconds until `remaining_bytes` are done at the current rate, or
    /// `None` when there is no meaningful rate or the rate is zero.
    #[must_use]
    pub fn seconds_remaining(&self, remaining_bytes: u64) -> Option<u64> {
        let rate = self.bytes_per_second().filter(|rate| *rate > 0)?;
        Some(remaining_bytes.div_ceil(rate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(revision: u64) -> BackupProgress {
        BackupProgress {
            job_id: "job".into(),
            revision,
            phase: "copying",
            folders_total: 2,
            folders_done: 0,
            current_folder: Some("INBOX".into()),
            messages: MessageCounts::default(),
            messages_pending: 10,
            bytes_stored: 0,
            bytes_expected: 1000,
            totals_are_estimates: true,
            bytes_per_second: None,
            seconds_remaining: None,
            seconds_elapsed: 0,
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn about_four_snapshots_a_second_get_through_and_final_ones_always_do() {
        let mut seen: Vec<u64> = Vec::new();
        {
            let mut coalescer = Coalescer::new(|progress: &BackupProgress| seen.push(progress.revision));
            // One offer every 10 ms for two seconds.
            let mut published = 0;
            for step in 0..200u64 {
                if coalescer.offer(ms(step * 10), &snapshot(step)) {
                    published += 1;
                }
            }
            assert_eq!(published, 8, "two seconds at four a second");
            // A final snapshot goes through even right after another one.
            coalescer.publish(ms(1990), &snapshot(999));
        }
        assert_eq!(seen.len(), 9);
        assert_eq!(seen.first(), Some(&0));
        assert_eq!(seen.last(), Some(&999));
    }

    #[test]
    fn a_snapshot_is_camel_case_json_and_says_its_totals_are_estimates() {
        let value = serde_json::to_value(snapshot(3)).unwrap();
        assert_eq!(value["jobId"], "job");
        assert_eq!(value["totalsAreEstimates"], true);
        assert_eq!(value["messages"]["alreadyPresent"], 0);
        assert_eq!(value["messages"]["flagsUpdated"], 0);
        assert!(value["bytesPerSecond"].is_null());
        assert!(value["secondsRemaining"].is_null());
    }

    #[test]
    fn sinks_take_or_drop_snapshots_without_blocking() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let mut sink = ChannelSink(sender);
        sink.publish(&snapshot(1));
        // The channel is full: the second snapshot is dropped, not waited for.
        sink.publish(&snapshot(2));
        assert_eq!(receiver.try_recv().unwrap().revision, 1);
        assert!(receiver.try_recv().is_err());
        drop(receiver);
        sink.publish(&snapshot(3));
        NoProgress.publish(&snapshot(4));
    }

    #[test]
    fn there_is_no_rate_and_no_remaining_time_until_three_seconds_of_work() {
        let mut throughput = Throughput::new();
        assert_eq!(throughput.bytes_per_second(), None);
        throughput.record(ms(0), 0);
        throughput.record(ms(1000), 5000);
        throughput.record(ms(2900), 20_000);
        assert_eq!(throughput.bytes_per_second(), None);
        assert_eq!(throughput.seconds_remaining(1_000_000), None);
        throughput.record(ms(4000), 40_000);
        assert_eq!(throughput.bytes_per_second(), Some(10_000));
        assert_eq!(throughput.seconds_remaining(25_000), Some(3));
        assert_eq!(throughput.seconds_remaining(0), Some(0));
    }

    #[test]
    fn the_average_moves_with_the_last_ten_seconds() {
        let mut throughput = Throughput::new();
        // Fast for 20 seconds, then nothing for 20 seconds.
        for second in 0..=20u64 {
            throughput.record(Duration::from_secs(second), second * 1000);
        }
        assert_eq!(throughput.bytes_per_second(), Some(1000));
        for second in 21..=40u64 {
            throughput.record(Duration::from_secs(second), 20_000);
        }
        assert_eq!(throughput.bytes_per_second(), Some(0));
        assert_eq!(throughput.seconds_remaining(500), None, "no guess at a zero rate");
        assert!(throughput.samples.len() <= 12);
    }
}
