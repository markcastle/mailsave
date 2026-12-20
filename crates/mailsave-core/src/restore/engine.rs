//! The restore engine: runs a plan against a destination, one message at a
//! time, and never loses track of what it wrote.
//!
//! # One folder
//!
//! ```text
//! create the folder if the plan says it is missing      CREATE (only now, never while planning)
//! open it read-only                                     EXAMINE (the destination is never SELECTed)
//! list what is there                                    UID SEARCH, UID FETCH of metadata
//! for each archived message in scope:
//!   already restored by an earlier run and still there? -> count it, done
//!   a message with the same content already there?      -> record the match, touch nothing (MT-5)
//!   otherwise add it:
//!     1. write the intent to the database               (before anything is sent)
//!     2. APPEND, once, with flags and internal date
//!     3. OK: record the acknowledgement and the mapping
//!     4. fetch it back and compare                      -> V4 exact, V3 equivalent, V2, or V1
//!     5. record the level reached
//! ```
//!
//! # The rules it keeps
//!
//! - **Intent first** (9.5 step 1). If the intent cannot be stored, the
//!   `APPEND` is not sent.
//! - **One `APPEND` per message, never repeated blindly** (AP-1). It goes
//!   through `Link::once`. If the connection fails after the command
//!   was handed over, the item becomes `needs_reconciliation` and the run
//!   ends as `needs_attention`. Running the restore again is safe: it
//!   looks for the message by content before it adds anything.
//! - **A definite refusal is recorded with the server's words** and never
//!   retried here. A full mailbox ends the run; a folder that refuses
//!   ends the folder; a single message that is too large fails alone.
//! - **Three identities** (9.2). An archived occurrence, a content hash
//!   and a destination UID are tied together only in a mapping row, and a
//!   destination message is claimed by one occurrence at most. That is
//!   what keeps multiplicity (MT-3).
//! - **The level reported is the level reached** (9.4). A message is
//!   exact only if the bytes fetched back hash the same; equivalent only
//!   if signature v1 matches. A message that could not be fetched back is
//!   V2 or V1, and the report says so.
//! - **Nothing at the destination is deleted or changed.** The session
//!   refuses every command but reading, `CREATE` and `APPEND`, and the run
//!   checks its own command record at the end.
//!
//! The archive is read on this thread, one message at a time: a restore
//! holds one message in memory.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::Serialize;

use crate::accounts::Account;
use crate::archive::{ArchiveError, ArchiveReader, Flags, FolderWireName, MessageRecord};
use crate::backup::link::{Link, LinkStats, ReadFailure, WriteFailure};
use crate::backup::progress::{PROGRESS_INTERVAL, Throughput};
use crate::backup::report::{ConnectionStats, QuirkSeen, ReportError};
use crate::backup::{
    FailureClass, RetryPolicy, RunEnd, RunFailure, SourceConnector, StopRequest, StopSignal, TimeSource,
};
use crate::clock::{Clock, Timestamp};
use crate::ids::{AccountId, JobId, LocalUid, ObjectHash, SourceEpoch, SourceUid};
use crate::imap::{
    AppendOutcome, AppendRefusal, CreateOutcome, ExaminedFolder, ImapError, MailboxReader, MailboxWriter, NewMessage,
    ServerDate,
};
use crate::persistence::{
    ArchivedOccurrence, DestinationPlace, MappingOrigin, NewIntent, PersistenceError, Relationship, Settled,
    TransferStore,
};

use super::matching::{Candidate, Wanted, candidates_for, same_flags};
use super::plan::{PlannedRestoreFolder, RestorePlan, RestorePlanStale};
use super::planner::{ARCHIVE_PAGE, in_scope};
use super::report::{
    DestinationCommands, MAX_LISTED, RESTORE_REPORT_VERSION, RestoreCounts, RestoreFolderReport, RestoreNote,
    RestoreReport, RestoreVerification,
};
use super::signature::Signature;

/// How many destination messages are described per `UID FETCH`.
const METADATA_BATCH: usize = 200;

/// Without `APPENDUID`, at most this many new messages are looked at to
/// find the one just added. More than that means another program is
/// filling the folder at the same time, and the message is reported as
/// not located instead.
const MAX_LOCATE: u32 = 64;

/// Settings of a restore run.
#[derive(Debug, Clone, Copy)]
pub struct RestoreOptions {
    /// Retries of a failed read of the destination. Writes are never
    /// retried.
    pub retry: RetryPolicy,
    /// How old a plan may be when it is run (PL-4, default 24 hours).
    pub max_plan_age: Duration,
    /// How long a session may sit idle before a `NOOP` (IM-14).
    pub keepalive_after: Duration,
}

impl Default for RestoreOptions {
    fn default() -> Self {
        Self {
            retry: RetryPolicy::default(),
            max_plan_age: Duration::from_secs(24 * 3600),
            keepalive_after: Duration::from_secs(120),
        }
    }
}

/// A snapshot of a running restore, for a progress display (RL-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreProgress {
    /// The job.
    pub job_id: String,
    /// Goes up with every snapshot; drop late ones by it.
    pub revision: u64,
    /// `connecting`, `copying` or `finishing`.
    pub phase: &'static str,
    /// Folders in the plan.
    pub folders_total: u64,
    /// Folders finished.
    pub folders_done: u64,
    /// The folder in hand, by its archived name.
    pub current_folder: Option<String>,
    /// What happened so far.
    pub counts: RestoreCounts,
    /// Messages in scope by the plan's estimate.
    pub messages_expected: u64,
    /// Bytes in scope by the plan's estimate.
    pub bytes_expected: u64,
    /// Always true: the totals come from the plan (PL-3).
    pub totals_are_estimates: bool,
    /// Upload speed over the last seconds, once it can be measured.
    pub bytes_per_second: Option<u64>,
    /// Seconds since the run started.
    pub seconds_elapsed: u64,
}

/// Hears about a run as it goes.
pub trait RestoreObserver {
    /// A progress snapshot; about four a second, and one at each end.
    fn progress(&mut self, progress: &RestoreProgress);
    /// A folder is finished, whatever its state.
    fn folder_finished(&mut self, ordinal: usize, folder: &RestoreFolderReport);
    /// All folders are done and the result is being drawn up.
    fn finishing(&mut self);
    /// A safe boundary between two messages: the moment to pass on a
    /// pause or cancel request from outside.
    fn at_boundary(&mut self);
}

