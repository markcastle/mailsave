//! The writing side of a mailbox, as a trait.
//!
//! [`MailboxWriter`] is what restore and migration use to put mail into a
//! destination account. It extends [`MailboxReader`], because writing
//! safely needs reading: what is already there is looked at before
//! anything is added, and what was added is fetched back to check it.
//!
//! The trait has two operations that add to a mailbox:
//!
//! - [`MailboxWriter::create_folder`] makes a folder that is missing.
//! - [`MailboxWriter::append`] adds one message to a folder.
//!
//! and one that changes something that is there, for flag sync on a rerun
//! (specification 9.6):
//!
//! - [`MailboxWriter::set_flags`] adds and removes named flags on one
//!   message. The caller may only use it on a message MailSave itself
//!   added (FS-1, FS-3); the implementation makes sure that `\Deleted` is
//!   never among the flags and that the flag list is never replaced
//!   wholesale.
//!
//! There is no operation that deletes, expunges or moves, so code holding
//! a `MailboxWriter` cannot remove mail at the destination even by
//! mistake (specification IM-11).
//!
//! # What an `APPEND` can tell the caller
//!
//! Adding a message is the one step of a transfer that cannot simply be
//! repeated: if the answer is lost, repeating it might add the message
//! twice (specification 9.5). So the result is sorted into three cases the
//! caller must treat differently:
//!
//! | Result | Meaning | What the caller may do |
//! |---|---|---|
//! | `Ok(AppendOutcome::Stored { .. })` | The server said OK. | Record it, then verify. |
//! | `Ok(AppendOutcome::Refused { .. })` | The server said NO or BAD. The message was not added. | Report it. Retry only what is known to be temporary. |
//! | `Err(error)` with [`outcome_unknown`]`(&error)` | The connection failed after the command was started. The message may or may not be there. | Never repeat it blindly: compare the folder before and after. |
//!
//! An `Err` for which [`outcome_unknown`] is false means nothing was sent.

use std::future::Future;

use crate::archive::{Flags, FolderWireName};
use crate::clock::Timestamp;
use crate::ids::{SourceEpoch, SourceUid};

use super::error::ImapError;
use super::reader::MailboxReader;

/// A message to add to a destination folder.
#[derive(Debug, Clone, Copy)]
pub struct NewMessage<'a> {
    /// The message, byte for byte. It is sent exactly as given (IM-9).
    pub bytes: &'a [u8],
    /// The flags and keywords to set on it. The caller decides which of
    /// the source's flags belong here (IM-10); `\Recent` is refused,
    /// because only a server can set it.
    pub flags: &'a Flags,
    /// The internal date to give it, or `None` to let the server use the
    /// time of the upload.
    pub internal_date: Option<Timestamp>,
}

/// Where the server put an appended message, when it said so
/// (`APPENDUID`, RFC 4315).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssignedUid {
    /// The destination folder's UIDVALIDITY.
    pub epoch: SourceEpoch,
    /// The new message's UID under it.
    pub uid: SourceUid,
}

/// Why a server refused to take a message, as far as it said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppendRefusal {
    /// The mailbox is full (`OVERQUOTA`, or the text says so).
    OverQuota,
    /// The message is larger than the server accepts (`TOOBIG`, or the
    /// text says so).
    TooLarge,
    /// The account may not write to this folder (`NOPERM`).
    NoPermission,
    /// The folder does not exist (`TRYCREATE`).
    FolderMissing,
    /// The message contains NUL bytes and the server has no way to
    /// receive them (it does not advertise `BINARY`). Nothing was sent.
    NulBytes,
    /// Anything else. The server's text is the explanation.
    Other,
}

impl AppendRefusal {
    /// A stable identifier for reports.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::OverQuota => "over_quota",
            Self::TooLarge => "too_large",
            Self::NoPermission => "no_permission",
            Self::FolderMissing => "folder_missing",
            Self::NulBytes => "nul_bytes",
            Self::Other => "refused",
        }
    }
}

/// How a completed `APPEND` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppendOutcome {
    /// The server accepted the message.
    Stored {
        /// Where it put the message, if it said. `None` on a server
        /// without `UIDPLUS`, and when the answer's `APPENDUID` was broken
        /// or zero: a UID is never guessed.
        assigned: Option<AssignedUid>,
    },
    /// The server refused. The message was not added.
    Refused {
        /// Why, as far as the server said.
        reason: AppendRefusal,
        /// The server's own words, shortened.
        text: String,
    },
}

/// How a `CREATE` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateOutcome {
    /// The folder was made.
    Created,
    /// The server refused. Either the folder already exists or it cannot
    /// be made here; the caller finds out which by listing or opening it.
    Refused {
        /// The server's own words, shortened.
        text: String,
    },
}

