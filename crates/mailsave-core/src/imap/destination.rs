//! A session with a destination mailbox: read, create folders, append.
//!
//! [`DestinationSession`] is the second kind of signed-in session, next to
//! [`ReadOnlySession`] for sources. It is made from an
//! [`ImapConnection`](super::ImapConnection) with
//! [`into_destination_session`](super::ImapConnection::into_destination_session)
//! and implements both [`MailboxReader`] and [`MailboxWriter`].
//!
//! # What it may send
//!
//! Everything a source session may send, plus `CREATE` and `APPEND`, and
//! for flag sync `SELECT` and `UID STORE`. The driver underneath refuses
//! every other command, and every `STORE` that is not "add or remove
//! these flags by UID, never `\Deleted`", so this type cannot delete,
//! expunge or move a message, or mark one for deletion, whatever code is
//! added to it later (specification IM-11, FS-3).
//!
//! It opens folders with `EXAMINE` for everything but a flag change:
//! looking at a destination folder needs no write access, and `APPEND`
//! names its folder itself. Only [`MailboxWriter::set_flags`] sends
//! `SELECT`, because `STORE` needs a folder that is open for writing.
//!
//! # How a message is sent
//!
//! The bytes go out as one IMAP literal, exactly as given. A literal may
//! not contain a NUL byte, and real mail sometimes does. For such a
//! message the binary form of the literal (`~{n}`, RFC 3516) is used when
//! the server advertises `BINARY`. On a server without it the message is
//! not sent at all and the result says why
//! ([`AppendRefusal::NulBytes`]): the alternative would be to send
//! something the protocol forbids and hope.
//!
//! The server is asked before the bytes are sent (a synchronising
//! literal), so a message it would refuse for its size costs no upload.
//!
//! # Memory
//!
//! The protocol library copies the message once into the command and once
//! more while encoding it, so about three times the message's size is held
//! while it is sent (measured in ADR 0001).

use std::time::Duration;

use imap_types::command::CommandBody;
use imap_types::core::{Literal, LiteralMode};
use imap_types::datetime::DateTime;
use imap_types::extensions::binary::{Literal8, LiteralOrLiteral8};
use imap_types::flag::{Flag, StoreResponse, StoreType};
use imap_types::response::Code;
use imap_types::sequence::{SeqOrUid, Sequence, SequenceSet};

use crate::archive::{Flags, FolderWireName};
use crate::clock::Timestamp;
use crate::ids::{SourceEpoch, SourceUid};

use super::audit::CommandAudit;
use super::capability::Capabilities;
use super::driver::{Completion, CompletionKind, Wait};
use super::error::ImapError;
use super::folders::FolderListing;
use super::inventory::{FetchedMessage, MessageMetadata};
use super::options::SessionOptions;
use super::quirk::QuirkReport;
use super::reader::{ExaminedFolder, FolderStatus, MailboxReader};
use super::session::{ReadOnlySession, UNSENDABLE, mailbox_argument, record_unusable};
use super::transcript::Transcript;
use super::writer::{AppendOutcome, AppendRefusal, AssignedUid, CreateOutcome, FlagOutcome, MailboxWriter, NewMessage};

/// A signed-in session on a destination mailbox. It can read, create
/// folders, append messages and add or remove flags, and nothing else.
#[derive(Debug)]
pub struct DestinationSession {
    /// The reading half. Its driver carries the destination allow-list.
    reading: ReadOnlySession,
    /// The folder that is open for writing (`SELECT`) for a flag change,
    /// by its wire name. `None` after any `EXAMINE`.
    selected: Option<Vec<u8>>,
}

impl DestinationSession {
    pub(super) fn new(reading: ReadOnlySession) -> Self {
        Self {
            reading,
            selected: None,
        }
    }

    /// Every command sent on this connection, from the greeting on, by
    /// name. [`CommandAudit::destination_violations`] is empty for a
    /// session that kept the destination rule.
    #[must_use]
    pub fn audit(&self) -> &CommandAudit {
        self.reading.audit()
    }

    /// The scrubbed transcript, if capture was switched on in the options.
    /// Message bytes of an `APPEND` are not in it.
    #[must_use]
    pub fn transcript(&self) -> Option<&Transcript> {
        self.reading.transcript()
    }

    /// Time since the last command completed.
    #[must_use]
    pub fn idle_for(&self) -> Duration {
        self.reading.idle_for()
    }

    /// The limits and timeouts this session runs under.
    #[must_use]
    pub fn options(&self) -> &SessionOptions {
        self.reading.options()
    }

