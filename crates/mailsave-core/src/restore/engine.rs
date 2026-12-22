//! The restore engine: runs a plan against a destination, one message at a
//! time, and never loses track of what it wrote.
//!
//! # One folder
//!
//! ```text
//! create the folder if the plan says it is missing      CREATE (only now, never while planning)
//! open it read-only                                     EXAMINE
//! list what is there                                    UID SEARCH, UID FETCH of metadata
//! for each archived message in scope:
//!   already restored by an earlier run and still there? -> count it; finish a check that was cut short;
//!                                                          note it for flag sync if its flags changed
//!   a message with the same content already there?      -> record the match, touch nothing (MT-5)
//!   otherwise add it:
//!     1. write the intent to the database               (before anything is sent)
//!     2. APPEND, once, with flags and internal date
//!     3. OK: record the acknowledgement and the mapping
//!        no answer: look at the folder, then adopt, send once more, or leave it to a person
//!     4. fetch it back and compare                      -> V4 exact, V3 equivalent, V2, or V1
//!     5. record the level reached
//! flag sync, if the plan asks for it:                   SELECT, UID STORE +FLAGS / -FLAGS, UID FETCH
//!   only messages MailSave added, only if nobody changed their flags there, never \Deleted
//! ```
//!
//! # The rules it keeps
//!
//! - **Intent first** (9.5 step 1). If the intent cannot be stored, the
//!   `APPEND` is not sent.
//! - **One `APPEND` per message, never repeated blindly** (AP-1). It goes
//!   through `Link::once`. If the connection fails after the command
//!   was handed over, the item becomes `needs_reconciliation` and the
//!   engine looks before it does anything else: it reconnects and
//!   compares what arrived in the folder since the intent's boundary.
//!
//!   | Found | Then |
//!   |---|---|
//!   | exactly one new message with that content | it is adopted; nothing is sent |
//!   | none | the message did not arrive, so it is sent once more |
//!   | several, or too many arrivals to compare | left unresolved for a person |
//!   | the destination cannot be reached | the run ends as `needs_attention`; the next run looks |
//!
//!   A second lost answer for the same message ends the run. An adopted
//!   message is treated like one that was already there: MailSave never
//!   heard the server say it stored it, so it does not claim it as its
//!   own and flag sync leaves it alone (AP-2).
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
//!   V2 or V1, and the report says so. A message a stopped run accepted
//!   but never checked is checked by the next run that meets it.
//! - **An unresolved message keeps the job with the person** (JB-3): the
//!   run ends as `needs_attention`, not as completed.
//! - **Nothing at the destination is deleted.** Flags change only in a
//!   flag sync, only on messages MailSave added, and never `\Deleted`
//!   (FS-1 to FS-3). The session refuses everything else, and the run
//!   checks its own command record at the end.
//!
//! The archive is read on this thread, one message at a time: a restore
//! holds one message in memory.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::Serialize;

use crate::accounts::Account;
use crate::archive::{ArchiveError, ArchiveReader, Flags, FolderWireName, MessageRecord};
use crate::backup::hooks::{self, HookPoint};
use crate::backup::link::{Link, LinkStats, ReadFailure, WriteFailure};
use crate::backup::progress::{PROGRESS_INTERVAL, Throughput};
use crate::backup::report::{ConnectionStats, QuirkSeen, ReportError};
use crate::backup::{
    FailureClass, RetryPolicy, RunEnd, RunFailure, SourceConnector, StopRequest, StopSignal, TimeSource,
};
use crate::clock::{Clock, Timestamp};
use crate::ids::{AccountId, JobId, LocalUid, ObjectHash, SourceEpoch, SourceUid};
use crate::imap::{
    AppendOutcome, AppendRefusal, CreateOutcome, ExaminedFolder, FlagOutcome, ImapError, MailboxReader, MailboxWriter,
    NewMessage, ServerDate,
};
use crate::persistence::{
    ArchivedOccurrence, DestinationPlace, MappingOrigin, MappingRecord, NewIntent, PersistenceError, Relationship,
    Settled, TransferStore,
};

use super::matching::{Candidate, Wanted, candidates_for, same_flags};
use super::plan::{PlannedRestoreFolder, RestorePlan, RestorePlanStale};
use super::planner::{ARCHIVE_PAGE, flags_differ, in_scope};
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