/// An observer that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRestoreObserver;

impl RestoreObserver for NoRestoreObserver {
    fn progress(&mut self, _progress: &RestoreProgress) {}
    fn folder_finished(&mut self, _ordinal: usize, _folder: &RestoreFolderReport) {}
    fn finishing(&mut self) {}
    fn at_boundary(&mut self) {}
}

/// What a run needs besides the plan and the archive.
pub struct RestoreParts<'a, C, T, O> {
    /// Opens sessions to the destination.
    pub connector: &'a mut C,
    /// Waits and jitter.
    pub time: &'a mut T,
    /// Wall-clock time.
    pub clock: &'a dyn Clock,
    /// Stop requests.
    pub stop: &'a StopSignal,
    /// Hears about the run.
    pub observer: &'a mut O,
    /// Settings.
    pub options: RestoreOptions,
}

/// The result of a run.
#[derive(Debug)]
pub struct RestoreDone {
    /// How the run ended.
    pub end: RunEnd,
    /// The report. Always present.
    pub report: RestoreReport,
}

fn storage_failure(error: &PersistenceError) -> RunFailure {
    RunFailure {
        class: FailureClass::Storage,
        code: "job_record_failed".to_owned(),
        message: format!("MailSave could not write its own record of the restore: {error}."),
        remedy: "Check that the disk holding MailSave's data has free space, then run the restore again. Nothing \
                 was sent to the destination for the message in hand."
            .to_owned(),
    }
}

/// True for an error from `append` that is raised before anything is put
/// on the wire. Every other error leaves the outcome unknown.
fn definitely_not_sent(error: &ImapError) -> bool {
    matches!(
        error,
        ImapError::InvalidParameter { .. }
            | ImapError::ForbiddenOnDestination { .. }
            | ImapError::ForbiddenOnSource { .. }
            | ImapError::SessionUnusable
            | ImapError::NotAuthenticated
            | ImapError::NoFolderExamined
    )
}

/// The flags sent with an `APPEND` (IM-10): everything the archive
/// recorded except `\Recent`, which is the server's to give, and
/// `\Deleted`, which MailSave never sets at a destination.
#[must_use]
pub fn flags_to_send(archived: &Flags) -> Flags {
    Flags::new(
        archived
            .iter()
            .filter(|flag| !flag.eq_ignore_ascii_case("\\Recent") && !flag.eq_ignore_ascii_case("\\Deleted")),
    )
    .unwrap_or_default()
}

/// How a run that could not go on is classed.
fn end_for(failure: &RunFailure) -> RunEnd {
    let needs_person = matches!(
        failure.class,
        FailureClass::Auth | FailureClass::Certificate | FailureClass::TlsVersion
    ) || matches!(
        failure.code.as_str(),
        "plan_stale" | "append_outcome_unknown" | "destination_over_quota"
    );
    if needs_person {
        RunEnd::NeedsAttention
    } else {
        RunEnd::Failed
    }
}

/// Why work on a folder stopped.
enum Halt {
    /// A stop request.
    Stopped,
    /// The run cannot continue.
    Fatal(RunFailure),
    /// This folder cannot continue; the next one may.
    Folder(String),
}

fn halt_from(failure: ReadFailure, what: &str) -> Halt {
    match failure {
        ReadFailure::Stopped => Halt::Stopped,
        ReadFailure::Fatal(failure) => Halt::Fatal(failure),
        ReadFailure::Unfetchable(failure) => Halt::Folder(format!("{what}: {}", failure.message)),
        ReadFailure::Operation(error) => Halt::Folder(format!("{what}: {error}.")),
        ReadFailure::EpochChanged => Halt::Folder(format!(
            "{what}: the destination folder was replaced while the restore was running. Run the restore again; \
             it checks what is there before it adds anything."
        )),
    }
}

/// What is known about a destination message that was fetched.
struct Seen {
    hash: ObjectHash,
    signature: Signature,
    flags: Flags,
    date: Option<Timestamp>,
}

/// The folder in hand.
struct Work<'p> {
    ordinal: u32,
    planned: &'p PlannedRestoreFolder,
    source_wire: Vec<u8>,
    destination: FolderWireName,
    epoch: SourceEpoch,
    created: bool,
    counts: RestoreCounts,
    /// Unclaimed destination messages, by metadata.
    pool: Vec<Candidate>,
    /// UIDs that exist in the destination folder.
    present: HashSet<u32>,
    /// What was fetched from the destination, so that no message is
    /// fetched twice.
    seen: HashMap<u32, Seen>,
    /// The lowest UID a message added from now on can get.
    floor: u32,
}

struct Run<'a, C: SourceConnector, T: TimeSource, O: RestoreObserver> {
    job_id: JobId,
    plan: &'a RestorePlan,
    relationship: Relationship,
    link: Link<'a, C, T>,
    stop: &'a StopSignal,
    observer: &'a mut O,
    archive: &'a dyn ArchiveReader,
    transfers: &'a TransferStore<'a>,
    totals: RestoreCounts,
    folders: Vec<RestoreFolderReport>,
    failures: Vec<RestoreNote>,
    failures_not_listed: u64,
    unresolved: Vec<RestoreNote>,
    unresolved_not_listed: u64,
    warnings: Vec<String>,
    throughput: Throughput,
    last_offer: Option<Duration>,
    revision: u64,
}

