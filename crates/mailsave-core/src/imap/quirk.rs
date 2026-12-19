//! A record of the odd things a server did that MailSave worked around.
//!
//! "Tolerant reader" must not mean "silent reader". Whenever the adapter
//! accepts something a strict client would refuse, substitutes a value, or
//! skips a response it could not use, it adds a [`Quirk`] to the session's
//! log. The transfer engine drains the log with
//! [`MailboxReader::take_quirks`] and puts the entries in the job report, so
//! the person can see that a wrong size was corrected or a message was
//! skipped (specification LG-2, LG-4, LG-5, IM-13).
//!
//! Quirks never contain message content or credentials. Text taken from the
//! wire is an excerpt made by the transcript scrubber: one line, literals
//! and message strings removed, bounded in length.
//!
//! [`MailboxReader::take_quirks`]: crate::imap::MailboxReader::take_quirks

use crate::ids::SourceUid;
use crate::imap::date::ServerDate;

/// The most quirks one session keeps between two calls to
/// [`take_quirks`](crate::imap::MailboxReader::take_quirks). Further ones
/// are counted, not stored, so a server that misbehaves on every line cannot
/// use up memory.
pub const MAX_QUIRKS: usize = 1000;

/// One thing a server did that needed tolerance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quirk {
    /// The server sent a response that is not valid IMAP and that nothing
    /// was waiting for. It was ignored.
    UnrecognisedResponse {
        /// The command that was running.
        during: &'static str,
        /// The start of the response, scrubbed.
        excerpt: String,
    },
    /// The line that completes a command was not valid IMAP, but it began
    /// with the command's tag, so the command was treated as finished with
    /// the status word found on the line.
    CompletionRecovered {
        /// The command that was running.
        during: &'static str,
        /// The line, scrubbed.
        excerpt: String,
    },
    /// A response was larger than the configured limit. Its content was
    /// discarded without being stored.
    OversizedResponse {
        /// The command that was running.
        during: &'static str,
        /// The limit, in bytes.
        limit_bytes: u64,
        /// The start of the response, scrubbed.
        excerpt: String,
    },
    /// A FETCH response broke the grammar, and the tolerant parser recovered
    /// its fields. The message bytes, if any, are exact.
    FetchRecovered {
        /// The UID in the response, if it had one.
        uid: Option<u32>,
        /// The start of the response, scrubbed.
        excerpt: String,
    },
    /// A FETCH response could not be used at all. The message it described
    /// is missing from the result of the command that was running.
    FetchUnreadable {
        /// The start of the response, scrubbed.
        excerpt: String,
    },
    /// A FETCH response for a single requested message carried no UID. It
    /// was accepted because only one message had been asked for.
    FetchWithoutUid {
        /// The UID that had been asked for.
        requested: SourceUid,
    },
    /// The server's internal date for a message was `NIL` or not a date. The
    /// caller falls back to the `Date` header or the fetch time (LG-5).
    InternalDateUnusable {
        /// The message.
        uid: SourceUid,
        /// What the server sent: [`ServerDate::Nil`] or
        /// [`ServerDate::Invalid`].
        reported: ServerDate,
    },
    /// `RFC822.SIZE` did not match the number of bytes fetched. The fetched
    /// bytes are authoritative (LG-4).
    SizeMismatch {
        /// The message.
        uid: SourceUid,
        /// The size the server announced.
        announced: u64,
        /// The number of bytes it then sent.
        actual: u64,
    },
    /// Some flags of a message could not be kept because they are not
    /// representable (for example not text, or over-long).
    FlagsDropped {
        /// The message.
        uid: SourceUid,
        /// How many flags were dropped.
        count: usize,
    },
    /// A LIST response broke the grammar, typically a folder name in a raw
    /// 8-bit encoding, and the tolerant parser recovered it (LG-6).
    FolderLineRecovered {
        /// The response, scrubbed.
        excerpt: String,
    },
    /// A LIST response could not be used. The folder it described is missing
    /// from the listing.
    FolderLineUnreadable {
        /// The response, scrubbed.
        excerpt: String,
    },
    /// A folder was listed with a name or attributes that cannot be
    /// represented (an empty or over-long name). It is missing from the
    /// listing.
    FolderSkipped {
        /// The response or name, scrubbed.
        excerpt: String,
    },
    /// The server reported a UIDVALIDITY or UIDNEXT that the standard does
    /// not allow (zero). The value was kept as sent.
    MailboxNumberRecovered {
        /// `UIDVALIDITY` or `UIDNEXT`.
        name: &'static str,
        /// The value as sent.
        value: u32,
    },
    /// The server did not answer `CAPABILITY` usefully. The last known
    /// capabilities stay in force.
    CapabilityUnavailable {
        /// What the server said, shortened.
        text: String,
    },
    /// The server greeted with `PREAUTH`: the connection was already signed
    /// in, so no credentials were sent.
    PreAuthenticated,
    /// The server advertises `NAMESPACE` but refused the command or sent no
    /// usable answer. Every folder is treated as personal, as on a server
    /// without the extension (LG-1).
    NamespaceUnavailable,
}

