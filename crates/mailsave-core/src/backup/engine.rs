//! Running a backup plan: the loop that copies mail into the archive.
//!
//! [`run_backup`] takes a plan, an open archive and a way to connect, and
//! always comes back with a [`BackupReport`], whatever happened. The parent
//! module describes the flow; this file is the flow.
//!
//! # Safe boundaries
//!
//! The engine looks for a stop request at two places only: before each
//! folder and before each message. Between those points a message is
//! either wholly stored (bytes durable, then index row and journal line in
//! one transaction) or not stored at all, so stopping there leaves nothing
//! half done. A stop inside a folder ends that folder's scan as "not
//! completed", which by the archive's rules can mark nothing as absent
//! (AF-11). The next run finds what is already there and continues.
//!
//! # What ends a folder, and what ends the run
//!
//! | What happened | Effect |
//! |---|---|
//! | One message cannot be fetched or stored | That message is reported as failed; the folder goes on (LG-2). |
//! | A planned message is gone | Reported as vanished; not an error (RR-2). |
//! | The folder cannot be opened or listed, or was renumbered mid-run | The folder fails; the run goes on with the next. |
//! | The connection is lost every time one message is fetched, but connecting works | That message is reported as failed; the folder goes on. |
//! | The server cannot be reached, or sign-in is refused | The run ends; the report says why. |
//! | The archive cannot be written | The run ends at once: nothing more could be saved. |
//! | The server marks a fetched message as read despite `PEEK` | The run ends for this account and says which message (LG-8). |

use std::time::Duration;

use crate::accounts::Account;
use crate::archive::{
    ArchiveError, ArchiveReader, ArchiveWriter, ArchivedAccount, BackupRunRecord, BackupScope, FinalRunStatus, Flags,
    FolderScanOutcome, FolderWireName, MAX_NOTE_BYTES, MAX_WARNINGS, NewFolder, NewRun, Recorded, RunOutcome,
    RunStatus, ScanStatus, SourceOccurrence, SpecialUse,
};
use crate::clock::Clock;
use crate::ids::{AccountId, FolderId, JobId, RunId, SourceEpoch, SourceUid};
use crate::imap::{ImapError, MailboxReader, MessageMetadata, MessageProblem};
use crate::security::SecurityProfileKind;

use super::archive_thread::{ArchiveThread, ArchiveThreadGone};
use super::control::{StopRequest, StopSignal};
use super::hint::message_id_hint;
use super::hooks::{self, HookPoint};
use super::link::{Link, ReadFailure, RunFailure};
use super::plan::{BackupPlan, FolderSelection, PlanStale, PlannedFolder};
use super::progress::{BackupProgress, PROGRESS_INTERVAL, Throughput};
use super::report::{
    BackupReport, CommandsUsed, ConnectionStats, FolderCounts, FolderReport, MAX_LISTED_MESSAGES, MessageNote,
    PASSWORD_ADVICE, QuirkSeen, REPORT_VERSION, ReportError, VerificationProblem, VerificationReport,
};
use super::retry::{FailureClass, RetryPolicy, TimeSource};
use super::source::SourceConnector;
use super::uids::{UidSet, contains_sorted};

/// How a backup is run: retries, plan age, keepalive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupOptions {
    /// Retries of a failed read (RL-6).
    pub retry: RetryPolicy,
    /// How old a plan may be when it is run (PL-4, default 24 hours).
    pub max_plan_age: Duration,
    /// How long a session may sit idle before a `NOOP` is sent ahead of
    /// the next command (IM-14, default two minutes).
    pub keepalive_after: Duration,
}

impl Default for BackupOptions {
    fn default() -> Self {
        Self {
            retry: RetryPolicy::default(),
            max_plan_age: Duration::from_secs(24 * 3600),
            keepalive_after: Duration::from_secs(120),
        }
    }
}

/// Why a backup could not be planned or started.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// The account could not be reached, signed in to or listed.
    #[error("{} {}", .0.message, .0.remedy)]
    Source(RunFailure),
    /// A folder that was asked for by name does not exist on the server.
    #[error("the account has no folder named {}. Run `mailsave folders` to see the folders it has", names.join(", "))]
    FoldersNotFound {
        /// The names that matched nothing.
        names: Vec<String>,
    },
    /// A stop was asked for before the work was done.
    #[error("stopped at your request")]
    Stopped,
    /// The archive could not be read or written.
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    /// The stored plan may not be run as it is (PL-4).
    #[error("{0}. Start the backup again to make a new plan")]
    PlanStale(#[from] PlanStale),
    /// The archive thread could not be started or ended unexpectedly.
    #[error(transparent)]
    ArchiveThread(#[from] ArchiveThreadGone),
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunEnd {
    /// Everything in the plan was handled and verified.
    Completed,
    /// Finished, with failed, vanished or skipped items (JB-3).
    CompletedWithWarnings,
    /// Paused at a safe boundary.
    Paused,
    /// Cancelled at a safe boundary.
    Cancelled,
    /// Stopped by an error.
    Failed,
    /// Stopped by something only a person can settle.
    NeedsAttention,
}

impl RunEnd {
    /// The word used for this ending in a report's `outcome`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::CompletedWithWarnings => "completed_with_warnings",
            Self::Paused => "paused",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::NeedsAttention => "needs_attention",
        }
    }
}

/// The step of a run, as an observer is told about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPhase {
    /// Mail is being copied.
    Copying,
    /// Copying is over; what was stored is being checked.
    Verifying,
}

/// What the engine tells its caller while it runs. The job service
/// implements this to keep the job record in step.
pub trait RunObserver {
    /// A progress snapshot, already limited to about four a second (RL-8).
    fn progress(&mut self, progress: &BackupProgress);

    /// A folder is finished, whatever its outcome. Called after the
    /// archive has committed it (DB-1).
    fn folder_finished(&mut self, ordinal: usize, folder: &FolderReport);

    /// The archive opened a run for this job. Its ID is how the archive's
    /// own record of the run is found again later.
    fn archive_run(&mut self, run: RunId);

    /// The run moved to another phase.
    fn phase(&mut self, phase: RunPhase);

    /// The engine is at a safe boundary. An observer that learns of stop
    /// requests from elsewhere (the job database) raises them on the
    /// run's [`StopSignal`] here.
    fn at_boundary(&mut self);
}