    /// Says goodbye (`LOGOUT`) and closes the connection.
    ///
    /// # Errors
    ///
    /// The timeout and I/O errors. The connection is closed either way.
    pub async fn logout(&mut self) -> Result<(), ImapError> {
        self.reading.logout().await
    }
}

impl MailboxReader for DestinationSession {
    fn capabilities(&self) -> &Capabilities {
        self.reading.capabilities()
    }

    async fn list_folders(&mut self) -> Result<FolderListing, ImapError> {
        self.reading.list_folders().await
    }

    async fn examine(&mut self, folder: &FolderWireName) -> Result<ExaminedFolder, ImapError> {
        self.selected = None;
        self.reading.examine(folder).await
    }

    async fn folder_status(&mut self, folder: &FolderWireName) -> Result<FolderStatus, ImapError> {
        self.reading.folder_status(folder).await
    }

    async fn list_uids(&mut self) -> Result<Vec<SourceUid>, ImapError> {
        self.reading.list_uids().await
    }

    async fn fetch_metadata(&mut self, uids: &[SourceUid]) -> Result<Vec<MessageMetadata>, ImapError> {
        self.reading.fetch_metadata(uids).await
    }

    async fn fetch_message(&mut self, uid: SourceUid) -> Result<FetchedMessage, ImapError> {
        self.reading.fetch_message(uid).await
    }

    async fn keepalive(&mut self) -> Result<(), ImapError> {
        self.reading.keepalive().await
    }

    fn take_quirks(&mut self) -> QuirkReport {
        self.reading.take_quirks()
    }
}

impl MailboxWriter for DestinationSession {
    /// Sends `CREATE <folder>`.
    async fn create_folder(&mut self, folder: &FolderWireName) -> Result<CreateOutcome, ImapError> {
        const VERB: &str = "CREATE";
        let mailbox = mailbox_argument(folder)?;
        let exchange = self
            .reading
            .driver
            .run(CommandBody::Create { mailbox }, Wait::Total)
            .await?;
        for raw in &exchange.rejected {
            record_unusable(&mut self.reading.driver, VERB, raw);
        }
        Ok(match exchange.completion.kind {
            CompletionKind::Ok => CreateOutcome::Created,
            CompletionKind::No | CompletionKind::Bad => CreateOutcome::Refused {
                text: exchange.completion.text,
            },
        })
    }

    /// Sends `APPEND <folder> (<flags>) "<date>" {n}` and the message.
    ///
    /// The `APPENDUID` of the answer is taken only from a tagged OK that
    /// parsed in full, with both numbers non-zero.
    async fn append(&mut self, folder: &FolderWireName, message: &NewMessage<'_>) -> Result<AppendOutcome, ImapError> {
        const VERB: &str = "APPEND";
        let mailbox = mailbox_argument(folder)?;
        let flags = wire_flags(message.flags)?;
        let date = message.internal_date.map(wire_date).transpose()?;
        let literal = if message.bytes.contains(&0) {
            if !self.reading.capabilities.has("BINARY") {
                return Ok(AppendOutcome::Refused {
                    reason: AppendRefusal::NulBytes,
                    text: "the message contains NUL bytes, and this server does not advertise the BINARY extension \
                           needed to receive them"
                        .to_owned(),
                });
            }
            LiteralOrLiteral8::Literal8(Literal8 {
                data: message.bytes.into(),
                mode: LiteralMode::Sync,
            })
        } else {
            LiteralOrLiteral8::Literal(
                Literal::try_from(message.bytes).map_err(|_| ImapError::InvalidParameter {
                    what: "message",
                    reason: UNSENDABLE,
                })?,
            )
        };
        let body = CommandBody::Append {
            mailbox,
            flags,
            date,
            message: literal,
        };
        let exchange = self.reading.driver.run(body, Wait::BodyIdle).await?;
        for raw in &exchange.rejected {
            record_unusable(&mut self.reading.driver, VERB, raw);
        }
        Ok(append_outcome(exchange.completion))
    }

