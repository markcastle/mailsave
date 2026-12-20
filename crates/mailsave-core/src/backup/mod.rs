//! Backup: copying an IMAP account into a `mailarc` archive.
//!
//! This is the first place MailSave copies real mail, so the module is
//! written around four promises: the source is only ever read; a message
//! is stored exactly as fetched or not at all; a failure is reported and
//! never hidden; and stopping at any moment, by any means, leaves an
//! archive that opens, verifies and continues.
//!
//! # How a backup run flows
//!
//! ```text
//!  plan_backup                          run_backup
//!  -----------                          ----------
//!  sign in, LIST                        check the plan is still fresh (PL-4)
//!  for each selected folder:            archive: begin_run
//!    EXAMINE                            for each planned folder:
//!    list UIDs                            EXAMINE (same UIDVALIDITY as planned?)
//!    ask the archive what it has          archive: ensure_folder, begin_folder_scan
//!    sum announced sizes of the rest      list UIDs; ask the archive which it has
//!  free disk space, warnings              known ones: fetch flags, update if changed
//!  -> BackupPlan (nothing written)        new ones in the plan: BODY.PEEK[] one at a time
//!                                           archive: put_object, then record_occurrence
//!                                         archive: finish_folder_scan (Completed only if
//!                                                  the whole folder was listed)
//!                                       LOGOUT; archive: finish_run
//!                                       read back and hash what this run stored
//!                                       -> BackupReport
//! ```
//!
//! # What is durable when
//!
//! | Moment | On disk |
//! |---|---|
//! | `put_object` returned | The message bytes, synced, under their hash. The index does not know them yet. |
//! | `record_occurrence` returned | The index row and the journal line, in one committed transaction. The message is backed up. |
//! | `finish_folder_scan` returned | The folder's coverage for this run; absences are marked only by a completed scan. |
//! | `finish_run` returned | The run's status and whether its inventory was complete. |
//!
//! The engine never counts a message as stored before `record_occurrence`
//! has returned, and never tells its observer about a finished folder
//! before the archive has committed it (DB-1). A process killed between
//! any two of these steps leaves an archive that the next run completes:
//! an object without an index row is found and adopted, a message with an
//! index row is not fetched again, and a run that never finished is marked
//! interrupted when the archive is next opened for writing.
//!
//! # A safe boundary
//!
//! A pause or cancel takes effect between two messages (or two folders).
//! At that point nothing is half written. See [`engine`] for the details
//! and [`control`] for the three strengths of a stop request.
//!
//! # Incremental by construction
//!
//! The engine never keeps a "last UID fetched". For every folder it lists
//! the server's UIDs and asks the archive which of them it holds under the
//! folder's current UIDVALIDITY (RR-1). The difference is what is fetched.
//! That is why a rerun, a resume after a pause and a recovery after a
//! crash are all the same code path.
//!
//! # Where sync meets async
//!
//! Network reads are async; the archive (SQLite, `fsync`) is synchronous.
//! The archive lives on its own thread ([`archive_thread`]) and the engine
//! awaits each call. One message is in flight at a time, so a slow disk
//! slows the network side down instead of filling memory (RL-2, RL-4).
//!
//! # Memory
//!
//! Per folder the engine holds the list of UIDs (four bytes each) and one
//! batch of metadata (default 100 messages, RL-3). Per message it holds
//! the message once, after the IMAP library held it about twice while
//! receiving it; [`plan::BackupLimits::effective_max_message_bytes`] keeps
//! that inside the in-flight budget.
//!
//! # Module map
//!
//! | Module | Job |
//! |---|---|
//! | [`plan`] | The plan and its limits, as data. |
//! | [`planner`] | Making a plan: the dry run. |
//! | [`engine`] | Running a plan. Start here to follow a run. |
//! | `link` | One session at a time; reconnect, retry, throttle, keepalive. |
//! | [`source`] | How sessions are opened; the real connector. |
//! | [`archive_thread`] | The archive on its own thread. |
//! | [`retry`] | Failure classes, retry policy, pace, time. |
//! | [`control`] | Stop requests. |
//! | [`progress`] | Progress snapshots, coalescing, throughput. |
//! | [`report`] | The job report as JSON and CSV. |
//! | [`service`] | The use case: a job from request to report, with the application lock and the queue. |
//! | [`inspect`] | Summaries of an archive for `mailsave archives`. |
//! | [`hooks`] | Test-only stopping points. |
//! | [`uids`], [`hint`] | Small helpers. |
//!
//! Out of scope here, on purpose: restore, migration, anything that writes
//! to a mail server.

pub mod archive_thread;
pub mod control;
pub mod engine;
pub mod hint;
pub mod hooks;
pub mod inspect;
pub(crate) mod link;
pub mod plan;
pub mod planner;
pub mod progress;
pub mod report;
pub mod retry;
pub mod service;
pub mod source;
pub mod uids;

pub use archive_thread::{ArchiveThread, ArchiveThreadGone};
pub use control::{StopRequest, StopSignal};
pub use engine::{
    BackupError, BackupOptions, NoObserver, RunDone, RunEnd, RunObserver, RunParts, RunPhase, run_backup,
    same_flags_ignoring_recent,
};
pub use link::RunFailure;
pub use plan::{
    AccountSnapshot, BackupLimits, BackupPlan, FolderSelection, PlanEstimate, PlanFolderSummary, PlanStale,
    PlanSummary, PlanWarning, PlannedFolder, SecurityUsed, SkippedFolder,
};
pub use planner::{PlanRequest, Planned, free_disk_bytes, plan_backup};
pub use progress::{
    BackupProgress, ChannelSink, Coalescer, MessageCounts, NoProgress, PROGRESS_INTERVAL, ProgressSink, Throughput,
};
pub use report::{BackupReport, FolderCounts, FolderReport, MessageNote, VerificationReport};
pub use retry::{FailureClass, Pace, RetryPolicy, SystemTime, TimeSource};
pub use service::{
    BackupOutcome, BackupRequest, BackupService, JobDetail, JobEvents, KnownArchive, NoEvents, Runtime, ServiceError,
    StopAnswer,
};
pub use source::{
    AccountConnector, ConnectProblem, DestinationAccountConnector, SourceConnection, SourceConnector, SourceSession,
};
pub use uids::UidSet;