/// How often one message is sent at most when the answer to its `APPEND`
/// is lost. The second send happens only after the destination was looked
/// at and found not to have the message (9.5 step 5); a second lost
/// answer stops the run for a person.
const MAX_SENDS: u32 = 2;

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
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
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
        "plan_stale" | "append_outcome_unknown" | "destination_over_quota" | "unresolved_messages"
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
    /// Occurrences whose upload to this folder has an unknown outcome on
    /// record, with the lowest UID the upload can have got.
    uncertain: HashMap<(u32, u32), u32>,
    /// Occurrences an earlier part of this job added with flags or date
    /// not kept.
    earlier_not_kept: HashSet<(u32, u32)>,
    /// Messages whose flags are to follow the archive's, collected while
    /// the folder is walked and applied at its end.
    to_sync: Vec<FlagJob>,
}

/// One message of a flag sync.
struct FlagJob {
    /// The archived message's UID.
    local_uid: u32,
    /// The destination message's UID.
    uid: u32,
    /// The flags the archive would have MailSave send now.
    wanted: Flags,
    /// The flags MailSave last left on the destination message. `None` if
    /// the record cannot be read; the message is then left alone.
    baseline: Option<Flags>,
}

/// What looking for a just-sent message found.
enum Located {
    /// Exactly one new message with that content, at this UID.
    One(u32),
    /// No new message with that content.
    None,
    /// This many new messages with that content: another program added
    /// the same message at the same moment.
    Several(usize),
    /// This many new messages arrived, too many to compare.
    TooMany(u32),
}

/// Why a message that is not [`Located::One`] could not be pointed at:
/// a code for the report and the end of a sentence for the person.
fn unlocated(located: &Located) -> (&'static str, String) {
    match located {
        Located::One(_) | Located::None => (
            "not_located",
            "MailSave could not find it in the folder afterwards.".to_owned(),
        ),
        Located::Several(count) => (
            "several_candidates",
            format!(
                "{count} identical new messages are in the folder, so another program added the same message at \
                 the same time."
            ),
        ),
        Located::TooMany(count) => (
            "not_located",
            format!("{count} messages arrived in the folder at the same time, too many to tell which one it is."),
        ),
    }
}

/// The flags without `\Recent`, which belongs to a session and not to
/// the message.
fn without_recent(flags: &Flags) -> Flags {
    Flags::new(flags.iter().filter(|flag| !flag.eq_ignore_ascii_case("\\Recent"))).unwrap_or_default()
}