/// An observer that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoObserver;

impl RunObserver for NoObserver {
    fn progress(&mut self, _progress: &BackupProgress) {}
    fn folder_finished(&mut self, _ordinal: usize, _folder: &FolderReport) {}
    fn archive_run(&mut self, _run: RunId) {}
    fn phase(&mut self, _phase: RunPhase) {}
    fn at_boundary(&mut self) {}
}

/// The parts of the outside world a run uses.
pub struct RunParts<'a, C, T, O> {
    /// Opens sessions to the source.
    pub connector: &'a mut C,
    /// Time passing: waits and jitter.
    pub time: &'a mut T,
    /// The wall clock, for timestamps.
    pub clock: &'a dyn Clock,
    /// The request to stop.
    pub stop: &'a StopSignal,
    /// Told about progress and finished folders.
    pub observer: &'a mut O,
    /// Retries, plan age, keepalive.
    pub options: BackupOptions,
}

/// What a run hands back.
#[derive(Debug)]
pub struct RunDone<A> {
    /// How the run ended.
    pub end: RunEnd,
    /// The report. Always present.
    pub report: BackupReport,
    /// The archive, to be closed by the caller. `None` only if the archive
    /// thread ended unexpectedly.
    pub archive: Option<A>,
}

/// How many archived messages are checked per index read after a run.
const VERIFY_PAGE: u32 = 500;

fn storage_failure(message: String) -> RunFailure {
    RunFailure {
        class: FailureClass::Storage,
        code: "archive_failed".to_owned(),
        message,
        remedy: "Check that the disk holding the archive has free space and can be written, then run the backup \
                 again. Everything stored so far is kept."
            .to_owned(),
    }
}

/// Shortens text to at most `max` bytes on a character boundary.
fn bounded(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max.saturating_sub(3);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

/// True if two flag sets are the same apart from `\Recent`, which belongs
/// to a session and not to a message.
#[must_use]
pub fn same_flags_ignoring_recent(a: &Flags, b: &Flags) -> bool {
    let kept = |flags: &Flags| -> Vec<String> {
        flags
            .iter()
            .filter(|flag| !flag.eq_ignore_ascii_case("\\Recent"))
            .map(str::to_owned)
            .collect()
    };
    kept(a) == kept(b)
}

/// What became of the folder being worked on.
enum FolderEnd {
    /// Handled; the run goes on.
    Done,
    /// A stop request ended it.
    Stopped,
    /// The run cannot continue.
    Fatal(RunFailure),
}

/// The folder in hand.
struct Work {
    display_name: String,
    wire_name_hex: String,
    folder_id: FolderId,
    epoch: SourceEpoch,
    counts: FolderCounts,
    arrived_after_plan: u64,
    /// How many of the server's UIDs were in the plan's captured set.
    listed_from_plan: u64,
    /// Whether an unread message has been fetched and seen to stay unread.
    read_state_checked: bool,
    epoch_changed: bool,
}

struct Run<'a, C: SourceConnector, T: TimeSource, O: RunObserver, A> {
    job_id: JobId,
    plan: &'a BackupPlan,
    link: Link<'a, C, T>,
    clock: &'a dyn Clock,
    stop: &'a StopSignal,
    observer: &'a mut O,
    archive: &'a ArchiveThread<A>,
    run_id: RunId,
    totals: FolderCounts,
    folders: Vec<FolderReport>,
    failures: Vec<MessageNote>,
    failures_not_listed: u64,
    vanished: Vec<MessageNote>,
    vanished_not_listed: u64,
    warnings: Vec<String>,
    throughput: Throughput,
    last_offer: Option<Duration>,
    /// Bytes of new mail this run stored, counted against
    /// [`BackupLimits::run_byte_budget`](super::plan::BackupLimits).
    stored_this_run: u64,
    revision: u64,
}