    /// Sends `SELECT <folder>` if the folder is not open for writing yet,
    /// then `UID STORE <uid> +FLAGS.SILENT (..)` and `-FLAGS.SILENT (..)`
    /// as needed, then reads the message's flags back.
    async fn set_flags(
        &mut self,
        folder: &FolderWireName,
        epoch: SourceEpoch,
        uid: SourceUid,
        add: &Flags,
        remove: &Flags,
    ) -> Result<FlagOutcome, ImapError> {
        const VERB: &str = "STORE";
        // Checked before anything is sent, the SELECT included.
        let changes = [
            (StoreType::Add, storable_flags(add)?),
            (StoreType::Remove, storable_flags(remove)?),
        ];
        if self.selected.as_deref() != Some(folder.as_bytes()) {
            self.selected = None;
            let opened = self.reading.open_folder(folder, true).await?;
            if opened.uid_validity != Some(epoch) {
                return Ok(FlagOutcome::FolderReplaced);
            }
            self.selected = Some(folder.as_bytes().to_vec());
        }
        let number = std::num::NonZeroU32::new(uid.get()).ok_or(ImapError::InvalidParameter {
            what: "UID",
            reason: "a UID is never zero",
        })?;
        for (kind, flags) in changes {
            if flags.is_empty() {
                continue;
            }
            let body = CommandBody::Store {
                sequence_set: SequenceSet::from(Sequence::Single(SeqOrUid::Value(number))),
                kind,
                response: StoreResponse::Silent,
                flags,
                uid: true,
            };
            let exchange = self.reading.driver.run(body, Wait::Total).await?;
            for raw in &exchange.rejected {
                record_unusable(&mut self.reading.driver, VERB, raw);
            }
            if exchange.completion.kind != CompletionKind::Ok {
                return Ok(FlagOutcome::Refused {
                    text: exchange.completion.text,
                });
            }
        }
        let described = self.reading.fetch_metadata(&[uid]).await?;
        Ok(match described.into_iter().find(|metadata| metadata.uid == uid) {
            Some(metadata) => FlagOutcome::Set { now: metadata.flags },
            None => FlagOutcome::MessageGone,
        })
    }
}

/// The flags of a flag change in the library's type. `\Deleted` is
/// refused here as well as in the driver: flag sync never marks a message
/// for deletion and never takes that mark away (FS-3).
fn storable_flags(flags: &Flags) -> Result<Vec<Flag<'_>>, ImapError> {
    if flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Deleted")) {
        return Err(ImapError::InvalidParameter {
            what: "flag",
            reason: "MailSave never sets or clears \\Deleted at a destination",
        });
    }
    wire_flags(flags)
}

/// Reads the tagged completion of an `APPEND`.
fn append_outcome(completion: Completion) -> AppendOutcome {
    match completion.kind {
        CompletionKind::Ok => AppendOutcome::Stored {
            assigned: match completion.code {
                Some(Code::AppendUid { uid_validity, uid }) => SourceUid::new(uid.get()).ok().map(|uid| AssignedUid {
                    epoch: SourceEpoch::new(uid_validity.get()),
                    uid,
                }),
                _ => None,
            },
        },
        CompletionKind::No | CompletionKind::Bad => AppendOutcome::Refused {
            reason: refusal_of(completion.code.as_ref(), &completion.text),
            text: completion.text,
        },
    }
}

/// Sorts a refusal by its response code, or failing that by its words.
fn refusal_of(code: Option<&Code<'_>>, text: &str) -> AppendRefusal {
    match code {
        Some(Code::OverQuota) => return AppendRefusal::OverQuota,
        Some(Code::TooBig) => return AppendRefusal::TooLarge,
        Some(Code::TryCreate) => return AppendRefusal::FolderMissing,
        _ => {}
    }
    // Codes the library has no type for arrive as `Other`; servers older
    // than the codes say it in words only.
    let code_text = match code {
        Some(Code::Other(other)) => String::from_utf8_lossy(other.inner()).to_ascii_lowercase(),
        _ => String::new(),
    };
    let words = format!("{code_text} {}", text.to_ascii_lowercase());
    let says = |needles: &[&str]| needles.iter().any(|needle| words.contains(needle));
    if says(&[
        "overquota",
        "quota",
        "mailbox is full",
        "mailbox full",
        "not enough disk",
    ]) {
        AppendRefusal::OverQuota
    } else if says(&[
        "toobig",
        "too large",
        "too big",
        "exceeds",
        "size limit",
        "maximum message size",
    ]) {
        AppendRefusal::TooLarge
    } else if says(&["noperm", "permission denied", "not permitted", "read-only", "read only"]) {
        AppendRefusal::NoPermission
    } else if says(&[
        "trycreate",
        "nonexistent",
        "doesn't exist",
        "does not exist",
        "no such mailbox",
    ]) {
        AppendRefusal::FolderMissing
    } else {
        AppendRefusal::Other
    }
}