/// What to add to and what to remove from a message's flags `now` so
/// that they become `wanted`. Names are compared without regard to case.
/// `\Recent` and `\Deleted` are never in either list (FS-3).
fn flag_changes(now: &Flags, wanted: &Flags) -> (Flags, Flags) {
    let has = |flags: &Flags, name: &str| flags.iter().any(|flag| flag.eq_ignore_ascii_case(name));
    let fixed = |name: &str| name.eq_ignore_ascii_case("\\Recent") || name.eq_ignore_ascii_case("\\Deleted");
    let add = Flags::new(wanted.iter().filter(|flag| !fixed(flag) && !has(now, flag))).unwrap_or_default();
    let remove = Flags::new(now.iter().filter(|flag| !fixed(flag) && !has(wanted, flag))).unwrap_or_default();
    (add, remove)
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
    /// The job's ID as text, as mappings carry it.
    job_text: String,
    /// True once a message this job added before a stop was met again:
    /// the job is a continued one.
    continued: bool,
    /// Messages sent a second time after the destination was seen not to
    /// have them.
    resent: u64,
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
        flags: (Option<&'s str>, Option<&'s str>),
    ) -> Settled<'s> {
        Settled {
            relationship: self.relationship,
            job: self.job_id,
            source,
            place,
            object_hash: message.object_hash,
            origin,
            verification_level: level,
            flags_set: flags.0,
            flags_seen: flags.1,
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
            let settled = self.settled(&source, &place, message, MappingOrigin::Matched, level, (None, None));
            self.transfers
                .matched_existing(work.ordinal, message.byte_length, &settled)
                .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
            work.pool.retain(|candidate| candidate.uid != uid);
            // An earlier run sent this very message here and never heard
            // the answer; this one sits where that upload would have
            // landed. It is that upload in all likelihood (9.5 step 5),
            // and the report says "adopted", not "was already there".
            let key = (work.planned.source_uid_validity, message.local_uid.get());
            if work.uncertain.get(&key).is_some_and(|boundary| uid >= *boundary) {
                work.counts.adopted += 1;
                return Ok(());
            }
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
        let store = |result: Result<(), PersistenceError>| result.map_err(|error| Halt::Fatal(storage_failure(&error)));
        let new = NewMessage {
            bytes: &bytes,
            flags: &flags,
            internal_date: Some(message.internal_date.at),
        };
        let destination = work.destination.clone();
        let mut sends = 0u32;
        let (item, assigned) = loop {
            sends += 1;
            // The intent is on disk before anything leaves (9.5 step 1).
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
            hooks::reach(HookPoint::RestoreBeforeAppend);
            let outcome = self
                .link
                .once(async |session: &mut C::Session| session.append(&destination, &new).await)
                .await;
            match outcome {
                Ok(AppendOutcome::Stored { assigned }) => {
                    hooks::reach(HookPoint::RestoreAfterAppend);
                    break (item, assigned);
                }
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
                            remedy: "Make room at the destination or raise its quota, then continue the job or run \
                                     the restore again. It does not repeat what is already there."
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
                    // AP-1: it may be there, it may not. Never send it
                    // again on a guess: look first (9.5 step 5).
                    let said = format!(
                        "The connection failed while this message was being added, so it is not known whether the \
                         destination has it: {error}."
                    );
                    store(self.transfers.needs_reconciliation(item, "outcome_unknown", &said))?;
                    let unknown = |work: &Work<'_>, twice: bool| RunFailure {
                        class: FailureClass::Network,
                        code: "append_outcome_unknown".to_owned(),
                        message: format!(
                            "The connection to the destination failed {} a message was being added to \"{}\", so \
                             MailSave does not know whether it arrived.",
                            if twice { "again while" } else { "while" },
                            work.planned.destination_display_name
                        ),
                        remedy: "Continue the job, or run the restore again. Either first looks for that message \
                                 at the destination by its content and adds it only if it is not there, so \
                                 nothing is duplicated."
                            .to_owned(),
                    };
                    let located = match self.reconcile(work, &message.object_hash, &signature).await {
                        Ok(located) => located,
                        Err(halt) => {
                            // The destination cannot be looked at now. The
                            // item stays as it is for the next run.
                            work.counts.unresolved += 1;
                            self.note(work, message, "outcome_unknown", said, true);
                            return Err(match halt {
                                Halt::Stopped => Halt::Stopped,
                                _ => Halt::Fatal(unknown(work, false)),
                            });
                        }
                    };
                    match located {
                        Located::One(uid) => {
                            // It arrived. Adopt it; do not send it again.
                            let level = self
                                .compare(work, uid, &message.object_hash, &signature)
                                .await?
                                .unwrap_or(3);
                            let place = DestinationPlace {
                                folder: work.destination.as_bytes().to_vec(),
                                epoch: work.epoch.get(),
                                uid,
                            };
                            let settled =
                                self.settled(&source, &place, message, MappingOrigin::Matched, level, (None, None));
                            store(
                                self.transfers
                                    .matched_existing(work.ordinal, message.byte_length, &settled),
                            )?;
                            work.seen.remove(&uid);
                            work.present.insert(uid);
                            work.counts.adopted += 1;
                            return Ok(());
                        }
                        // It did not arrive: nothing above the boundary
                        // recorded with the intent has this content. Now,
                        // and only now, sending it again is not a guess.
                        Located::None if sends < MAX_SENDS => {
                            self.resent += 1;
                        }
                        Located::None => {
                            work.counts.unresolved += 1;
                            self.note(work, message, "outcome_unknown", said, true);
                            return Err(Halt::Fatal(unknown(work, true)));
                        }
                        other => {
                            // Several look-alikes, or too much traffic to
                            // tell: a person decides (9.5 step 5).
                            let (code, why) = unlocated(&other);
                            let said = format!(
                                "The connection failed while this message was being added, and afterwards {why}"
                            );
                            store(self.transfers.needs_reconciliation(item, code, &said))?;
                            work.counts.unresolved += 1;
                            self.note(work, message, code, said, true);
                            return Ok(());
                        }
                    }
                }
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
                let settled = self.settled(
                    &source,
                    &place,
                    message,
                    MappingOrigin::Created,
                    1,
                    (Some(&sent_flags), None),
                );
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
                Located::One(uid) => uid,
                other => {
                    // Accepted, but not found again: counted as
                    // unresolved, not as added, because MailSave cannot
                    // point at it.
                    let (code, why) = unlocated(&other);
                    let said = format!("The server accepted the message without saying where it put it, and {why}");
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
        let settled = self.settled(
            &source,
            &place,
            message,
            MappingOrigin::Created,
            1,
            (Some(&flags_text), None),
        );
        store(self.transfers.acknowledged(item, &settled))?;

        // What did the server make of it? (9.4)
        let (level, metadata_kept, shown) = match self.verify_added(work, message, uid, &flags, &signature).await {
            Ok(checked) => checked,
            Err(halt) => {
                // The check was cut short (a stop, a lost connection).
                // The message is there and on record as acknowledged
                // only, and the report must count it as exactly that.
                Self::count_level(&mut work.counts, 1);
                return Err(halt);
            }
        };
        Self::count_level(&mut work.counts, level);
        if !metadata_kept {
            work.counts.metadata_not_preserved += 1;
        }
        let shown = shown.map(|flags| without_recent(&flags).to_text());
        let settled = self.settled(
            &source,
            &place,
            message,
            MappingOrigin::Created,
            level,
            (Some(&flags_text), shown.as_deref()),
        );
        store(self.transfers.done(item, &settled, metadata_kept))
    }

    fn count_level(counts: &mut RestoreCounts, level: u8) {
        match level {
            4 => counts.verified_exact += 1,
            3 => counts.verified_equivalent += 1,
            2 => counts.verified_metadata += 1,
            _ => counts.acknowledged_only += 1,
        }
    }

    /// Fetches a message MailSave added back from the destination and
    /// says what it is (9.4): the level reached (4 exact, 3 equivalent, 2
    /// metadata only, 1 acknowledged only), whether the flags and the
    /// date are the ones that were sent, and the flags the server showed,
    /// if it showed any.
    async fn verify_added(
        &mut self,
        work: &mut Work<'_>,
        message: &MessageRecord,
        uid: u32,
        flags: &Flags,
        signature: &Signature,
    ) -> Result<(u8, bool, Option<Flags>), Halt> {
        let mut level = self.compare(work, uid, &message.object_hash, signature).await?;
        if level.is_none() && !work.seen.contains_key(&uid) {
            // Some servers show a new message only once the folder is
            // opened again.
            self.link
                .open_folder(&work.destination, Some(work.epoch))
                .await
                .map_err(|failure| halt_from(failure, "The destination folder could not be opened again"))?;
            level = self.compare(work, uid, &message.object_hash, signature).await?;
        }
        Ok(match (level, work.seen.remove(&uid)) {
            (Some(level), Some(seen)) => (
                level,
                same_flags(&seen.flags, flags) && seen.date == Some(message.internal_date.at),
                Some(seen.flags),
            ),
            (None, Some(seen)) => {
                self.note(
                    work,
                    message,
                    "verify_mismatch",
                    "The destination accepted the message, but what it gives back is neither the same bytes nor \
                     equivalent by signature. It is recorded as acknowledged only (V1); look at it there."
                        .to_owned(),
                    false,
                );
                (1, true, Some(seen.flags))
            }
            _ => match self.describe(uid).await? {
                Some((seen_flags, date)) => {
                    let kept = same_flags(&seen_flags, flags) && date == Some(message.internal_date.at);
                    (if kept { 2 } else { 1 }, kept, Some(seen_flags))
                }
                None => (1, true, None),
            },
        })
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

    /// Looks for a message that was just sent, among the messages that
    /// arrived in the folder since the boundary recorded with the intent
    /// (9.5 steps 3 and 5). Used when the server accepted the message
    /// without saying where it put it (no `APPENDUID`), and when the
    /// answer to the `APPEND` never arrived.
    ///
    /// Everything above the boundary is new and unclaimed: the boundary
    /// was the folder's next UID before the attempt, and every message
    /// this run located since moved it up.
    async fn locate(&mut self, work: &mut Work<'_>, hash: &ObjectHash, signature: &Signature) -> Result<Located, Halt> {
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
                return Ok(Located::TooMany(next - floor));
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
            [uid] => Located::One(*uid),
            [] => Located::None,
            _ => Located::Several(found.len()),
        })
    }

    /// After an `APPEND` whose answer never arrived: gives the server a
    /// moment (it may still be storing the message it received), then
    /// looks whether the message is there.
    async fn reconcile(
        &mut self,
        work: &mut Work<'_>,
        hash: &ObjectHash,
        signature: &Signature,
    ) -> Result<Located, Halt> {
        self.link
            .settle()
            .await
            .map_err(|failure| halt_from(failure, "The destination could not be reached"))?;
        self.locate(work, hash, signature).await
    }

    /// An archived message that an earlier run, or an earlier part of
    /// this job, already put at the destination, and that is still there.
    ///
    /// Three things can still be owed to it:
    ///
    /// - the check that a stop cut short: a message that was accepted but
    ///   never fetched back is fetched back now;
    /// - its place in this job's report, if this job added it before it
    ///   was stopped and continued;
    /// - a flag sync, if the archive has other flags for it now (FS-1).
    async fn seen_before(
        &mut self,
        work: &mut Work<'_>,
        message: &MessageRecord,
        earlier: &MappingRecord,
    ) -> Result<(), Halt> {
        let key = (work.planned.source_uid_validity, message.local_uid.get());
        let created = earlier.origin == MappingOrigin::Created;
        let mut level = earlier.verification_level;
        let mut kept = !work.earlier_not_kept.contains(&key);
        if created && level < 2 {
            // Accepted, never checked (9.4): check it now.
            let sent = earlier
                .flags_set
                .as_deref()
                .and_then(|text| Flags::parse_text(text).ok())
                .unwrap_or_else(|| flags_to_send(&message.flags));
            if let Ok(bytes) = self
                .archive
                .read_object(&message.object_hash, self.plan.max_message_bytes)
            {
                let signature = Signature::of(&bytes);
                drop(bytes);
                let (reached, kept_now, shown) =
                    self.verify_added(work, message, earlier.uid, &sent, &signature).await?;
                kept = kept && kept_now;
                if reached > level {
                    level = reached;
                    let source = Self::occurrence(work, message);
                    let place = DestinationPlace {
                        folder: work.destination.as_bytes().to_vec(),
                        epoch: work.epoch.get(),
                        uid: earlier.uid,
                    };
                    let sent = sent.to_text();
                    let shown = shown.map(|flags| without_recent(&flags).to_text());
                    let settled = self.settled(
                        &source,
                        &place,
                        message,
                        MappingOrigin::Created,
                        level,
                        (Some(&sent), shown.as_deref().or(earlier.flags_seen.as_deref())),
                    );
                    self.transfers
                        .verified_later(&settled)
                        .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
                    work.counts.verified_later += 1;
                }
            }
        }
        if earlier.job == self.job_text {
            // This job did it, before it was stopped: it belongs in this
            // job's report as what it was.
            self.continued = true;
            if created {
                work.counts.added += 1;
                work.counts.bytes_added += message.byte_length;
                Self::count_level(&mut work.counts, level);
                if !kept {
                    work.counts.metadata_not_preserved += 1;
                }
            } else {
                work.counts.matched_existing += 1;
            }
        } else {
            work.counts.already_restored += 1;
        }
        if self.plan.policies.sync_flags && created && flags_differ(earlier.flags_set.as_deref(), &message.flags) {
            let baseline = earlier
                .flags_seen
                .as_deref()
                .or(earlier.flags_set.as_deref())
                .and_then(|text| Flags::parse_text(text).ok());
            work.to_sync.push(FlagJob {
                local_uid: message.local_uid.get(),
                uid: earlier.uid,
                wanted: flags_to_send(&message.flags),
                baseline,
            });
        }
        Ok(())
    }

    /// Flag sync for one folder (9.6): for each message MailSave added
    /// here whose flags in the archive have changed since, make the
    /// destination's flags follow, unless somebody changed them there.
    ///
    /// - Only messages this relationship **created** are ever on the list
    ///   (FS-3); a message that was already there is not.
    /// - The destination's flags are read first. If they are not what
    ///   MailSave last left there, a person or another program changed
    ///   them, and the message is skipped and counted (FS-2).
    /// - `\Deleted` is never set and never cleared; a message that
    ///   somebody marked as deleted counts as changed there.
    /// - A refusal ends the folder's flag sync, not the restore: the mail
    ///   itself is where it should be.
    async fn sync_flags(&mut self, work: &mut Work<'_>) -> Result<(), Halt> {
        let jobs = std::mem::take(&mut work.to_sync);
        let name = work.planned.destination_display_name.clone();
        let destination = work.destination.clone();
        let epoch = work.epoch;
        for chunk in jobs.chunks(METADATA_BATCH) {
            let uids: Vec<SourceUid> = chunk.iter().filter_map(|job| SourceUid::new(job.uid).ok()).collect();
            let described = match self
                .link
                .read(async |session: &mut C::Session| session.fetch_metadata(&uids).await)
                .await
            {
                Ok(described) => described,
                Err(ReadFailure::Operation(error)) => {
                    self.warnings.push(format!(
                        "The flags in \"{name}\" could not be read, so none were updated there: {error}."
                    ));
                    return Ok(());
                }
                Err(failure) => return Err(halt_from(failure, "The flags at the destination could not be read")),
            };
            let current: HashMap<u32, Flags> = described
                .into_iter()
                .map(|metadata| (metadata.uid.get(), metadata.flags))
                .collect();
            for job in chunk {
                self.observer.at_boundary();
                if self.stop.requested() != StopRequest::None {
                    return Err(Halt::Stopped);
                }
                // Not shown by the server: it went in the last moments.
                let (Some(now), Ok(uid)) = (current.get(&job.uid), SourceUid::new(job.uid)) else {
                    continue;
                };
                let untouched = job.baseline.as_ref().is_some_and(|baseline| same_flags(now, baseline));
                if !untouched {
                    work.counts.flags_changed_elsewhere += 1;
                    continue;
                }
                let (add, remove) = flag_changes(now, &job.wanted);
                let shown = if add.is_empty() && remove.is_empty() {
                    // Already as wanted (a server that could not keep a
                    // keyword, for one): only the record is brought up
                    // to date.
                    now.clone()
                } else {
                    let changed = self
                        .link
                        .read(async |session: &mut C::Session| {
                            session.set_flags(&destination, epoch, uid, &add, &remove).await
                        })
                        .await;
                    match changed {
                        Ok(FlagOutcome::Set { now }) => {
                            work.counts.flags_updated += 1;
                            now
                        }
                        Ok(FlagOutcome::MessageGone) => continue,
                        Ok(FlagOutcome::Refused { text }) => {
                            work.counts.flags_refused += 1;
                            self.warnings.push(format!(
                                "The destination refused to change flags in \"{name}\", so the flag sync of that \
                                 folder stopped there. The server said: {text}"
                            ));
                            return Ok(());
                        }
                        Ok(FlagOutcome::FolderReplaced) => {
                            self.warnings.push(format!(
                                "The folder \"{name}\" was replaced while the restore was running, so no flags \
                                 were updated there."
                            ));
                            return Ok(());
                        }
                        Err(failure @ (ReadFailure::Stopped | ReadFailure::Fatal(_))) => {
                            return Err(halt_from(failure, "The flags at the destination could not be changed"));
                        }
                        Err(failure) => {
                            // This folder's flags cannot be changed. The
                            // mail is where it should be, so the folder
                            // has not failed; its flag sync ends here.
                            let why = match halt_from(failure, "Flags could not be changed") {
                                Halt::Folder(why) => why,
                                _ => String::new(),
                            };
                            work.counts.flags_refused += 1;
                            self.warnings
                                .push(format!("The flag sync of \"{name}\" stopped part way. {why}"));
                            return Ok(());
                        }
                    }
                };
                if !same_flags(&shown, &job.wanted) {
                    work.counts.flags_not_kept += 1;
                }
                let source = ArchivedOccurrence {
                    folder: work.source_wire.clone(),
                    uid_validity: work.planned.source_uid_validity,
                    local_uid: job.local_uid,
                };
                self.transfers
                    .flags_synced(
                        &self.relationship,
                        &source,
                        work.destination.as_bytes(),
                        &job.wanted.to_text(),
                        &without_recent(&shown).to_text(),
                    )
                    .map_err(|error| Halt::Fatal(storage_failure(&error)))?;
            }
        }
        Ok(())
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
                        let earlier = known
                            .get(&(work.planned.source_uid_validity, message.local_uid.get()))
                            .filter(|earlier| earlier.epoch == work.epoch.get() && work.present.contains(&earlier.uid));
                        match earlier {
                            Some(earlier) => self.seen_before(work, message, earlier).await?,
                            // MT-7: a mapped message that has gone from
                            // the destination is copied again.
                            None => self.restore_message(work, message).await?,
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
            uncertain: HashMap::new(),
            earlier_not_kept: HashSet::new(),
            to_sync: Vec::new(),
        };
        // What earlier runs left on record about this pair of folders.
        // Not being able to read it is no reason to stop: it only decides
        // how a find is worded in the report.
        if let Ok(uncertain) = self.transfers.unknown_outcomes(
            self.relationship.destination_account,
            &work.source_wire,
            work.destination.as_bytes(),
            epoch.get(),
        ) {
            work.uncertain = uncertain;
        }
        if let Ok(not_kept) = self.transfers.metadata_not_kept(self.job_id, &work.source_wire) {
            work.earlier_not_kept = not_kept;
        }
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
        if outcome.is_ok() && !work.to_sync.is_empty() {
            outcome = self.sync_flags(&mut work).await;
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
        job_text: job_id.to_string(),
        continued: false,
        resent: 0,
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
    let mut commands = run.link.commands();
    if plan.policies.sync_flags {
        // A run that was asked to sync flags may open a folder for
        // writing and change flags (the driver lets through nothing but
        // "add or remove by UID, never \\Deleted"). Any other run that
        // sent either has broken the rule.
        commands.violations.retain(|verb| !crate::imap::is_flag_sync_verb(verb));
        commands.read_only = commands.violations.is_empty();
    }
    if fatal.is_none() && stopped.is_none() && run.totals.unresolved > 0 {
        // JB-3: an uncertain message keeps the job with the person.
        fatal = Some(RunFailure {
            class: FailureClass::Protocol,
            code: "unresolved_messages".to_owned(),
            message: format!(
                "{} message(s) may or may not have reached the destination; MailSave could not tell. They are \
                 listed as unresolved.",
                run.totals.unresolved
            ),
            remedy: "Continue the job, or run the restore again. Either looks for each of them at the \
                     destination by its content first and adds nothing twice."
                .to_owned(),
        });
    }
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
            // "Completed" without a qualifier is for a run with nothing
            // to add in small print: an adopted message has no certain
            // origin (AP-2), and a refused flag change was not made.
            let nothing_to_note = totals.adopted == 0 && totals.flags_refused == 0;
            if verification.fully_verified && !folder_failed && nothing_to_note {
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
    if totals.adopted > 0 {
        run.warnings.push(format!(
            "{} message(s) were found at the destination after an upload whose answer never arrived. MailSave \
             took them as that upload and did not send them again. Because it never heard the server say so, it \
             treats them like mail that was already there: their flags are not synced later.",
            totals.adopted
        ));
    }
    if run.resent > 0 {
        run.warnings.push(format!(
            "{} message(s) were sent a second time: the answer to the first upload never arrived, MailSave \
             looked, and the destination did not have them.",
            run.resent
        ));
    }
    if totals.flags_changed_elsewhere > 0 {
        run.warnings.push(format!(
            "{} message(s) have other flags in the archive now, but their flags were also changed at the \
             destination since MailSave added them. They were left as they are there.",
            totals.flags_changed_elsewhere
        ));
    }
    if totals.flags_not_kept > 0 {
        run.warnings.push(format!(
            "{} message(s) did not keep all the flags MailSave set; the destination cannot store some of them.",
            totals.flags_not_kept
        ));
    }
    if run.continued {
        run.warnings.push(
            "This job was continued after a stop. The counts cover the whole job, not only the last part.".to_owned(),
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