impl<C, T, O, A> Run<'_, C, T, O, A>
where
    C: SourceConnector,
    T: TimeSource,
    O: RunObserver,
    A: ArchiveWriter + ArchiveReader + Send + 'static,
{
    /// Runs `work` on the archive thread. Any failure here means the
    /// archive cannot be relied on for the rest of the run.
    async fn on_archive<R, F>(&self, work: F) -> Result<R, RunFailure>
    where
        R: Send + 'static,
        F: FnOnce(&mut A) -> Result<R, ArchiveError> + Send + 'static,
    {
        match self.archive.call(work).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(storage_failure(format!("The archive could not be written: {error}"))),
            Err(gone) => Err(storage_failure(gone.to_string())),
        }
    }

    fn stop_request(&mut self) -> StopRequest {
        // A run with a byte budget asks itself for a pause once the budget
        // is spent. It asks through the same signal as anybody else, so the
        // job is paused in the ordinary way; a caller that needs to tell
        // this pause from a person's hands the run a child signal.
        if self
            .plan
            .limits
            .run_byte_budget
            .is_some_and(|budget| self.stored_this_run >= budget)
        {
            self.stop.request_pause();
        }
        self.observer.at_boundary();
        self.stop.requested()
    }

    fn note_failure(&mut self, note: MessageNote) {
        if self.failures.len() < MAX_LISTED_MESSAGES {
            self.failures.push(note);
        } else {
            self.failures_not_listed += 1;
        }
    }

    fn note_vanished(&mut self, note: MessageNote) {
        if self.vanished.len() < MAX_LISTED_MESSAGES {
            self.vanished.push(note);
        } else {
            self.vanished_not_listed += 1;
        }
    }

    fn snapshot(&mut self, phase: &'static str, work: Option<&Work>) -> BackupProgress {
        let mut counts = self.totals;
        if let Some(work) = work {
            counts.add(&work.counts);
        }
        let estimate = &self.plan.estimate;
        let handled = counts.stored + counts.rebound + counts.failed + counts.vanished;
        let elapsed = self.link.elapsed();
        self.revision += 1;
        BackupProgress {
            job_id: self.job_id.to_string(),
            revision: self.revision,
            phase,
            folders_total: self.plan.folders.len() as u64,
            folders_done: self.folders.len() as u64,
            current_folder: work.map(|work| work.display_name.clone()),
            messages: counts.as_progress(),
            messages_pending: estimate.messages_to_fetch.saturating_sub(handled),
            bytes_stored: counts.bytes_stored,
            bytes_expected: estimate.bytes_to_fetch,
            totals_are_estimates: true,
            bytes_per_second: self.throughput.bytes_per_second(),
            seconds_remaining: self
                .throughput
                .seconds_remaining(estimate.bytes_to_fetch.saturating_sub(counts.bytes_stored)),
            seconds_elapsed: elapsed.as_secs(),
        }
    }

    /// Offers a snapshot; about four a second get through (RL-8).
    fn offer_progress(&mut self, work: &Work) {
        let now = self.link.elapsed();
        self.throughput
            .record(now, self.totals.bytes_stored + work.counts.bytes_stored);
        if self
            .last_offer
            .is_some_and(|last| now.saturating_sub(last) < PROGRESS_INTERVAL)
        {
            return;
        }
        self.last_offer = Some(now);
        let snapshot = self.snapshot("copying", Some(work));
        self.observer.progress(&snapshot);
    }

    /// Publishes a snapshot whatever the time: phase changes and the end.
    fn publish_progress(&mut self, phase: &'static str) {
        self.last_offer = Some(self.link.elapsed());
        let snapshot = self.snapshot(phase, None);
        self.observer.progress(&snapshot);
    }

    fn push_folder(&mut self, report: FolderReport) {
        self.totals.add(&report.counts);
        self.observer.folder_finished(self.folders.len(), &report);
        self.folders.push(report);
        // A finished folder is worth a snapshot of its own, whatever the
        // time since the last one (RL-8: final events are immediate).
        self.publish_progress("copying");
    }

    /// A folder that was never opened for scanning.
    fn folder_not_scanned(&mut self, planned: &PlannedFolder, state: &str, error: Option<String>) {
        self.push_folder(FolderReport {
            display_name: planned.display_name.clone(),
            wire_name_hex: planned.wire_name_hex.clone(),
            state: state.to_owned(),
            epoch: planned.epoch,
            epoch_changed: false,
            counts: FolderCounts::default(),
            arrived_after_plan: 0,
            archived_but_gone_from_server: None,
            read_state_check: "not_checked".to_owned(),
            error,
        });
    }

    /// Ends the scan of the folder in hand as not completed and reports
    /// the folder. Nothing is marked absent (AF-11).
    async fn end_unfinished(&mut self, work: Work, state: &str, error: String) -> Result<(), RunFailure> {
        let (run, folder) = (self.run_id, work.folder_id);
        let text = bounded(&error, MAX_NOTE_BYTES);
        let ended = self
            .on_archive(move |archive| {
                archive.finish_folder_scan(run, folder, FolderScanOutcome::Failed { error: text })
            })
            .await;
        self.link.leave_folder();
        self.push_folder(FolderReport {
            display_name: work.display_name,
            wire_name_hex: work.wire_name_hex,
            state: state.to_owned(),
            epoch: Some(work.epoch.get()),
            epoch_changed: work.epoch_changed,
            counts: work.counts,
            arrived_after_plan: work.arrived_after_plan,
            archived_but_gone_from_server: None,
            read_state_check: if work.read_state_checked {
                "passed"
            } else {
                "not_checked"
            }
            .to_owned(),
            error: Some(error),
        });
        ended.map(|_| ())
    }

    /// Handles one folder of the plan from opening it to closing its scan.
    async fn backup_folder(&mut self, planned: &PlannedFolder) -> FolderEnd {
        // The folder as the archive stores it, from the plan's record.
        let new_folder = FolderWireName::from_hex(&planned.wire_name_hex).and_then(|wire_name| {
            Ok(NewFolder {
                wire_name,
                display_name: planned.display_name.clone(),
                delimiter: planned.delimiter,
                attributes: Flags::new(planned.attributes.iter().cloned())?,
                special_use: planned.special_use.as_deref().map(SpecialUse::parse).transpose()?,
            })
        });
        let (Ok(new_folder), Some(captured)) = (new_folder, planned.uid_set()) else {
            self.folder_not_scanned(
                planned,
                "skipped",
                Some("The plan's record of this folder cannot be read. Start the backup again.".to_owned()),
            );
            return FolderEnd::Done;
        };

        // PL-4: the folder must still be the one the plan captured.
        let expected = planned.epoch.map(SourceEpoch::new);
        let examined = match self.link.open_folder(&new_folder.wire_name, expected).await {
            Ok(examined) => examined,
            Err(ReadFailure::Stopped) => {
                self.folder_not_scanned(planned, "not_reached", None);
                return FolderEnd::Stopped;
            }
            Err(ReadFailure::Fatal(failure) | ReadFailure::Unfetchable(failure)) => {
                self.folder_not_scanned(planned, "not_reached", None);
                return FolderEnd::Fatal(failure);
            }
            Err(ReadFailure::EpochChanged) => {
                self.folder_not_scanned(
                    planned,
                    "skipped",
                    Some(
                        "The server renumbered this folder after the plan was made (its UIDVALIDITY changed), so \
                         the plan no longer describes it. Run the backup again."
                            .to_owned(),
                    ),
                );
                return FolderEnd::Done;
            }
            Err(ReadFailure::Operation(error)) => {
                self.folder_not_scanned(planned, "failed", Some(error.to_string()));
                return FolderEnd::Done;
            }
        };
        if !examined.read_only {
            self.warnings.push(format!(
                "The server did not confirm that \"{}\" was opened read-only. It was opened with a command that \
                 cannot change it.",
                planned.display_name
            ));
        }
        // Without a UIDVALIDITY the server promises nothing about its UIDs
        // from one session to the next. A value made up for this run alone
        // makes the archive treat every message as new and match it by
        // content, which is the safe reading (IM-3, LG-7).
        let epoch = examined.uid_validity.unwrap_or_else(|| {
            self.warnings.push(format!(
                "The server sent no UIDVALIDITY for \"{}\", so its message numbers cannot be trusted from one run \
                 to the next. Every run fetches this folder in full and matches it by content.",
                planned.display_name
            ));
            SourceEpoch::new(u32::try_from(self.clock.now().unix_seconds().rem_euclid(1 << 32)).unwrap_or(1))
        });

        let run = self.run_id;
        let begun = self
            .on_archive(move |archive| {
                let folder = archive.ensure_folder(run, &new_folder)?;
                let known = archive.known_source_uids(folder.id, epoch)?;
                let has_other_epochs = known.is_empty() && !archive.messages(folder.id, None, 1)?.is_empty();
                archive.begin_folder_scan(run, folder.id, epoch)?;
                Ok((folder.id, known, has_other_epochs))
            })
            .await;
        let (folder_id, known, epoch_changed) = match begun {
            Ok(begun) => begun,
            Err(failure) => {
                self.folder_not_scanned(planned, "failed", Some(failure.message.clone()));
                return FolderEnd::Fatal(failure);
            }
        };
        if epoch_changed {
            self.warnings.push(format!(
                "The server renumbered \"{}\" since the last backup (its UIDVALIDITY changed). Every message was \
                 fetched again and matched to its archived copy by content; nothing was dropped. If this happens \
                 on every run, the server does not keep stable message numbers.",
                planned.display_name
            ));
        }
        let mut work = Work {
            display_name: planned.display_name.clone(),
            wire_name_hex: planned.wire_name_hex.clone(),
            folder_id,
            epoch,
            counts: FolderCounts::default(),
            arrived_after_plan: 0,
            listed_from_plan: 0,
            read_state_checked: false,
            epoch_changed,
        };

        let current = match self
            .link
            .read(async |session: &mut C::Session| session.list_uids().await)
            .await
        {
            Ok(current) => current,
            Err(failure) => return self.folder_broke(work, failure).await,
        };
        work.counts.discovered = current.len() as u64;

        let batch = self.plan.limits.batch();
        for chunk in current.chunks(batch) {
            work.listed_from_plan += chunk.iter().filter(|uid| captured.contains(**uid)).count() as u64;
            let (known_here, new_here): (Vec<SourceUid>, Vec<SourceUid>) =
                chunk.iter().partition(|uid| contains_sorted(&known, **uid));
            if !known_here.is_empty() {
                if self.stop_request() != StopRequest::None {
                    return self.folder_stopped(work).await;
                }
                if let Err(failure) = self.refresh_flags(&mut work, &known_here).await {
                    return self.folder_broke(work, failure).await;
                }
            }
            for uid in new_here {
                if !captured.contains(uid) {
                    // It arrived after the plan was made: the next run's.
                    work.arrived_after_plan += 1;
                    work.counts.skipped += 1;
                    continue;
                }
                if self.stop_request() != StopRequest::None {
                    return self.folder_stopped(work).await;
                }
                match self.fetch_and_store(&mut work, uid).await {
                    Ok(()) => {}
                    Err(ReadFailure::Operation(error)) => {
                        // A failure the message handling did not expect:
                        // it still fails only this message (LG-2).
                        self.message_failed(&mut work, uid, "server_refused", error.to_string(), None);
                    }
                    Err(failure) => return self.folder_broke(work, failure).await,
                }
                hooks::reach(HookPoint::MidFolder);
                self.offer_progress(&work);
            }
        }

        // Planned messages the server no longer lists and the archive
        // never had: gone before they could be fetched (RR-2).
        self.note_gone_before_fetch(&mut work, &captured, &current, &known);

        let failed = work.counts.failed;
        let present = current;
        let finished = self
            .on_archive(move |archive| {
                let record = archive.finish_folder_scan(
                    run,
                    folder_id,
                    FolderScanOutcome::Completed {
                        present,
                        messages_failed: failed,
                    },
                )?;
                let totals = archive.folder_totals(folder_id)?;
                Ok((record, totals))
            })
            .await;
        self.link.leave_folder();
        match finished {
            Ok((record, totals)) => {
                // The archive's own count of what this scan stored is the
                // one reported (DB-3).
                if record.status == ScanStatus::Completed {
                    work.counts.bytes_stored = record.counts.bytes_stored;
                }
                self.push_folder(FolderReport {
                    display_name: work.display_name,
                    wire_name_hex: work.wire_name_hex,
                    state: "completed".to_owned(),
                    epoch: Some(work.epoch.get()),
                    epoch_changed: work.epoch_changed,
                    counts: work.counts,
                    arrived_after_plan: work.arrived_after_plan,
                    archived_but_gone_from_server: Some(totals.absent),
                    read_state_check: if work.read_state_checked {
                        "passed"
                    } else {
                        "not_checked"
                    }
                    .to_owned(),
                    error: None,
                });
                FolderEnd::Done
            }
            Err(failure) => {
                let message = failure.message.clone();
                self.push_folder(FolderReport {
                    display_name: work.display_name,
                    wire_name_hex: work.wire_name_hex,
                    state: "failed".to_owned(),
                    epoch: Some(work.epoch.get()),
                    epoch_changed: work.epoch_changed,
                    counts: work.counts,
                    arrived_after_plan: work.arrived_after_plan,
                    archived_but_gone_from_server: None,
                    read_state_check: "not_checked".to_owned(),
                    error: Some(message),
                });
                FolderEnd::Fatal(failure)
            }
        }
    }

    fn note_gone_before_fetch(
        &mut self,
        work: &mut Work,
        captured: &UidSet,
        current: &[SourceUid],
        known: &[SourceUid],
    ) {
        if work.listed_from_plan >= captured.len() {
            // Every planned UID is still listed: nothing to look for.
            return;
        }
        for number in captured.iter() {
            let Ok(uid) = SourceUid::new(number) else { continue };
            // A known message that is gone is the archive's to mark absent
            // when the scan completes; it was stored long ago.
            if contains_sorted(current, uid) || contains_sorted(known, uid) {
                continue;
            }
            work.counts.vanished += 1;
            self.note_vanished(MessageNote {
                folder: work.display_name.clone(),
                uid: number,
                code: "source_vanished".to_owned(),
                reason: "It was on the server when the plan was made and gone when the folder was read.".to_owned(),
                announced_bytes: None,
            });
        }
    }

    /// A stop request arrived inside a folder.
    async fn folder_stopped(&mut self, work: Work) -> FolderEnd {
        let error = "The run was stopped before this folder was finished. The next run continues it.".to_owned();
        match self.end_unfinished(work, "stopped", error).await {
            Ok(()) => FolderEnd::Stopped,
            Err(failure) => FolderEnd::Fatal(failure),
        }
    }

    /// A read failed in a way that ends the folder.
    async fn folder_broke(&mut self, work: Work, failure: ReadFailure) -> FolderEnd {
        match failure {
            ReadFailure::Stopped => self.folder_stopped(work).await,
            // Outside a message fetch, a read that cannot be got through
            // ends the run like any other lost connection.
            ReadFailure::Fatal(failure) | ReadFailure::Unfetchable(failure) => {
                let message = failure.message.clone();
                match self.end_unfinished(work, "failed", message).await {
                    Ok(()) => FolderEnd::Fatal(failure),
                    Err(storage) => FolderEnd::Fatal(storage),
                }
            }
            ReadFailure::EpochChanged => {
                let error = "The server renumbered this folder while it was being read (its UIDVALIDITY changed). \
                             What was stored is kept; run the backup again for the rest."
                    .to_owned();
                match self.end_unfinished(work, "failed", error).await {
                    Ok(()) => FolderEnd::Done,
                    Err(failure) => FolderEnd::Fatal(failure),
                }
            }
            ReadFailure::Operation(error) => match self.end_unfinished(work, "failed", error.to_string()).await {
                Ok(()) => FolderEnd::Done,
                Err(failure) => FolderEnd::Fatal(failure),
            },
        }
    }

    /// Brings the archived flags of known messages up to date (4.2 step 3).
    async fn refresh_flags(&mut self, work: &mut Work, known_here: &[SourceUid]) -> Result<(), ReadFailure> {
        let described = self
            .link
            .read(async |session: &mut C::Session| session.fetch_metadata(known_here).await)
            .await?;
        work.counts.already_present += known_here.len() as u64;
        let (run, folder, epoch) = (self.run_id, work.folder_id, work.epoch);
        let updated = self
            .on_archive(move |archive| {
                let mut updated = 0u64;
                for message in described {
                    // A response the tolerant parser had to recover may have
                    // lost its flags; it must not wipe the archived ones.
                    if message.recovered && message.flags.is_empty() {
                        continue;
                    }
                    let source = SourceOccurrence {
                        epoch,
                        uid: message.uid,
                    };
                    let Some(archived) = archive.message_by_source(folder, source)? else {
                        continue;
                    };
                    if !same_flags_ignoring_recent(&archived.flags, &message.flags)
                        && archive.update_flags(run, folder, source, &message.flags)?
                    {
                        updated += 1;
                    }
                }
                Ok(updated)
            })
            .await
            .map_err(ReadFailure::Fatal)?;
        work.counts.flags_updated += updated;
        self.offer_progress(work);
        Ok(())
    }

    fn message_failed(&mut self, work: &mut Work, uid: SourceUid, code: &str, reason: String, announced: Option<u64>) {
        work.counts.failed += 1;
        self.note_failure(MessageNote {
            folder: work.display_name.clone(),
            uid: uid.get(),
            code: code.to_owned(),
            reason,
            announced_bytes: announced,
        });
    }

    /// The metadata of one message, or `None` if the server returned
    /// nothing for it.
    async fn describe(&mut self, uid: SourceUid) -> Result<Option<MessageMetadata>, ReadFailure> {
        let described = self
            .link
            .read(async |session: &mut C::Session| session.fetch_metadata(&[uid]).await)
            .await?;
        Ok(described.into_iter().find(|message| message.uid == uid))
    }

    /// Fetches one new message and stores it. A failure of the message is
    /// recorded here; only failures that end the folder or the run are
    /// returned.
    async fn fetch_and_store(&mut self, work: &mut Work, uid: SourceUid) -> Result<(), ReadFailure> {
        // LG-8: until an unread message of this folder has been fetched and
        // seen to stay unread, look at the flags before and after.
        let before = if work.read_state_checked {
            None
        } else {
            self.describe(uid).await?
        };
        let fetched = self
            .link
            .read(async |session: &mut C::Session| session.fetch_message(uid).await)
            .await;
        let mut message = match fetched {
            Ok(message) => message,
            Err(ReadFailure::Operation(error)) => {
                return self.message_not_fetched(work, uid, error, before).await;
            }
            Err(ReadFailure::Unfetchable(failure)) => {
                // The server was reachable every time and dropped the
                // connection every time this message was asked for. That
                // is this message's failure, not the job's (LG-2). If the
                // server is really gone, the next read will say so.
                self.message_failed(
                    work,
                    uid,
                    "connection_lost_each_time",
                    format!(
                        "The connection was lost every time this message was fetched. {}",
                        failure.message
                    ),
                    before.and_then(|before| before.announced_size),
                );
                return Ok(());
            }
            Err(other) => return Err(other),
        };

        let mut server_ignored_peek = false;
        if let Some(before) = before.as_ref().filter(|before| !before.is_seen()) {
            match self.describe(uid).await? {
                Some(after) if after.is_seen() => {
                    server_ignored_peek = true;
                    // The archive records the message as it was before the
                    // fetch disturbed it.
                    message.metadata.flags = before.flags.clone();
                }
                Some(_) => work.read_state_checked = true,
                // Gone straight after the fetch: nothing to compare.
                None => {}
            }
        }

        let mut occurrence = message.to_new_occurrence(work.epoch, self.clock.now());
        occurrence.message_id_hint = message_id_hint(&message.bytes);
        let bytes = message.bytes;
        let (run, folder) = (self.run_id, work.folder_id);
        let stored = self
            .archive
            .call(move |archive| {
                let object = archive.put_object(&mut bytes.as_slice())?;
                hooks::reach(HookPoint::AfterObjectWrite);
                let recorded = archive.record_occurrence(run, folder, &object, &occurrence)?;
                hooks::reach(HookPoint::AfterIndexCommit);
                Ok::<_, ArchiveError>((recorded, object.byte_length()))
            })
            .await;
        match stored {
            Ok(Ok((Recorded::Stored { .. }, length))) => {
                work.counts.stored += 1;
                work.counts.bytes_stored += length;
                self.stored_this_run += length;
            }
            Ok(Ok((Recorded::Rebound { .. }, _))) => work.counts.rebound += 1,
            Ok(Ok((Recorded::AlreadyPresent { .. }, _))) => work.counts.already_present += 1,
            Ok(Err(error @ ArchiveError::SourceIdentityConflict { .. })) => {
                self.message_failed(work, uid, "identity_conflict", error.to_string(), None);
            }
            Ok(Err(error @ ArchiveError::ObjectCorrupt { .. })) => {
                self.message_failed(work, uid, "archive_object_damaged", error.to_string(), None);
            }
            Ok(Err(error)) => {
                return Err(ReadFailure::Fatal(storage_failure(format!(
                    "The archive could not be written: {error}"
                ))));
            }
            Err(gone) => return Err(ReadFailure::Fatal(storage_failure(gone.to_string()))),
        }

        if server_ignored_peek {
            return Err(ReadFailure::Fatal(RunFailure {
                class: FailureClass::Protocol,
                code: "server_ignores_peek".to_owned(),
                message: format!(
                    "The mail server marked a message as read although MailSave asked it not to (folder \"{}\", \
                     UID {uid}). MailSave stopped reading this account so that no more mail is marked as read. \
                     That one message was stored with its unread state as it was before.",
                    work.display_name
                ),
                remedy: "If it matters, mark that message as unread again in your mail program. Putting the unread \
                         state back automatically is an option that arrives in a later version; until then this \
                         account cannot be backed up without marking mail as read."
                    .to_owned(),
            }));
        }
        Ok(())
    }

    /// Sorts out a message the server did not hand over.
    async fn message_not_fetched(
        &mut self,
        work: &mut Work,
        uid: SourceUid,
        error: ImapError,
        before: Option<MessageMetadata>,
    ) -> Result<(), ReadFailure> {
        let limit = self.plan.limits.effective_max_message_bytes();
        match &error {
            ImapError::MessageUnavailable {
                problem: MessageProblem::NotReturned,
                ..
            } => {
                // Deleted meanwhile, or a server that stays silent? Ask
                // whether it still lists the message (RR-2).
                if self.describe(uid).await?.is_none() {
                    work.counts.vanished += 1;
                    self.note_vanished(MessageNote {
                        folder: work.display_name.clone(),
                        uid: uid.get(),
                        code: "source_vanished".to_owned(),
                        reason: "It was removed from the server before it could be fetched.".to_owned(),
                        announced_bytes: None,
                    });
                } else {
                    self.message_failed(
                        work,
                        uid,
                        "not_returned",
                        "The server lists the message but returned nothing when asked for it.".to_owned(),
                        None,
                    );
                }
            }
            ImapError::MessageTooLarge { .. } => {
                let announced = match before {
                    Some(before) => before.announced_size,
                    None => self.describe(uid).await?.and_then(|message| message.announced_size),
                };
                let size = announced.map_or_else(
                    || "the server did not say how large it is".to_owned(),
                    |bytes| format!("the server says it is {bytes} bytes"),
                );
                self.message_failed(
                    work,
                    uid,
                    "too_large",
                    format!(
                        "It is larger than the per-message limit of {limit} bytes ({size}) and was not stored. \
                         Raise the limit to include it."
                    ),
                    announced,
                );
            }
            ImapError::MessageUnavailable {
                problem: MessageProblem::BodyNil,
                ..
            } => self.message_failed(work, uid, "body_missing", error.to_string(), None),
            ImapError::MessageUnavailable {
                problem: MessageProblem::Unreadable,
                ..
            } => self.message_failed(work, uid, "unreadable", error.to_string(), None),
            _ => self.message_failed(work, uid, "server_refused", error.to_string(), None),
        }
        Ok(())
    }

    /// Reads back what this run stored and compares each message with its
    /// hash (specification 4.2 step 5, VF-1).
    async fn verify(&mut self, record: &BackupRunRecord) -> Result<VerificationReport, RunFailure> {
        let run = self.run_id;
        let limit = self.plan.limits.effective_max_message_bytes();
        let mut report = VerificationReport {
            level: "exact".to_owned(),
            scope: "this_run".to_owned(),
            messages_checked: 0,
            messages_intact: 0,
            problems: Vec::new(),
            inventory_complete: record.inventory_complete,
        };
        let mut after = None;
        loop {
            let page = self
                .on_archive(move |archive| {
                    let messages = archive.run_messages(run, after, VERIFY_PAGE)?;
                    let mut checked = Vec::with_capacity(messages.len());
                    for message in messages {
                        // Reading is hashing: the bytes only come back if
                        // they match the name they are stored under.
                        let problem = archive
                            .read_object(&message.object_hash, limit.max(message.byte_length))
                            .err()
                            .map(|error| error.to_string());
                        checked.push((message.id, message.folder_id, message.object_hash, problem));
                    }
                    Ok(checked)
                })
                .await?;
            let Some((last, _, _, _)) = page.last() else { break };
            after = Some(*last);
            for (_, folder_id, hash, problem) in page {
                report.messages_checked += 1;
                match problem {
                    None => report.messages_intact += 1,
                    Some(problem) if report.problems.len() < MAX_LISTED_MESSAGES => {
                        let folder = self
                            .on_archive(move |archive| archive.folder(folder_id))
                            .await?
                            .map_or_else(|| folder_id.to_string(), |folder| folder.display_name);
                        report.problems.push(VerificationProblem {
                            folder,
                            object_hash: hash.to_hex(),
                            problem,
                        });
                    }
                    Some(_) => {}
                }
            }
            let now = self.link.elapsed();
            if self
                .last_offer
                .is_none_or(|last| now.saturating_sub(last) >= PROGRESS_INTERVAL)
            {
                self.publish_progress("verifying");
            }
        }
        Ok(report)
    }
}