/// The flags in the library's type. `\Recent` is refused: a client cannot
/// set it (IM-10).
fn wire_flags(flags: &Flags) -> Result<Vec<Flag<'_>>, ImapError> {
    let invalid = |reason| ImapError::InvalidParameter { what: "flag", reason };
    flags
        .iter()
        .map(|flag| {
            if flag.eq_ignore_ascii_case("\\Recent") {
                return Err(invalid("only a mail server can set \\Recent"));
            }
            Flag::try_from(flag).map_err(|_| invalid(UNSENDABLE))
        })
        .collect()
}

/// An instant as the library's date-time, in UTC.
fn wire_date(at: Timestamp) -> Result<DateTime, ImapError> {
    let invalid = ImapError::InvalidParameter {
        what: "internal date",
        reason: "IMAP can only express the years 0 to 9999",
    };
    let utc = chrono::DateTime::from_timestamp(at.unix_seconds(), 0).ok_or(invalid)?;
    DateTime::try_from(utc.fixed_offset()).map_err(|_| ImapError::InvalidParameter {
        what: "internal date",
        reason: "IMAP can only express the years 0 to 9999",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completion(kind: CompletionKind, code: Option<Code<'static>>, text: &str) -> Completion {
        Completion {
            kind,
            code,
            text: text.to_owned(),
        }
    }

    #[test]
    fn an_appenduid_is_taken_only_from_a_typed_code() {
        let typed = Code::AppendUid {
            uid_validity: 42.try_into().unwrap(),
            uid: 7.try_into().unwrap(),
        };
        assert_eq!(
            append_outcome(completion(CompletionKind::Ok, Some(typed), "done")),
            AppendOutcome::Stored {
                assigned: Some(AssignedUid {
                    epoch: SourceEpoch::new(42),
                    uid: SourceUid::new(7).unwrap()
                })
            }
        );
        // No code, and a code the library could not type (an APPENDUID of
        // zero arrives like that): accepted, but no UID is claimed.
        for code in [None, Some(Code::Alert)] {
            assert_eq!(
                append_outcome(completion(CompletionKind::Ok, code, "[APPENDUID 42 0] done")),
                AppendOutcome::Stored { assigned: None }
            );
        }
    }

    #[test]
    fn refusals_are_sorted_by_code_and_then_by_words() {
        let reason = |code: Option<Code<'static>>, text: &str| match append_outcome(completion(
            CompletionKind::No,
            code,
            text,
        )) {
            AppendOutcome::Refused { reason, .. } => reason,
            other => panic!("expected a refusal, got {other:?}"),
        };
        assert_eq!(reason(Some(Code::OverQuota), "no"), AppendRefusal::OverQuota);
        assert_eq!(reason(Some(Code::TooBig), "no"), AppendRefusal::TooLarge);
        assert_eq!(reason(Some(Code::TryCreate), "no"), AppendRefusal::FolderMissing);
        assert_eq!(
            reason(None, "Quota exceeded (mailbox for user is full)"),
            AppendRefusal::OverQuota
        );
        assert_eq!(reason(None, "Message too large"), AppendRefusal::TooLarge);
        assert_eq!(reason(None, "[NOPERM] Permission denied"), AppendRefusal::NoPermission);
        assert_eq!(
            reason(None, "Mailbox doesn't exist: Lost"),
            AppendRefusal::FolderMissing
        );
        assert_eq!(reason(None, "Internal error"), AppendRefusal::Other);
        // BAD is a definite refusal too.
        assert!(matches!(
            append_outcome(completion(CompletionKind::Bad, None, "Error in IMAP command")),
            AppendOutcome::Refused {
                reason: AppendRefusal::Other,
                ..
            }
        ));
    }

    #[test]
    fn flags_and_dates_are_converted_or_refused() {
        let flags = Flags::new(["\\Seen", "\\Answered", "$Label1", "\\Forwarded"]).unwrap();
        let wire = wire_flags(&flags).unwrap();
        let shown: Vec<String> = wire.iter().map(ToString::to_string).collect();
        assert_eq!(shown, ["$Label1", "\\Answered", "\\Forwarded", "\\Seen"]);

        assert!(matches!(
            wire_flags(&Flags::new(["\\Recent"]).unwrap()),
            Err(ImapError::InvalidParameter { what: "flag", .. })
        ));

        let date = wire_date(Timestamp::from_unix_seconds(1_580_560_496).unwrap()).unwrap();
        assert_eq!(format!("{date:?}"), "2020-02-01T12:34:56+00:00");
        // Every instant a `Timestamp` can hold has an IMAP date.
        assert!(wire_date(Timestamp::from_unix_seconds(-62_135_596_800).unwrap()).is_ok());
        assert!(wire_date(Timestamp::from_unix_seconds(253_402_300_799).unwrap()).is_ok());
    }
}