/// How a flag change ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagOutcome {
    /// The server accepted the change.
    Set {
        /// The flags the message has now, as the server shows them. A
        /// server that cannot keep a keyword shows it missing here.
        now: Flags,
    },
    /// The server refused. Nothing was changed, as far as it said.
    Refused {
        /// The server's own words, shortened.
        text: String,
    },
    /// The folder is not the one the caller knows: its UIDVALIDITY is
    /// different, so the UID means another message now. Nothing was sent
    /// for the message.
    FolderReplaced,
    /// The server accepted the change but shows no message under that
    /// UID: it was removed in the meantime.
    MessageGone,
}

/// Read access plus the writing operations on one account's mailbox.
///
/// # Guarantees an implementation must keep
///
/// - It never deletes, expunges or moves a message, and changes flags
///   only through [`MailboxWriter::set_flags`], never `\Deleted` (IM-11,
///   FS-3).
/// - Message bytes go out exactly as given (IM-9).
/// - One `append` call sends at most one `APPEND` (AP-1). Repeating is the
///   caller's decision.
pub trait MailboxWriter: MailboxReader {
    /// Makes a folder (`CREATE`).
    ///
    /// # Errors
    ///
    /// [`ImapError::InvalidParameter`] if the name cannot be sent, and the
    /// session-level errors. A refusal by the server is not an error: it
    /// is [`CreateOutcome::Refused`].
    fn create_folder(
        &mut self,
        folder: &FolderWireName,
    ) -> impl Future<Output = Result<CreateOutcome, ImapError>> + Send;

    /// Adds one message to a folder (`APPEND`), with its flags and
    /// internal date.
    ///
    /// # Errors
    ///
    /// [`ImapError::InvalidParameter`] if the folder name, a flag or the
    /// date cannot be sent (nothing is sent), and the session-level
    /// errors. For those, [`outcome_unknown`] says whether the message may
    /// have been added all the same.
    fn append(
        &mut self,
        folder: &FolderWireName,
        message: &NewMessage<'_>,
    ) -> impl Future<Output = Result<AppendOutcome, ImapError>> + Send;

    /// Adds the flags in `add` to, and removes the flags in `remove`
    /// from, the message `uid` of `folder` (`SELECT`, then `UID STORE
    /// +FLAGS.SILENT` and `-FLAGS.SILENT`), and reads the result back.
    ///
    /// `epoch` is the folder's UIDVALIDITY the caller knows the UID
    /// under. If the folder has another one now, nothing is changed and
    /// the result is [`FlagOutcome::FolderReplaced`].
    ///
    /// Repeating the call is harmless: adding a flag that is set and
    /// removing one that is not change nothing.
    ///
    /// # Errors
    ///
    /// [`ImapError::InvalidParameter`] if a flag cannot be sent or is
    /// `\Deleted` or `\Recent` (nothing is sent),
    /// [`ImapError::FolderUnavailable`] if the folder cannot be opened for
    /// writing, and the session-level errors.
    fn set_flags(
        &mut self,
        folder: &FolderWireName,
        epoch: SourceEpoch,
        uid: SourceUid,
        add: &Flags,
        remove: &Flags,
    ) -> impl Future<Output = Result<FlagOutcome, ImapError>> + Send;
}

/// True if, after this error from [`MailboxWriter::append`], the message
/// may have been added although no answer arrived (specification 9.5,
/// step 5).
///
/// That is the case when the connection failed or went silent once the
/// command was on its way. Every other error is raised before anything is
/// sent.
#[must_use]
pub fn outcome_unknown(error: &ImapError) -> bool {
    matches!(
        error,
        ImapError::Io { .. }
            | ImapError::ConnectionClosed { .. }
            | ImapError::ServerBye { .. }
            | ImapError::Timeout { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::TimeoutKind;

    #[test]
    fn only_a_failed_connection_leaves_an_append_in_doubt() {
        let unknown = [
            ImapError::ConnectionClosed { during: "APPEND" },
            ImapError::ServerBye {
                during: "APPEND",
                text: "bye".into(),
            },
            ImapError::Timeout {
                during: "APPEND",
                seconds: 120,
                kind: TimeoutKind::Idle,
            },
            ImapError::Io {
                during: "APPEND",
                source: std::io::Error::other("reset"),
            },
        ];
        assert!(unknown.iter().all(outcome_unknown));
        let not_sent = [
            ImapError::SessionUnusable,
            ImapError::ForbiddenOnDestination { verb: "STORE" },
            ImapError::InvalidParameter {
                what: "flag",
                reason: "it is not one",
            },
        ];
        assert!(!not_sent.iter().any(outcome_unknown));
    }

    #[test]
    fn refusals_have_distinct_stable_codes() {
        let all = [
            AppendRefusal::OverQuota,
            AppendRefusal::TooLarge,
            AppendRefusal::NoPermission,
            AppendRefusal::FolderMissing,
            AppendRefusal::NulBytes,
            AppendRefusal::Other,
        ];
        let codes: std::collections::BTreeSet<&str> = all.iter().map(|refusal| refusal.code()).collect();
        assert_eq!(codes.len(), all.len());
    }
}