impl Quirk {
    /// A stable, short name for this kind of quirk, without its details.
    /// Reports count quirks by it.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UnrecognisedResponse { .. } => "unrecognised_response",
            Self::CompletionRecovered { .. } => "completion_recovered",
            Self::OversizedResponse { .. } => "oversized_response",
            Self::FetchRecovered { .. } => "fetch_recovered",
            Self::FetchUnreadable { .. } => "fetch_unreadable",
            Self::FetchWithoutUid { .. } => "fetch_without_uid",
            Self::InternalDateUnusable { .. } => "internal_date_unusable",
            Self::SizeMismatch { .. } => "size_mismatch",
            Self::FlagsDropped { .. } => "flags_dropped",
            Self::FolderLineRecovered { .. } => "folder_line_recovered",
            Self::FolderLineUnreadable { .. } => "folder_line_unreadable",
            Self::FolderSkipped { .. } => "folder_skipped",
            Self::MailboxNumberRecovered { .. } => "mailbox_number_recovered",
            Self::CapabilityUnavailable { .. } => "capability_unavailable",
            Self::PreAuthenticated => "pre_authenticated",
            Self::NamespaceUnavailable => "namespace_unavailable",
        }
    }
}

/// The quirks of one session, bounded.
#[derive(Debug, Default)]
pub(crate) struct QuirkLog {
    entries: Vec<Quirk>,
    dropped: u64,
}

impl QuirkLog {
    /// Adds a quirk, or counts it if the log is full.
    pub(crate) fn record(&mut self, quirk: Quirk) {
        if self.entries.len() < MAX_QUIRKS {
            self.entries.push(quirk);
        } else {
            self.dropped += 1;
        }
    }

    /// Returns everything recorded since the last call and empties the log.
    pub(crate) fn take(&mut self) -> QuirkReport {
        QuirkReport {
            quirks: std::mem::take(&mut self.entries),
            dropped: std::mem::take(&mut self.dropped),
        }
    }
}

/// The quirks recorded on a session since they were last taken.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuirkReport {
    /// The quirks, oldest first. At most [`MAX_QUIRKS`].
    pub quirks: Vec<Quirk>,
    /// How many further quirks happened but were not stored because the log
    /// was full. Report this number; never pretend the list is complete.
    pub dropped: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_is_bounded_and_counts_what_it_drops() {
        let mut log = QuirkLog::default();
        for _ in 0..MAX_QUIRKS + 5 {
            log.record(Quirk::PreAuthenticated);
        }
        let report = log.take();
        assert_eq!(report.quirks.len(), MAX_QUIRKS);
        assert_eq!(report.dropped, 5);
        assert_eq!(log.take(), QuirkReport::default());
    }

    #[test]
    fn every_quirk_has_a_distinct_stable_name() {
        let uid = SourceUid::new(1).unwrap();
        let text = || "x".to_owned();
        let all = [
            Quirk::UnrecognisedResponse {
                during: "NOOP",
                excerpt: text(),
            },
            Quirk::CompletionRecovered {
                during: "NOOP",
                excerpt: text(),
            },
            Quirk::OversizedResponse {
                during: "FETCH",
                limit_bytes: 1,
                excerpt: text(),
            },
            Quirk::FetchRecovered {
                uid: None,
                excerpt: text(),
            },
            Quirk::FetchUnreadable { excerpt: text() },
            Quirk::FetchWithoutUid { requested: uid },
            Quirk::InternalDateUnusable {
                uid,
                reported: ServerDate::Nil,
            },
            Quirk::SizeMismatch {
                uid,
                announced: 1,
                actual: 2,
            },
            Quirk::FlagsDropped { uid, count: 1 },
            Quirk::FolderLineRecovered { excerpt: text() },
            Quirk::FolderLineUnreadable { excerpt: text() },
            Quirk::FolderSkipped { excerpt: text() },
            Quirk::MailboxNumberRecovered {
                name: "UIDNEXT",
                value: 0,
            },
            Quirk::CapabilityUnavailable { text: text() },
            Quirk::PreAuthenticated,
            Quirk::NamespaceUnavailable,
        ];
        let names: std::collections::BTreeSet<&str> = all.iter().map(Quirk::kind).collect();
        assert_eq!(names.len(), all.len());
        assert!(names.contains("size_mismatch"));
    }
}
