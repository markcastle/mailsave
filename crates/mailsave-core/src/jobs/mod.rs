//! Jobs: the record of each backup that was asked for, and what became of it.
//!
//! A job is one request to do work ("back up this account into that
//! archive"). Its record lives in the application database, so it outlives
//! the program that ran it: after a crash the job is still there, marked as
//! interrupted, and the person decides whether to continue it (J-4).
//!
//! # What lives here and what lives in the archive
//!
//! The job record holds the plan, the state, per-folder outcomes and the
//! final report. It does **not** hold per-message state. For a backup the
//! archive already records every stored message in the same transaction
//! that stores it, and the archive is the authority (DB-3): a job that
//! resumes asks the archive what it has and fetches the rest. A second,
//! separate list of message states could only disagree with it. ADR 0005
//! has the reasoning. Restore and migration will need per-message rows
//! (an `APPEND` has an outcome the archive cannot know); those tables
//! arrive with them.
//!
//! # Parts
//!
//! | File | Job |
//! |---|---|
//! | `state` | [`JobState`] and the allowed moves between states. |
//! | this file | The record types. |
//! | [`crate::persistence::JobStore`] | Reading and writing them, with every state change checked. |
//!
//! # One job at a time
//!
//! Only the process that holds the application lock
//! ([`crate::persistence::AppLock`]) runs jobs (J-1, DB-4, CLI-3). A job
//! started while another runs is `queued` and waits its turn. Whoever takes
//! the lock first calls [`crate::persistence::JobStore::mark_interrupted`]:
//! holding the lock proves that no job is really running, so anything still
//! marked as active was cut short (DB-2).

mod state;

pub use state::JobState;

use crate::clock::Timestamp;
use crate::ids::{AccountId, JobId};
use crate::persistence::PersistenceError;

/// What kind of work a job does. Backup is the only kind so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobKind {
    /// A mail account into an archive.
    Backup,
}

impl JobKind {
    /// The identifier stored in the database.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Backup => "backup",
        }
    }

    /// Parses the identifier produced by [`JobKind::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        (text == "backup").then_some(Self::Backup)
    }
}

/// What a person, possibly in another program, asked a running job to do.
/// The job's runner reads it at its next safe boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestedAction {
    /// Pause at the next safe boundary.
    Pause,
    /// Stop for good at the next safe boundary.
    Cancel,
}

impl RequestedAction {
    /// The identifier stored in the database.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Cancel => "cancel",
        }
    }

    /// Parses the identifier produced by [`RequestedAction::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pause" => Some(Self::Pause),
            "cancel" => Some(Self::Cancel),
            _ => None,
        }
    }
}

/// What a caller supplies to create a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJob {
    /// The kind of work.
    pub kind: JobKind,
    /// The account the job reads from.
    pub account_id: AccountId,
    /// The account's display name when the job was created, so the job
    /// list still makes sense after the account is renamed or removed.
    pub account_name: String,
    /// The archive directory the job writes to.
    pub archive_path: String,
}

/// A job as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    /// The job's ID.
    pub id: JobId,
    /// The kind of work.
    pub kind: JobKind,
    /// Where the job stands.
    pub state: JobState,
    /// The account the job reads from.
    pub account_id: AccountId,
    /// The account's display name when the job was created.
    pub account_name: String,
    /// The archive directory the job writes to.
    pub archive_path: String,
    /// The job's place in the queue while it is queued; lower runs first.
    pub queue_position: Option<u64>,
    /// A pause or cancel that was asked for and not yet acted on.
    pub requested: Option<RequestedAction>,
    /// When the job was created.
    pub created_at: Timestamp,
    /// When anything about it last changed.
    pub updated_at: Timestamp,
    /// When it first started running.
    pub started_at: Option<Timestamp>,
    /// When it reached a final state.
    pub finished_at: Option<Timestamp>,
    /// A stable code for why it failed or needs attention.
    pub error_code: Option<String>,
    /// The same in words, with what the person can do.
    pub error_message: Option<String>,
}

/// The message counts of one folder of a job. All real counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobFolderCounts {
    /// Messages the server listed.
    pub discovered: u64,
    /// New messages stored.
    pub stored: u64,
    /// Messages the archive already had.
    pub already_present: u64,
    /// Messages matched by content after the server renumbered the folder.
    pub rebound: u64,
    /// Archived messages whose flags were updated.
    pub flags_updated: u64,
    /// Planned messages that were gone when asked for.
    pub vanished: u64,
    /// Messages that could not be fetched or stored.
    pub failed: u64,
    /// Messages left for the next run.
    pub skipped: u64,
    /// Bytes of the new messages stored.
    pub bytes_stored: u64,
}

/// One folder of a job, as stored when the folder was finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFolderRecord {
    /// The job.
    pub job_id: JobId,
    /// The folder's position in the plan, from 0.
    pub ordinal: u32,
    /// The folder's exact name on the server.
    pub wire_name: Vec<u8>,
    /// The folder's name for people.
    pub display_name: String,
    /// How the folder ended: a stable word such as `completed`, `failed`,
    /// `stopped`, `skipped` or `not_reached`.
    pub state: String,
    /// The source's UIDVALIDITY when the folder was read.
    pub source_epoch: Option<u32>,
    /// The folder's counts.
    pub counts: JobFolderCounts,
    /// Why it failed or was skipped.
    pub error: Option<String>,
}

/// Why a job operation was refused.
#[derive(Debug, thiserror::Error)]
pub enum JobError {
    /// The application database failed.
    #[error(transparent)]
    Storage(#[from] PersistenceError),
    /// No job has this ID.
    #[error("there is no job {reference}. Run `mailsave jobs list` to see the jobs")]
    NotFound {
        /// What was asked for.
        reference: String,
    },
    /// More than one job's ID starts with the text given.
    #[error("more than one job's ID starts with {reference}. Give more of the ID")]
    Ambiguous {
        /// What was asked for.
        reference: String,
    },
    /// The move is not one the state machine allows.
    #[error("job {id} is {from} and cannot become {to}")]
    InvalidTransition {
        /// The job.
        id: JobId,
        /// The state it is in.
        from: JobState,
        /// The state that was asked for.
        to: JobState,
    },
    /// A stored job cannot be read back. It is reported, never repaired.
    #[error("the stored job {id} cannot be read: {reason}. It was not changed")]
    Corrupt {
        /// The job's ID as stored.
        id: String,
        /// What is wrong with it.
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_round_trip() {
        assert_eq!(JobKind::parse(JobKind::Backup.as_str()), Some(JobKind::Backup));
        assert_eq!(JobKind::parse("restore"), None);
        for action in [RequestedAction::Pause, RequestedAction::Cancel] {
            assert_eq!(RequestedAction::parse(action.as_str()), Some(action));
        }
        assert_eq!(RequestedAction::parse("stop"), None);
    }
}
