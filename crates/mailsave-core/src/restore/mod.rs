//! Restore: putting archived mail back onto a mail server.
//!
//! A restore reads an archive and writes to a destination account. The
//! source server is not needed and is never contacted: an archive copied
//! to another machine restores there (journey 4.3, acceptance test A03).
//! A migration "via archive" is a backup followed by a restore of the
//! same archive (journey 4.4); [`migration`] holds the checks that sit
//! between the two. A *direct* migration keeps no archive: [`direct`]
//! runs the same two jobs through a bounded spool.
//!
//! # The way through
//!
//! ```text
//!   archive (read-only)          destination account
//!          |                            |
//!          +-----> planner <------------+   lists folders, reads STATUS; sends no CREATE or APPEND
//!                     |
//!                  RestorePlan              mapping, counts, conflicts, policies (what --dry-run prints)
//!                     |
//!                  engine                   per folder: CREATE if missing, EXAMINE, inventory;
//!                     |                     per message: already there? -> match; else intent, APPEND, verify
//!                     |
//!   transfer tables <-+-> RestoreReport     what was written and at which verification level
//! ```
//!
//! | Module | Job |
//! |---|---|
//! | [`mapping`] | Which destination folder each archived folder goes to, and what needs a decision. Pure logic. |
//! | [`plan`] | The plan document. |
//! | [`planner`] | Makes a plan: reads the archive, looks at the destination, changes nothing. |
//! | [`matching`] | Picks destination messages worth comparing with an archived one. Pure logic. |
//! | [`signature`] | Equivalence signature v1, for servers that rewrite messages. |
//! | [`engine`] | Runs a plan: safe `APPEND`, matching, verification levels. |
//! | [`report`] | The report of a run, as JSON and CSV. |
//! | [`service`] | The use case: a restore job from request to report. Start here. |
//! | [`migration`] | The checks between the backup and the restore of a migration. |
//! | [`direct`] | Direct migration: the same two jobs a spoolful at a time, with no archive kept. |
//!
//! # What this module never does
//!
//! - It never deletes or expunges anything at the destination, and never
//!   marks anything there as deleted. The destination session refuses
//!   every command but reading, `CREATE`, `APPEND` and, for flag sync,
//!   `SELECT` and a `UID STORE` that adds or removes flags other than
//!   `\Deleted`. A run checks its own command record, and a run that was
//!   not asked to sync flags counts a `STORE` as a broken rule.
//! - It never changes a message it did not add. A message found at the
//!   destination is recorded as matched and left alone, by flag sync too.
//! - It never sends an `APPEND` twice on a guess. See [`engine`].
//! - It never says "verified" without the level that was reached.
//!
//! # Stops, reruns and flag sync (milestone M4)
//!
//! - **An upload whose answer is lost** is settled in the same run: the
//!   engine reconnects, looks at what arrived in the folder since the
//!   intent was written, and adopts the message, sends it once more
//!   because it is certainly not there, or leaves it for a person
//!   (specification 9.5 step 5).
//! - **A job that stopped** (pause, cancel request, crash, lost network)
//!   is continued in place by [`RestoreService::resume`], from the
//!   database alone. Starting a new restore does the same looking and is
//!   equally safe.
//! - **A rerun** adds only what is new, copies again what was removed at
//!   the destination, and, when asked, makes the flags of the messages
//!   MailSave itself added follow the archive's ([`RestorePolicies`],
//!   `sync_flags`; specification 9.6).

pub mod direct;
pub mod engine;
pub mod mapping;
pub mod matching;
pub mod migration;
pub mod plan;
pub mod planner;
pub mod report;
pub mod service;
pub mod signature;

pub use direct::{
    DEFAULT_SPOOL_BYTES, DirectEnd, DirectError, DirectEvents, DirectOutcome, DirectParts, DirectRequest,
    DirectServices, DirectStep, FetchTotals, SpoolSizeReport, migrate_direct, remove_spool, spool_path,
};
pub use engine::{
    NoRestoreObserver, RestoreDone, RestoreObserver, RestoreOptions, RestoreParts, RestoreProgress, flags_to_send,
    run_restore,
};
pub use mapping::{
    ConflictKind, DestinationFolder, DestinationLayout, ExplicitMap, FolderMapping, MappedBy, MappingConflict,
    MappingOutcome, MappingRules, SourceFolder, map_folders,
};
pub use plan::{
    ArchivedSource, PlannedRestoreFolder, RESTORE_PLAN_VERSION, RestoreEstimate, RestorePlan, RestorePlanStale,
    RestorePolicies, RestoreWarning, UnselectedFolder,
};
pub use planner::{PlanParts, PlannedRestore, RestoreError, RestoreRequest, choose_archived_account, plan_restore};
pub use report::{
    DestinationCommands, RESTORE_REPORT_VERSION, RestoreCounts, RestoreFolderReport, RestoreNote, RestoreReport,
    RestoreVerification,
};
pub use service::{NoRestoreEvents, RestoreEvents, RestoreJobRequest, RestoreOutcome, RestoreService};
pub use signature::{SIGNATURE_VERSION, Signature};