impl<C, T, O> Run<'_, C, T, O>
where
    C: SourceConnector,
    C::Session: MailboxWriter,
    T: TimeSource,
    O: RestoreObserver,
{
    fn snapshot(&mut self, phase: &'static str, work: Option<&Work<'_>>) -> RestoreProgress {
        let mut counts = self.totals;
        if let Some(work) = work {
            counts.add(&work.counts);
        }
        self.revision += 1;
        RestoreProgress {
            job_id: self.job_id.to_string(),
            revision: self.revision,
            phase,
            folders_total: self.plan.folders.len() as u64,
            folders_done: self.folders.len() as u64,
            current_folder: work.map(|work| work.planned.source_display_name.clone()),
            counts,
            messages_expected: self.plan.estimate.messages_in_scope,
            bytes_expected: self.plan.estimate.bytes_in_scope,
            totals_are_estimates: true,
            bytes_per_second: self.throughput.bytes_per_second(),
            seconds_elapsed: self.link.elapsed().as_secs(),
        }
    }

    fn offer_progress(&mut self, work: &Work<'_>) {
        let now = self.link.elapsed();
        self.throughput
            .record(now, self.totals.bytes_added + work.counts.bytes_added);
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

    fn publish_progress(&mut self, phase: &'static str) {
        self.last_offer = Some(self.link.elapsed());
        let snapshot = self.snapshot(phase, None);
        self.observer.progress(&snapshot);
    }

    fn push_folder(&mut self, report: RestoreFolderReport) {
        self.totals.add(&report.counts);
        self.observer.folder_finished(self.folders.len(), &report);
        self.folders.push(report);
        self.publish_progress("copying");
    }

    fn folder_report(planned: &PlannedRestoreFolder, state: &str, error: Option<String>) -> RestoreFolderReport {
        RestoreFolderReport {
            source_display_name: planned.source_display_name.clone(),
            destination_display_name: planned.destination_display_name.clone(),
            destination_wire_name_hex: planned.destination_wire_name_hex.clone(),
            state: state.to_owned(),
            created: false,
            destination_epoch: planned.destination_epoch,
            counts: RestoreCounts::default(),
            error,
        }
    }

    fn note(&mut self, work: &Work<'_>, message: &MessageRecord, code: &str, reason: String, unresolved: bool) {
        let note = RestoreNote {
            folder: work.planned.source_display_name.clone(),
            archive_uid: message.local_uid.get(),
            object_hash: message.object_hash.to_hex(),
            code: code.to_owned(),
            reason,
        };
        let (list, extra) = if unresolved {
            (&mut self.unresolved, &mut self.unresolved_not_listed)
        } else {
            (&mut self.failures, &mut self.failures_not_listed)
        };
        if list.len() < MAX_LISTED {
            list.push(note);
        } else {
            *extra += 1;
        }
    }

    fn occurrence(work: &Work<'_>, message: &MessageRecord) -> ArchivedOccurrence {
        ArchivedOccurrence {
            folder: work.source_wire.clone(),
            uid_validity: work.planned.source_uid_validity,
            local_uid: message.local_uid.get(),
        }
    }

    /// Records a message that failed without anything being sent.
    fn fail_unsent(
        &mut self,
        work: &mut Work<'_>,
        message: &MessageRecord,
        code: &str,
        reason: String,
    ) -> Result<(), Halt> {
        let source = Self::occurrence(work, message);
        self.transfers
            .failed_before_append(
                &NewIntent {
                    job: self.job_id,
                    folder_ordinal: work.ordinal,
                    source: &source,
                    object_hash: message.object_hash,
                    byte_length: message.byte_length,
                    destination_folder: work.destination.as_bytes(),
                    destination_epoch: work.epoch.get(),
                    boundary_uid: work.floor,
                },
                code,
                &reason,
            )
            .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
        work.counts.failed += 1;
        self.note(work, message, code, reason, false);
        Ok(())
    }

    /// Creates the folder if the plan says it is missing, then opens it
    /// read-only.
    async fn open_or_create(
        &mut self,
        planned: &PlannedRestoreFolder,
        wire: &FolderWireName,
    ) -> Result<(ExaminedFolder, bool), Halt> {
        let name = &planned.destination_display_name;
        let mut created = false;
        let mut refusal: Option<String> = None;
        if !planned.destination_exists {
            match self
                .link
                .once(async |session: &mut C::Session| session.create_folder(wire).await)
                .await
            {
                Ok(CreateOutcome::Created) => created = true,
                // Refused: perhaps it exists by now. Opening it tells.
                Ok(CreateOutcome::Refused { text }) => refusal = Some(text),
                Err(WriteFailure::NotSent(failure)) => {
                    return Err(halt_from(
                        failure,
                        &format!("The folder \"{name}\" could not be created"),
                    ));
                }
                // The connection failed around the CREATE. Whether the
                // folder exists now is found out by opening it; a CREATE
                // cannot make two of anything.
                Err(WriteFailure::Session(error)) => refusal = Some(error.to_string()),
            }
        }
        match self.link.open_folder(wire, None).await {
            Ok(examined) => Ok((examined, created)),
            Err(ReadFailure::Operation(error)) => Err(Halt::Folder(match refusal {
                Some(text) => format!("The folder \"{name}\" could not be created. The server said: {text}"),
                None => format!("The folder \"{name}\" could not be opened: {error}."),
            })),
            Err(failure) => Err(halt_from(
                failure,
                &format!("The folder \"{name}\" could not be opened"),
            )),
        }
    }

    /// Reads the destination folder's messages into the work in hand.
    async fn take_inventory(&mut self, work: &mut Work<'_>, examined: &ExaminedFolder) -> Result<(), Halt> {
        let what = "The destination folder could not be read";
        let uids: Vec<SourceUid> = if examined.exists == Some(0) {
            Vec::new()
        } else {
            self.link
                .read(async |session: &mut C::Session| session.list_uids().await)
                .await
                .map_err(|failure| halt_from(failure, what))?
        };
        work.present = uids.iter().map(|uid| uid.get()).collect();
        let highest = work.present.iter().copied().max().unwrap_or(0);
        work.floor = examined.uid_next.unwrap_or(0).max(highest.saturating_add(1)).max(1);
        let claimed = self
            .transfers
            .claimed_uids(&self.relationship, work.destination.as_bytes(), work.epoch.get())
            .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
        let unclaimed: Vec<SourceUid> = uids.into_iter().filter(|uid| !claimed.contains(&uid.get())).collect();
        for batch in unclaimed.chunks(METADATA_BATCH) {
            let described = self
                .link
                .read(async |session: &mut C::Session| session.fetch_metadata(batch).await)
                .await
                .map_err(|failure| halt_from(failure, what))?;
            let mut by_uid: HashMap<u32, Candidate> = described
                .into_iter()
                .map(|metadata| {
                    let uid = metadata.uid.get();
                    let date = match metadata.server_date {
                        ServerDate::Valid(at) => Some(at),
                        _ => None,
                    };
                    (
                        uid,
                        Candidate {
                            uid,
                            size: metadata.announced_size,
                            date,
                            flags: metadata.flags,
                        },
                    )
                })
                .collect();
            // A message the server would not describe has no hints, and
            // is therefore compared with everything (MT-1).
            for uid in batch {
                work.pool.push(by_uid.remove(&uid.get()).unwrap_or(Candidate {
                    uid: uid.get(),
                    size: None,
                    date: None,
                    flags: Flags::empty(),
                }));
            }
        }
        Ok(())
    }

    /// Fetches a destination message once and remembers what it is.
    /// `Ok(false)` if the server would not give it.
    async fn look_at(&mut self, work: &mut Work<'_>, uid: u32) -> Result<bool, Halt> {
        if work.seen.contains_key(&uid) {
            return Ok(true);
        }
        let Ok(wanted) = SourceUid::new(uid) else {
            return Ok(false);
        };
        let fetched = self
            .link
            .read(async |session: &mut C::Session| session.fetch_message(wanted).await)
            .await;
        match fetched {
            Ok(message) => {
                work.seen.insert(
                    uid,
                    Seen {
                        hash: ObjectHash::of(&message.bytes),
                        signature: Signature::of(&message.bytes),
                        flags: message.metadata.flags,
                        date: match message.metadata.server_date {
                            ServerDate::Valid(at) => Some(at),
                            _ => None,
                        },
                    },
                );
                Ok(true)
            }
            Err(ReadFailure::Operation(_) | ReadFailure::Unfetchable(_)) => Ok(false),
            Err(failure) => Err(halt_from(failure, "A destination message could not be read")),
        }
    }

    /// The level at which destination message `uid` is the same as the
    /// archived message: 4 for the same bytes, 3 for the same signature,
    /// `None` for neither or if it cannot be fetched.
    async fn compare(
        &mut self,
        work: &mut Work<'_>,
        uid: u32,
        hash: &ObjectHash,
        signature: &Signature,
    ) -> Result<Option<u8>, Halt> {
        if !self.look_at(work, uid).await? {
            return Ok(None);
        }
        Ok(work.seen.get(&uid).and_then(|seen| {
            if &seen.hash == hash {
                Some(4)
            } else if &seen.signature == signature {
                Some(3)
            } else {
                None
            }
        }))
    }

    fn settled<'s>(
        &self,
        source: &'s ArchivedOccurrence,
        place: &'s DestinationPlace,
        message: &MessageRecord,
        origin: MappingOrigin,
        level: u8,
        flags_set: Option<&'s str>,
    ) -> Settled<'s> {
        Settled {
            relationship: self.relationship,
            job: self.job_id,
            source,
            place,
            object_hash: message.object_hash,
            origin,
            verification_level: level,
            flags_set,
        }
    }

    /// Handles one archived message that is in scope and not yet mapped.
    async fn restore_message(&mut self, work: &mut Work<'_>, message: &MessageRecord) -> Result<(), Halt> {
        let bytes = match self
            .archive
            .read_object(&message.object_hash, self.plan.max_message_bytes)
        {
            Ok(bytes) => bytes,
            Err(error) => {
                // A23: a damaged or missing object is never restored and
                // never reported as a success.
                let code = match error {
                    ArchiveError::ObjectTooLarge { .. } => "too_large_for_memory",
                    _ => "archive_object_unreadable",
                };
                return self.fail_unsent(
                    work,
                    message,
                    code,
                    format!("The archived message could not be read, so it was not restored: {error}."),
                );
            }
        };
        let signature = Signature::of(&bytes);
        let source = Self::occurrence(work, message);

        // Is it there already? (9.3)
        let wanted = Wanted {
            size: message.byte_length,
            date: message.internal_date.at,
            flags: &message.flags,
        };
        for uid in candidates_for(&wanted, &work.pool) {
            let Some(level) = self.compare(work, uid, &message.object_hash, &signature).await? else {
                continue;
            };
            let place = DestinationPlace {
                folder: work.destination.as_bytes().to_vec(),
                epoch: work.epoch.get(),
                uid,
            };
            let settled = self.settled(&source, &place, message, MappingOrigin::Matched, level, None);
            self.transfers
                .matched_existing(work.ordinal, message.byte_length, &settled)
                .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
            work.pool.retain(|candidate| candidate.uid != uid);
            work.counts.matched_existing += 1;
            let differs = work.seen.get(&uid).is_some_and(|seen| {
                !same_flags(&seen.flags, &flags_to_send(&message.flags)) || seen.date != Some(message.internal_date.at)
            });
            if differs {
                work.counts.matched_with_different_metadata += 1;
            }
            return Ok(());
        }

        // Add it. (9.5)
        if self.plan.append_limit.is_some_and(|limit| message.byte_length > limit) {
            return self.fail_unsent(
                work,
                message,
                AppendRefusal::TooLarge.code(),
                format!(
                    "The message is {} bytes and the destination accepts at most {}.",
                    message.byte_length,
                    self.plan.append_limit.unwrap_or(0)
                ),
            );
        }
        let flags = flags_to_send(&message.flags);
        let item = self
            .transfers
            .record_intent(&NewIntent {
                job: self.job_id,
                folder_ordinal: work.ordinal,
                source: &source,
                object_hash: message.object_hash,
                byte_length: message.byte_length,
                destination_folder: work.destination.as_bytes(),
                destination_epoch: work.epoch.get(),
                boundary_uid: work.floor,
            })
            .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
        let store = |result: Result<(), PersistenceError>| result.map_err(|error| Halt::Fatal(storage_failure(&error)));
        let new = NewMessage {
            bytes: &bytes,
            flags: &flags,
            internal_date: Some(message.internal_date.at),
        };
        let destination = work.destination.clone();
        let outcome = self
            .link
            .once(async |session: &mut C::Session| session.append(&destination, &new).await)
            .await;
        let assigned = match outcome {
            Ok(AppendOutcome::Stored { assigned }) => assigned,
            Ok(AppendOutcome::Refused { reason, text }) => {
                let said = format!(
                    "The destination refused the message ({}). The server said: {text}",
                    reason.code()
                );
                store(self.transfers.failed(item, reason.code(), &said))?;
                work.counts.failed += 1;
                self.note(work, message, reason.code(), said.clone(), false);
                return match reason {
                    AppendRefusal::OverQuota => Err(Halt::Fatal(RunFailure {
                        class: FailureClass::Quota,
                        code: "destination_over_quota".to_owned(),
                        message: format!("The destination mailbox is full. The server said: {text}"),
                        remedy: "Make room at the destination or raise its quota, then run the restore again. It \
                                 does not repeat what is already there."
                            .to_owned(),
                    })),
                    AppendRefusal::NoPermission | AppendRefusal::FolderMissing => Err(Halt::Folder(said)),
                    AppendRefusal::TooLarge | AppendRefusal::NulBytes | AppendRefusal::Other => Ok(()),
                };
            }
            Err(WriteFailure::NotSent(failure)) => {
                store(self.transfers.intent_not_sent(item))?;
                return Err(halt_from(failure, "The destination could not be reached"));
            }
            Err(WriteFailure::Session(error)) if definitely_not_sent(&error) => {
                let said = format!("The message could not be sent as it is: {error}.");
                store(self.transfers.failed(item, "not_sendable", &said))?;
                work.counts.failed += 1;
                self.note(work, message, "not_sendable", said, false);
                return Ok(());
            }
            Err(WriteFailure::Session(error)) => {
                // AP-1: it may be there, it may not. Never send it again
                // on a guess.
                let said = format!(
                    "The connection failed while this message was being added, so it is not known whether the \
                     destination has it: {error}."
                );
                store(self.transfers.needs_reconciliation(item, "outcome_unknown", &said))?;
                work.counts.unresolved += 1;
                self.note(work, message, "outcome_unknown", said, true);
                return Err(Halt::Fatal(RunFailure {
                    class: FailureClass::Network,
                    code: "append_outcome_unknown".to_owned(),
                    message: format!(
                        "The connection to the destination failed while a message was being added to \"{}\", so \
                         MailSave does not know whether it arrived.",
                        work.planned.destination_display_name
                    ),
                    remedy: "Run the restore again. It first looks for that message at the destination by its \
                             content and adds it only if it is not there, so nothing is duplicated."
                        .to_owned(),
                }));
            }
        };
        // Where is it? (9.5 step 3)
        let uid = match assigned {
            Some(assigned) if assigned.epoch == work.epoch => assigned.uid.get(),
            Some(assigned) => {
                // The folder is not the one that was opened any more.
                let place = DestinationPlace {
                    folder: work.destination.as_bytes().to_vec(),
                    epoch: assigned.epoch.get(),
                    uid: assigned.uid.get(),
                };
                let sent_flags = flags.to_text();
                let settled = self.settled(&source, &place, message, MappingOrigin::Created, 1, Some(&sent_flags));
                store(self.transfers.acknowledged(item, &settled))?;
                work.counts.added += 1;
                work.counts.bytes_added += message.byte_length;
                work.counts.acknowledged_only += 1;
                return Err(Halt::Folder(format!(
                    "The destination folder \"{}\" was replaced while the restore was running (its UIDVALIDITY \
                     changed). The message just added is recorded as acknowledged only. Run the restore again.",
                    work.planned.destination_display_name
                )));
            }
            None => match self.locate(work, &message.object_hash, &signature).await? {
                Ok(uid) => uid,
                Err((code, said)) => {
                    // Accepted, but not found again: counted as
                    // unresolved, not as added, because MailSave cannot
                    // point at it.
                    store(self.transfers.needs_reconciliation(item, code, &said))?;
                    work.counts.unresolved += 1;
                    self.note(work, message, code, said, true);
                    return Ok(());
                }
            },
        };
        work.counts.added += 1;
        work.counts.bytes_added += message.byte_length;
        work.floor = work.floor.max(uid.saturating_add(1));
        work.present.insert(uid);
        let place = DestinationPlace {
            folder: work.destination.as_bytes().to_vec(),
            epoch: work.epoch.get(),
            uid,
        };
        let flags_text = flags.to_text();
        let settled = self.settled(&source, &place, message, MappingOrigin::Created, 1, Some(&flags_text));
        store(self.transfers.acknowledged(item, &settled))?;

        // What did the server make of it? (9.4)
        let mut level = self.compare(work, uid, &message.object_hash, &signature).await?;
        if level.is_none() && !work.seen.contains_key(&uid) {
            // Some servers show a new message only once the folder is
            // opened again.
            self.link
                .open_folder(&work.destination, Some(work.epoch))
                .await
                .map_err(|failure| halt_from(failure, "The destination folder could not be opened again"))?;
            level = self.compare(work, uid, &message.object_hash, &signature).await?;
        }
        let (level, metadata_kept) = match (level, work.seen.remove(&uid)) {
            (Some(level), Some(seen)) => (
                level,
                same_flags(&seen.flags, &flags) && seen.date == Some(message.internal_date.at),
            ),
            (None, Some(_)) => {
                self.note(
                    work,
                    message,
                    "verify_mismatch",
                    "The destination accepted the message, but what it gives back is neither the same bytes nor \
                     equivalent by signature. It is recorded as acknowledged only (V1); look at it there."
                        .to_owned(),
                    false,
                );
                (1, true)
            }
            _ => match self.describe(uid).await? {
                Some((seen_flags, date))
                    if same_flags(&seen_flags, &flags) && date == Some(message.internal_date.at) =>
                {
                    (2, true)
                }
                _ => (1, true),
            },
        };
        match level {
            4 => work.counts.verified_exact += 1,
            3 => work.counts.verified_equivalent += 1,
            2 => work.counts.verified_metadata += 1,
            _ => work.counts.acknowledged_only += 1,
        }
        if !metadata_kept {
            work.counts.metadata_not_preserved += 1;
        }
        let settled = self.settled(
            &source,
            &place,
            message,
            MappingOrigin::Created,
            level,
            Some(&flags_text),
        );
        store(self.transfers.done(item, &settled))
    }

    /// The flags and date of one destination message, if the server will
    /// say.
    async fn describe(&mut self, uid: u32) -> Result<Option<(Flags, Option<Timestamp>)>, Halt> {
        let Ok(wanted) = SourceUid::new(uid) else {
            return Ok(None);
        };
        let uids = [wanted];
        let described = self
            .link
            .read(async |session: &mut C::Session| session.fetch_metadata(&uids).await)
            .await;
        match described {
            Ok(all) => Ok(all.into_iter().find(|metadata| metadata.uid == wanted).map(|metadata| {
                let date = match metadata.server_date {
                    ServerDate::Valid(at) => Some(at),
                    _ => None,
                };
                (metadata.flags, date)
            })),
            Err(ReadFailure::Operation(_) | ReadFailure::Unfetchable(_)) => Ok(None),
            Err(failure) => Err(halt_from(failure, "A destination message could not be read")),
        }
    }

    /// Finds the message that was just added on a server without
    /// `APPENDUID`: among the messages above the boundary recorded with
    /// the intent, the one with the same content (9.5 step 3). Exactly one
    /// is adopted. None, or several, is reported and left for a person.
    async fn locate(
        &mut self,
        work: &mut Work<'_>,
        hash: &ObjectHash,
        signature: &Signature,
    ) -> Result<Result<u32, (&'static str, String)>, Halt> {
        let what = "The destination folder could not be read after adding a message";
        let examined = self
            .link
            .open_folder(&work.destination, Some(work.epoch))
            .await
            .map_err(|failure| halt_from(failure, what))?;
        let floor = work.floor;
        let above: Vec<u32> = match examined.uid_next {
            Some(next) if next > floor && next - floor <= MAX_LOCATE => (floor..next).collect(),
            Some(next) if next > floor => {
                work.floor = next;
                return Ok(Err((
                    "not_located",
                    format!(
                        "The server accepted the message without saying where it put it, and {} messages \
                         arrived in the folder at the same time, too many to tell which one it is.",
                        next - floor
                    ),
                )));
            }
            _ => self
                .link
                .read(async |session: &mut C::Session| session.list_uids().await)
                .await
                .map_err(|failure| halt_from(failure, what))?
                .into_iter()
                .map(|uid| uid.get())
                .filter(|uid| *uid >= floor)
                .collect(),
        };
        let mut found = Vec::new();
        for uid in above {
            if self.compare(work, uid, hash, signature).await?.is_some() {
                found.push(uid);
            }
        }
        if let Some(next) = examined.uid_next {
            work.floor = work.floor.max(next);
        }
        Ok(match found.as_slice() {
            [uid] => Ok(*uid),
            [] => Err((
                "not_located",
                "The server accepted the message without saying where it put it, and MailSave could not find it \
                 in the folder afterwards."
                    .to_owned(),
            )),
            _ => Err((
                "several_candidates",
                format!(
                    "The server accepted the message without saying where it put it, and {} identical new \
                     messages are in the folder, so another program added the same message at the same time.",
                    found.len()
                ),
            )),
        })
    }

    /// The archived messages of the folder, up to the plan's captured
    /// inventory.
    async fn copy_messages(&mut self, work: &mut Work<'_>, folder: crate::ids::FolderId) -> Result<(), Halt> {
        let known = self
            .transfers
            .mappings(&self.relationship, &work.source_wire, work.destination.as_bytes())
            .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
        let mut after: Option<LocalUid> = None;
        loop {
            let page = self.archive.messages(folder, after, ARCHIVE_PAGE).map_err(|error| {
                Halt::Folder(format!(
                    "The archive's list of this folder's messages could not be read: {error}."
                ))
            })?;
            let Some(last) = page.last() else { return Ok(()) };
            after = Some(last.local_uid);
            for message in &page {
                if message.local_uid.get() > work.planned.source_highest_uid {
                    // Stored after the plan was made: the next restore's.
                    return Ok(());
                }
                self.observer.at_boundary();
                if self.stop.requested() != StopRequest::None {
                    return Err(Halt::Stopped);
                }
                match in_scope(&message.flags, message.source_presence, &self.plan.policies) {
                    Err("deleted") => work.counts.skipped_deleted += 1,
                    Err(_) => work.counts.skipped_not_present += 1,
                    Ok(()) => {
                        work.counts.in_scope += 1;
                        let earlier = known.get(&(work.planned.source_uid_validity, message.local_uid.get()));
                        let still_there = earlier.is_some_and(|earlier| {
                            earlier.epoch == work.epoch.get() && work.present.contains(&earlier.uid)
                        });
                        if still_there {
                            work.counts.already_restored += 1;
                        } else {
                            // MT-7: a mapped message that has gone from
                            // the destination is copied again.
                            self.restore_message(work, message).await?;
                        }
                    }
                }
                self.offer_progress(work);
            }
        }
    }

    /// Handles one folder of the plan. `Err` only for what ends the run.
    async fn restore_folder(&mut self, ordinal: usize, planned: &PlannedRestoreFolder) -> Result<(), Halt> {
        let fail = |run: &mut Self, error: String| {
            run.push_folder(Self::folder_report(planned, "failed", Some(error)));
            Ok(())
        };
        let names = (
            crate::hex::decode(&planned.source_wire_name_hex).and_then(|bytes| FolderWireName::new(bytes).ok()),
            crate::hex::decode(&planned.destination_wire_name_hex).and_then(|bytes| FolderWireName::new(bytes).ok()),
        );
        let (Some(source_wire), Some(destination)) = names else {
            return fail(
                self,
                "The plan's folder names cannot be read. Make a new plan.".to_owned(),
            );
        };
        let source_account = self.relationship.source_account;
        let folder = match self.archive.folder_by_wire_name(source_account, &source_wire) {
            Ok(Some(folder)) if folder.local_uidvalidity.get() == planned.source_uid_validity => folder,
            Ok(_) => {
                return fail(
                    self,
                    "The archive no longer has this folder as the plan saw it. Make a new plan.".to_owned(),
                );
            }
            Err(error) => return fail(self, format!("The archive could not be read: {error}.")),
        };
        let (examined, created) = match self.open_or_create(planned, &destination).await {
            Ok(opened) => opened,
            Err(Halt::Folder(error)) => return fail(self, error),
            Err(other) => {
                let state = if matches!(other, Halt::Stopped) {
                    "stopped"
                } else {
                    "failed"
                };
                self.push_folder(Self::folder_report(planned, state, None));
                return Err(other);
            }
        };
        let Some(epoch) = examined.uid_validity else {
            self.link.leave_folder();
            return fail(
                self,
                "The destination gives this folder no UIDVALIDITY, so MailSave cannot keep track of what it adds \
                 there. Nothing was added."
                    .to_owned(),
            );
        };
        let mut work = Work {
            ordinal: u32::try_from(ordinal).unwrap_or(u32::MAX),
            planned,
            source_wire: source_wire.as_bytes().to_vec(),
            destination,
            epoch,
            created,
            counts: RestoreCounts::default(),
            pool: Vec::new(),
            present: HashSet::new(),
            seen: HashMap::new(),
            floor: 1,
        };
        if planned.destination_epoch.is_some_and(|planned| planned != epoch.get()) {
            // MT-6: earlier claims are void. They are keyed by the old
            // UIDVALIDITY, so they simply do not apply, and the folder is
            // compared by content below.
            self.warnings.push(format!(
                "The destination folder \"{}\" was replaced since the plan was made (its UIDVALIDITY changed). \
                 What MailSave knew about it was set aside and its messages were compared by content.",
                planned.destination_display_name
            ));
        }
        let mut outcome = self.take_inventory(&mut work, &examined).await;
        if outcome.is_ok() {
            outcome = self.copy_messages(&mut work, folder.id).await;
        }
        self.link.leave_folder();
        let (state, error) = match &outcome {
            Ok(()) => ("completed", None),
            Err(Halt::Stopped) => ("stopped", None),
            Err(Halt::Folder(error)) => ("failed", Some(error.clone())),
            Err(Halt::Fatal(failure)) => ("failed", Some(failure.message.clone())),
        };
        self.push_folder(RestoreFolderReport {
            source_display_name: planned.source_display_name.clone(),
            destination_display_name: planned.destination_display_name.clone(),
            destination_wire_name_hex: planned.destination_wire_name_hex.clone(),
            state: state.to_owned(),
            created: work.created,
            destination_epoch: Some(work.epoch.get()),
            counts: work.counts,
            error,
        });
        match outcome {
            Err(Halt::Folder(_)) => Ok(()),
            other => other,
        }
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

fn connection_stats(stats: LinkStats) -> ConnectionStats {
    ConnectionStats {
        connections: stats.connections,
        retries: stats.retries,
        throttled: stats.throttled,
        keepalives: stats.keepalives,
    }
}

/// A report for a run that ended before it reached the destination.
fn early_report(job_id: JobId, plan: &RestorePlan, clock: &dyn Clock, failure: &RunFailure) -> RestoreReport {
    let now = clock.now().to_rfc3339();
    let totals = RestoreCounts::default();
    RestoreReport {
        report_version: RESTORE_REPORT_VERSION,
        kind: "restore".to_owned(),
        job_id: job_id.to_string(),
        outcome: end_for(failure).as_str().to_owned(),
        archive_path: plan.archive_path.clone(),
        archive_id: plan.archive_id.clone(),
        source: plan.source.clone(),
        destination: plan.destination.clone(),
        started_at: now.clone(),
        finished_at: now,
        seconds_elapsed: 0,
        security: None,
        weak_security: plan.uses_weak_security(),
        totals,
        folders: Vec::new(),
        failures: Vec::new(),
        failures_not_listed: 0,
        unresolved: Vec::new(),
        unresolved_not_listed: 0,
        quirks: Vec::new(),
        commands: DestinationCommands {
            sent: Vec::new(),
            within_destination_rule: true,
            violations: Vec::new(),
        },
        connection: ConnectionStats::default(),
        verification: RestoreVerification::of(&totals, false),
        warnings: Vec::new(),
        error: Some(report_error(failure)),
    }
}

/// Runs a restore plan.
///
/// The run always ends with a report; there is no error return, because a
/// failed restore is a result the person has to see. Every message the
/// run adds is recorded in `transfers` before and after the `APPEND`
/// (see the module notes), so the database is the truth about what was
/// written even if the program dies.
///
/// The future is not `Send`. Drive it on one thread.
pub async fn run_restore<C, T, O>(
    parts: RestoreParts<'_, C, T, O>,
    job_id: JobId,
    destination: &Account,
    plan: &RestorePlan,
    archive: &dyn ArchiveReader,
    transfers: &TransferStore<'_>,
) -> RestoreDone
where
    C: SourceConnector,
    C::Session: MailboxWriter,
    T: TimeSource,
    O: RestoreObserver,
{
    let RestoreParts {
        connector,
        time,
        clock,
        stop,
        observer,
        options,
    } = parts;

    // PL-4: the plan must still stand.
    let archive_id = archive.manifest().archive_id();
    let stale = plan
        .check_fresh(destination, clock.now(), options.max_plan_age)
        .and_then(|()| {
            if archive_id.to_string() == plan.archive_id {
                Ok(())
            } else {
                Err(RestorePlanStale::ArchiveChanged)
            }
        })
        .and_then(|()| {
            AccountId::parse(&plan.source.id).map_err(|error| RestorePlanStale::Unreadable {
                reason: error.to_string(),
            })
        });
    let source_account = match stale {
        Ok(source_account) => source_account,
        Err(stale) => {
            let failure = RunFailure {
                class: FailureClass::Protocol,
                code: "plan_stale".to_owned(),
                message: format!("This restore's plan can no longer be used: {stale}."),
                remedy: "Start the restore again to make a new plan. Nothing was sent to the destination.".to_owned(),
            };
            return RestoreDone {
                end: end_for(&failure),
                report: early_report(job_id, plan, clock, &failure),
            };
        }
    };

    let started_at = clock.now();
    let mut run = Run {
        job_id,
        plan,
        relationship: Relationship {
            archive: archive_id,
            source_account,
            destination_account: destination.id(),
        },
        link: Link::new(connector, time, stop, options.retry, options.keepalive_after),
        stop,
        observer,
        archive,
        transfers,
        totals: RestoreCounts::default(),
        folders: Vec::new(),
        failures: Vec::new(),
        failures_not_listed: 0,
        unresolved: Vec::new(),
        unresolved_not_listed: 0,
        warnings: Vec::new(),
        throughput: Throughput::new(),
        last_offer: None,
        revision: 0,
    };
    run.publish_progress("connecting");

    let mut stopped: Option<StopRequest> = None;
    let mut fatal: Option<RunFailure> = None;
    let mut compared_capabilities = false;
    for (ordinal, planned) in plan.folders.iter().enumerate() {
        if stopped.is_none() && fatal.is_none() {
            run.observer.at_boundary();
            let request = run.stop.requested();
            if request != StopRequest::None {
                stopped = Some(request);
            }
        }
        if stopped.is_some() || fatal.is_some() {
            run.push_folder(Run::<C, T, O>::folder_report(planned, "not_reached", None));
            continue;
        }
        match run.restore_folder(ordinal, planned).await {
            Ok(()) | Err(Halt::Folder(_)) => {}
            Err(Halt::Stopped) => stopped = Some(run.stop.requested().max(StopRequest::Pause)),
            Err(Halt::Fatal(failure)) => fatal = Some(failure),
        }
        if !compared_capabilities && !run.link.capabilities().is_empty() {
            compared_capabilities = true;
            let had_uidplus = plan.has_uidplus();
            let has_uidplus = run.link.capabilities().iter().any(|name| name == "UIDPLUS");
            if had_uidplus != has_uidplus {
                // PL-4 asks for the comparison. The engine works either
                // way, message by message, so the run goes on.
                run.warnings.push(
                    "The destination's capabilities changed since the plan was made (UIDPLUS). The run went by \
                     what each answer actually said."
                        .to_owned(),
                );
            }
        }
    }
    run.link.close().await;
    let commands = run.link.commands();
    if !commands.read_only && fatal.is_none() {
        // Cannot happen unless MailSave has a bug; never hide it.
        fatal = Some(RunFailure {
            class: FailureClass::Protocol,
            code: "destination_rule_broken".to_owned(),
            message: format!(
                "MailSave sent a command a destination must never get ({}). This is a bug in MailSave.",
                commands.violations.join(", ")
            ),
            remedy: "Please report it.".to_owned(),
        });
    }
    let clean = fatal.is_none() && stopped.is_none();
    if clean {
        run.observer.finishing();
    }
    run.publish_progress("finishing");

    let totals = run.totals;
    let folder_failed = run.folders.iter().any(|folder| folder.state == "failed");
    let end = match (&fatal, stopped) {
        (Some(failure), _) => end_for(failure),
        (None, Some(StopRequest::Cancel)) => RunEnd::Cancelled,
        (None, Some(_)) => RunEnd::Paused,
        (None, None) => {
            let verification = RestoreVerification::of(&totals, true);
            if verification.fully_verified && !folder_failed {
                RunEnd::Completed
            } else {
                RunEnd::CompletedWithWarnings
            }
        }
    };
    if totals.matched_with_different_metadata > 0 {
        run.warnings.push(format!(
            "{} message(s) that were already at the destination have other flags or another date there than in \
             the archive. They were left as they are.",
            totals.matched_with_different_metadata
        ));
    }
    if totals.unresolved > 0 && fatal.is_none() {
        run.warnings.push(
            "Some messages were accepted by the destination but could not be found again. They are listed as \
             unresolved. Running the restore again looks for them by content and adds nothing twice."
                .to_owned(),
        );
    }
    let finished_at = clock.now();
    let quirks = run
        .link
        .quirks()
        .into_iter()
        .map(|quirk| QuirkSeen {
            kind: quirk.kind.to_owned(),
            count: quirk.count,
        })
        .collect();
    let report = RestoreReport {
        report_version: RESTORE_REPORT_VERSION,
        kind: "restore".to_owned(),
        job_id: job_id.to_string(),
        outcome: end.as_str().to_owned(),
        archive_path: plan.archive_path.clone(),
        archive_id: plan.archive_id.clone(),
        source: plan.source.clone(),
        destination: plan.destination.clone(),
        started_at: started_at.to_rfc3339(),
        finished_at: finished_at.to_rfc3339(),
        seconds_elapsed: u64::try_from(finished_at.unix_seconds().saturating_sub(started_at.unix_seconds()))
            .unwrap_or(0),
        security: run.link.security().cloned(),
        weak_security: run.link.security().map_or_else(
            || plan.uses_weak_security(),
            |used| !used.encrypted || used.profile == "legacy_tls",
        ),
        totals,
        folders: run.folders,
        failures: run.failures,
        failures_not_listed: run.failures_not_listed,
        unresolved: run.unresolved,
        unresolved_not_listed: run.unresolved_not_listed,
        quirks,
        commands: DestinationCommands::from(&commands),
        connection: connection_stats(run.link.stats()),
        verification: RestoreVerification::of(&totals, clean && !folder_failed),
        warnings: run.warnings,
        error: fatal.as_ref().map(report_error),
    };
    RestoreDone { end, report }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_and_deleted_are_never_sent_and_the_rest_is_kept() {
        let archived = Flags::new(["\\Seen", "\\Recent", "\\DELETED", "$Forwarded", "work"]).unwrap();
        assert_eq!(flags_to_send(&archived).to_text(), "$Forwarded \\Seen work");
        assert!(flags_to_send(&Flags::empty()).is_empty());
    }

    #[test]
    fn only_errors_raised_before_sending_count_as_not_sent() {
        assert!(definitely_not_sent(&ImapError::SessionUnusable));
        assert!(definitely_not_sent(&ImapError::ForbiddenOnDestination {
            verb: "STORE"
        }));
        assert!(!definitely_not_sent(&ImapError::ConnectionClosed { during: "APPEND" }));
        assert!(!definitely_not_sent(&ImapError::Protocol {
            verb: "APPEND",
            detail: "odd".into(),
        }));
    }

    #[test]
    fn what_only_a_person_can_settle_needs_attention() {
        let failure = |class, code: &str| RunFailure {
            class,
            code: code.to_owned(),
            message: String::new(),
            remedy: String::new(),
        };
        assert_eq!(end_for(&failure(FailureClass::Auth, "x")), RunEnd::NeedsAttention);
        assert_eq!(
            end_for(&failure(FailureClass::Network, "append_outcome_unknown")),
            RunEnd::NeedsAttention
        );
        assert_eq!(
            end_for(&failure(FailureClass::Quota, "destination_over_quota")),
            RunEnd::NeedsAttention
        );
        assert_eq!(
            end_for(&failure(FailureClass::Storage, "job_record_failed")),
            RunEnd::Failed
        );
    }

    #[test]
    fn read_failures_end_the_run_the_folder_or_nothing_more() {
        assert!(matches!(halt_from(ReadFailure::Stopped, "x"), Halt::Stopped));
        assert!(matches!(halt_from(ReadFailure::EpochChanged, "x"), Halt::Folder(text) if text.contains("replaced")));
        let failure = RunFailure {
            class: FailureClass::Network,
            code: "connection_lost".into(),
            message: "Gone.".into(),
            remedy: String::new(),
        };
        assert!(
            matches!(halt_from(ReadFailure::Unfetchable(failure.clone()), "x"), Halt::Folder(text) if text == "x: Gone.")
        );
        assert!(matches!(halt_from(ReadFailure::Fatal(failure), "x"), Halt::Fatal(_)));
    }
}