fn report_error(failure: &RunFailure) -> ReportError {
    ReportError {
        class: failure.class.as_str().to_owned(),
        code: failure.code.clone(),
        message: failure.message.clone(),
        remedy: failure.remedy.clone(),
    }
}

/// How a run that could not go on is classed: things only a person can
/// settle are `needs_attention`, everything else is `failed`.
fn end_for(failure: &RunFailure) -> RunEnd {
    let needs_person = matches!(
        failure.class,
        FailureClass::Auth | FailureClass::Certificate | FailureClass::TlsVersion
    ) || matches!(failure.code.as_str(), "server_ignores_peek" | "plan_stale");
    if needs_person {
        RunEnd::NeedsAttention
    } else {
        RunEnd::Failed
    }
}

/// A report for a run that ended before it touched the archive.
fn early_report(job_id: JobId, plan: &BackupPlan, clock: &dyn Clock, failure: &RunFailure) -> BackupReport {
    let now = clock.now().to_rfc3339();
    BackupReport {
        report_version: REPORT_VERSION,
        job_id: job_id.to_string(),
        outcome: end_for(failure).as_str().to_owned(),
        account: plan.account.clone(),
        archive_path: plan.archive_path.clone(),
        archive_id: None,
        archive_run_id: None,
        started_at: now.clone(),
        finished_at: now,
        seconds_elapsed: 0,
        security_profile: plan.account.security_profile.clone(),
        security: None,
        weak_security: plan.uses_weak_security(),
        recommendations: Vec::new(),
        totals: FolderCounts::default(),
        folders: Vec::new(),
        failures: Vec::new(),
        failures_not_listed: 0,
        vanished: Vec::new(),
        vanished_not_listed: 0,
        quirks: Vec::new(),
        commands: CommandsUsed {
            sent: Vec::new(),
            read_only: true,
            violations: Vec::new(),
        },
        connection: ConnectionStats::default(),
        verification: None,
        archive_complete: false,
        warnings: Vec::new(),
        error: Some(report_error(failure)),
    }
}

/// Runs a backup plan against an open archive.
///
/// `archive` is moved onto its own thread for the length of the run and
/// handed back in [`RunDone::archive`], so the caller can close it. The
/// run always ends with a report; there is no error return, because a
/// failed backup is a result the person has to see, not an exception.
///
/// The future is not `Send` (see [`SourceConnector`]). Drive it on one
/// thread.
pub async fn run_backup<C, T, O, A>(
    parts: RunParts<'_, C, T, O>,
    job_id: JobId,
    account: &Account,
    plan: &BackupPlan,
    archive: A,
) -> RunDone<A>
where
    C: SourceConnector,
    T: TimeSource,
    O: RunObserver,
    A: ArchiveWriter + ArchiveReader + Send + 'static,
{
    let RunParts {
        connector,
        time,
        clock,
        stop,
        observer,
        options,
    } = parts;

    // PL-4: the account must still be the one the plan was made for, and
    // the plan must not be stale.
    if let Err(stale) = plan.check_fresh(account, clock.now(), options.max_plan_age) {
        let failure = RunFailure {
            class: FailureClass::Protocol,
            code: "plan_stale".to_owned(),
            message: format!("This backup's plan can no longer be used: {stale}."),
            remedy: "Start the backup again to make a new plan. What the archive already holds is kept and is \
                     not fetched again."
                .to_owned(),
        };
        return RunDone {
            end: end_for(&failure),
            report: early_report(job_id, plan, clock, &failure),
            archive: Some(archive),
        };
    }

    let archive_id = archive.manifest().archive_id().to_string();
    let started_at = clock.now();
    let thread = match ArchiveThread::start(archive) {
        Ok(thread) => thread,
        Err(error) => {
            let failure = storage_failure(format!("MailSave could not start its archive thread: {error}."));
            return RunDone {
                end: RunEnd::Failed,
                report: early_report(job_id, plan, clock, &failure),
                archive: None,
            };
        }
    };

    let begin = || -> Result<NewRun, ArchiveError> {
        let snapshot = &plan.account;
        let id = AccountId::parse(&snapshot.id).map_err(|error| ArchiveError::InvalidValue {
            field: "account ID",
            reason: error.to_string(),
        })?;
        Ok(NewRun {
            account: ArchivedAccount::new(id, &snapshot.name, &snapshot.host, snapshot.port, &snapshot.username)?,
            scope: match plan.selection {
                FolderSelection::AllSelectable => BackupScope::AllSelectableFolders,
                FolderSelection::Named(_) => BackupScope::SelectedFolders,
            },
            security_profile: SecurityProfileKind::parse(&snapshot.security_profile).map_err(|error| {
                ArchiveError::InvalidValue {
                    field: "security profile",
                    reason: error.to_string(),
                }
            })?,
        })
    };
    let begun = match begin() {
        Ok(new_run) => thread
            .call(move |archive| archive.begin_run(new_run))
            .await
            .map_err(|gone| gone.to_string())
            .and_then(|begun| begun.map_err(|error| error.to_string())),
        Err(error) => Err(error.to_string()),
    };
    let run_id = match begun {
        Ok(run_id) => run_id,
        Err(error) => {
            let failure = storage_failure(format!("The archive could not start a new run: {error}"));
            return RunDone {
                end: RunEnd::Failed,
                report: early_report(job_id, plan, clock, &failure),
                archive: thread.finish().ok(),
            };
        }
    };

    let mut run = Run {
        job_id,
        plan,
        link: Link::new(connector, time, stop, options.retry, options.keepalive_after),
        clock,
        stop,
        observer,
        archive: &thread,
        run_id,
        totals: FolderCounts::default(),
        folders: Vec::new(),
        failures: Vec::new(),
        failures_not_listed: 0,
        vanished: Vec::new(),
        vanished_not_listed: 0,
        warnings: Vec::new(),
        throughput: Throughput::new(),
        last_offer: None,
        stored_this_run: 0,
        revision: 0,
    };
    run.observer.archive_run(run_id);
    run.observer.phase(RunPhase::Copying);
    run.publish_progress("connecting");

    // The copying loop.
    let mut stopped: Option<StopRequest> = None;
    let mut fatal: Option<RunFailure> = None;
    let mut compared_capabilities = false;
    for planned in &plan.folders {
        if stopped.is_some() || fatal.is_some() {
            run.folder_not_scanned(planned, "not_reached", None);
            continue;
        }
        let request = run.stop_request();
        if request != StopRequest::None {
            stopped = Some(request);
            run.folder_not_scanned(planned, "not_reached", None);
            continue;
        }
        match run.backup_folder(planned).await {
            FolderEnd::Done => {}
            FolderEnd::Stopped => stopped = Some(run.stop.requested().max(StopRequest::Pause)),
            FolderEnd::Fatal(failure) => fatal = Some(failure),
        }
        if !compared_capabilities && !run.link.capabilities().is_empty() {
            compared_capabilities = true;
            let mut then = plan.capabilities.clone();
            let mut now = run.link.capabilities().to_vec();
            then.sort();
            now.sort();
            if then != now {
                // PL-4 asks for the comparison. A backup uses nothing
                // beyond the base protocol, so a difference is reported
                // and the run goes on.
                run.warnings.push(
                    "The server's list of capabilities changed since the plan was made. A backup does not depend \
                     on them, so the run continued."
                        .to_owned(),
                );
            }
        }
    }
    run.link.close().await;
    let commands = run.link.commands();
    if !commands.read_only && fatal.is_none() {
        // Cannot happen unless MailSave has a bug. Never hide it (A22).
        fatal = Some(RunFailure {
            class: FailureClass::Protocol,
            code: "source_rule_broken".to_owned(),
            message: format!(
                "MailSave sent a command that could change the mailbox ({}). This is a bug in MailSave.",
                commands.violations.join(", ")
            ),
            remedy: "Please report it.".to_owned(),
        });
    }

    // Close the archive's run with what really happened.
    let all_completed = run.folders.iter().all(|folder| folder.state == "completed")
        && !plan.skipped_folders.iter().any(|folder| folder.reason == "failed");
    let totals = run.totals;
    let mut archive_warnings: Vec<String> = Vec::new();
    if totals.failed > 0 {
        archive_warnings.push(format!("{} messages could not be stored.", totals.failed));
    }
    if totals.vanished > 0 {
        archive_warnings.push(format!(
            "{} messages vanished from the server before they could be fetched.",
            totals.vanished
        ));
    }
    for folder in run.folders.iter().filter(|folder| folder.state != "completed") {
        archive_warnings.push(bounded(
            &format!(
                "Folder \"{}\" was not read in full ({}).",
                folder.display_name, folder.state
            ),
            MAX_NOTE_BYTES,
        ));
    }
    for warning in &run.warnings {
        archive_warnings.push(bounded(warning, MAX_NOTE_BYTES));
    }
    if let Some(failure) = &fatal {
        archive_warnings.push(bounded(&failure.message, MAX_NOTE_BYTES));
    }
    archive_warnings.truncate(MAX_WARNINGS);
    let status = match (&fatal, stopped) {
        (Some(_), _) => FinalRunStatus::Failed,
        (None, Some(_)) => FinalRunStatus::Cancelled,
        (None, None) => FinalRunStatus::Completed,
    };
    let outcome = RunOutcome {
        status,
        inventory_complete: all_completed && fatal.is_none() && stopped.is_none(),
        warnings: archive_warnings,
    };
    let record = run.on_archive(move |archive| archive.finish_run(run_id, outcome)).await;
    let record = match record {
        Ok(record) => Some(record),
        Err(failure) => {
            fatal.get_or_insert(failure);
            None
        }
    };

    // Verify what was stored, unless the run was cut short.
    let mut verification = None;
    if fatal.is_none()
        && stopped.is_none()
        && let Some(record) = &record
    {
        run.observer.phase(RunPhase::Verifying);
        run.publish_progress("verifying");
        match run.verify(record).await {
            Ok(report) => verification = Some(report),
            Err(failure) => fatal = Some(failure),
        }
    }
    let verification_failed = verification
        .as_ref()
        .is_some_and(|report| report.messages_checked != report.messages_intact);
    if verification_failed && fatal.is_none() {
        fatal = Some(RunFailure {
            class: FailureClass::Storage,
            code: "verification_failed".to_owned(),
            message: "Some messages this run stored did not read back with the right content.".to_owned(),
            remedy: "Run `mailsave verify` on the archive to see which, check the disk, and run the backup again."
                .to_owned(),
        });
    }

    let has_warnings = totals.failed > 0 || totals.vanished > 0 || !all_completed;
    let end = match (&fatal, stopped) {
        (Some(failure), _) => end_for(failure),
        (None, Some(StopRequest::Cancel)) => RunEnd::Cancelled,
        (None, Some(_)) => RunEnd::Paused,
        (None, None) if has_warnings => RunEnd::CompletedWithWarnings,
        (None, None) => RunEnd::Completed,
    };

    let quirks = run.link.quirks();
    let stats = run.link.stats();
    let weak = plan.uses_weak_security();
    let finished_at = clock.now();
    run.publish_progress("finished");
    let report = BackupReport {
        report_version: REPORT_VERSION,
        job_id: job_id.to_string(),
        outcome: end.as_str().to_owned(),
        account: plan.account.clone(),
        archive_path: plan.archive_path.clone(),
        archive_id: Some(archive_id),
        archive_run_id: Some(run_id.to_string()),
        started_at: started_at.to_rfc3339(),
        finished_at: finished_at.to_rfc3339(),
        seconds_elapsed: u64::try_from(finished_at.unix_seconds().saturating_sub(started_at.unix_seconds()))
            .unwrap_or(0),
        security_profile: plan.account.security_profile.clone(),
        security: run.link.security().cloned(),
        weak_security: weak,
        recommendations: if weak && stats.connections > 0 {
            vec![PASSWORD_ADVICE.to_owned()]
        } else {
            Vec::new()
        },
        totals,
        folders: std::mem::take(&mut run.folders),
        failures: std::mem::take(&mut run.failures),
        failures_not_listed: run.failures_not_listed,
        vanished: std::mem::take(&mut run.vanished),
        vanished_not_listed: run.vanished_not_listed,
        quirks: quirks
            .iter()
            .map(|quirk| QuirkSeen {
                kind: quirk.kind.to_owned(),
                count: quirk.count,
            })
            .collect(),
        commands: CommandsUsed::from(&commands),
        connection: ConnectionStats {
            connections: stats.connections,
            retries: stats.retries,
            throttled: stats.throttled,
            keepalives: stats.keepalives,
        },
        verification,
        archive_complete: record.as_ref().is_some_and(|record| {
            record.inventory_complete
                && matches!(record.status, RunStatus::Completed | RunStatus::CompletedWithWarnings)
        }),
        warnings: std::mem::take(&mut run.warnings),
        error: fatal.as_ref().map(report_error),
    };
    drop(run);
    RunDone {
        end,
        report,
        archive: thread.finish().ok(),
    }
}
