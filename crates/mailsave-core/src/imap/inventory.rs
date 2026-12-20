//! What the server says about a message, as typed records.
//!
//! The inventory of a folder is one [`MessageMetadata`] per message: its
//! UID, flags, internal date and announced size. A fetched message is a
//! [`FetchedMessage`]: the same metadata plus the exact bytes.
//!
//! FETCH responses reach this module by two routes. The strict parser of
//! the protocol library gives typed items; the tolerant parser
//! (the private `lenient` module) gives raw fields from responses the strict one
//! rejected. Both are turned into the same intermediate `FetchFields`, so
//! the rules for interpreting a response exist once:
//!
//! - **Flags** are kept exactly as spelled, in the archive's own
//!   [`Flags`] type, including `\Recent` and unknown keywords. A flag that
//!   cannot be represented is dropped and recorded as a quirk.
//! - **The internal date** is kept as what the server said
//!   ([`ServerDate`]), including that it was missing, `NIL` or invalid. The
//!   fallback is applied later, when the message bytes are at hand (LG-5).
//! - **The size** is what the server announced. It is never trusted over
//!   the bytes actually fetched (LG-4).

use imap_types::core::Vec1;
use imap_types::fetch::MessageDataItem;
use imap_types::flag::FlagFetch;

use crate::archive::{Flags, InternalDate, MAX_FLAGS, NewOccurrence, SourceOccurrence};
use crate::clock::Timestamp;
use crate::ids::{SourceEpoch, SourceUid};

use super::date::{ServerDate, parse_imap_date_time, resolve_internal_date};
use super::lenient::{LenientFetch, RawBody, RawDate};
use super::quirk::{Quirk, QuirkLog};

/// What the server reported about one message, without its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageMetadata {
    /// The message's UID in the folder that was open. Together with the
    /// folder and its UIDVALIDITY this is the source identity (IM-3).
    pub uid: SourceUid,
    /// The flags and keywords exactly as the server spelled them, including
    /// `\Recent` if it was sent. Empty if the server sent no `FLAGS` item.
    pub flags: Flags,
    /// The internal date the server reported, or why there is none.
    pub server_date: ServerDate,
    /// The size the server announced (`RFC822.SIZE`), if it sent one. A
    /// hint for planning; the fetched byte count is authoritative (LG-4).
    pub announced_size: Option<u64>,
    /// True if the strict parser rejected the response and the tolerant
    /// one recovered these fields. A matching quirk was recorded.
    pub recovered: bool,
}

impl MessageMetadata {
    /// True if the message carries the `\Seen` flag (in any letter case).
    #[must_use]
    pub fn is_seen(&self) -> bool {
        self.flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Seen"))
    }
}

/// One message as fetched: what the server said about it and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedMessage {
    /// The metadata sent along with the body.
    pub metadata: MessageMetadata,
    /// The message exactly as the server sent it. Never parsed, repaired or
    /// re-encoded (IM-9, LG-3).
    pub bytes: Vec<u8>,
}

impl FetchedMessage {
    /// The message's internal date with its origin (LG-5): the server's
    /// date if usable, else the message's own `Date` header, else
    /// `fetch_time`.
    #[must_use]
    pub fn internal_date(&self, fetch_time: Timestamp) -> InternalDate {
        resolve_internal_date(self.metadata.server_date, Some(&self.bytes), fetch_time)
    }

    /// The occurrence record an archive stores for this message, built
    /// without loss from what was fetched: source identity, internal date
    /// with its origin, and the flags as observed.
    ///
    /// `epoch` is the UIDVALIDITY of the folder the message was fetched
    /// from. The Message-ID hint is left empty; filling it is the transfer
    /// engine's choice.
    #[must_use]
    pub fn to_new_occurrence(&self, epoch: SourceEpoch, fetch_time: Timestamp) -> NewOccurrence {
        NewOccurrence {
            source: SourceOccurrence {
                epoch,
                uid: self.metadata.uid,
            },
            internal_date: self.internal_date(fetch_time),
            flags: self.metadata.flags.clone(),
            message_id_hint: None,
        }
    }
}

/// The fields of one FETCH response, from either parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchFields {
    /// The `UID` item. `None` if absent; `Some(0)` is possible from the
    /// tolerant parser and is treated as absent by the callers.
    pub uid: Option<u32>,
    /// The flags as text, or `None` if there was no `FLAGS` item.
    pub flags: Option<Vec<String>>,
    /// How many flags were not text and so are missing from `flags`.
    pub flags_not_text: usize,
    /// The internal date.
    pub date: ServerDate,
    /// The announced size.
    pub size: Option<u64>,
    /// The whole-message item.
    pub body: RawBody,
    /// True if these came from the tolerant parser.
    pub recovered: bool,
}

impl FetchFields {
    /// The UID as a valid identifier, if the response had one.
    pub(crate) fn source_uid(&self) -> Option<SourceUid> {
        self.uid.and_then(|uid| SourceUid::new(uid).ok())
    }

    /// Reads the items of a strictly parsed FETCH response. Takes the items
    /// by value so that the message body is moved, not copied.
    pub(crate) fn from_typed(items: Vec1<MessageDataItem<'static>>) -> Self {
        let mut fields = Self {
            uid: None,
            flags: None,
            flags_not_text: 0,
            date: ServerDate::Missing,
            size: None,
            body: RawBody::Absent,
            recovered: false,
        };
        for item in items.into_inner() {
            match item {
                MessageDataItem::Uid(uid) => fields.uid = Some(uid.get()),
                MessageDataItem::Flags(flags) => {
                    fields.flags = Some(
                        flags
                            .iter()
                            .map(|flag| match flag {
                                FlagFetch::Flag(flag) => flag.to_string(),
                                FlagFetch::Recent => "\\Recent".to_owned(),
                            })
                            .collect(),
                    );
                }
                MessageDataItem::InternalDate(date) => {
                    // The library has already validated the calendar date;
                    // only the year range of `Timestamp` can still refuse it.
                    fields.date = Timestamp::from_unix_seconds(date.as_ref().timestamp())
                        .map_or(ServerDate::Invalid, ServerDate::Valid);
                }
                MessageDataItem::Rfc822Size(size) => fields.size = Some(u64::from(size)),
                // The whole message: BODY[] with no section and no partial
                // range, or RFC822 from servers that answer with that name.
                MessageDataItem::BodyExt {
                    section: None,
                    origin: None,
                    data,
                }
                | MessageDataItem::Rfc822(data) => {
                    fields.body = data
                        .into_option()
                        .map_or(RawBody::Nil, |bytes| RawBody::Bytes(bytes.into_owned()));
                }
                _ => {}
            }
        }
        fields
    }

    /// Interprets the raw fields the tolerant parser found.
    pub(crate) fn from_lenient(fetch: LenientFetch) -> Self {
        let (flags, flags_not_text) = match fetch.flags {
            None => (None, 0),
            Some(raw) => {
                let total = raw.len();
                let text: Vec<String> = raw
                    .into_iter()
                    .filter_map(|flag| String::from_utf8(flag).ok())
                    .collect();
                let dropped = total - text.len();
                (Some(text), dropped)
            }
        };
        let date = match fetch.internal_date {
            RawDate::Absent => ServerDate::Missing,
            RawDate::Nil => ServerDate::Nil,
            RawDate::Text(text) => parse_imap_date_time(&text).map_or(ServerDate::Invalid, ServerDate::Valid),
        };
        Self {
            uid: fetch.uid,
            flags,
            flags_not_text,
            date,
            size: fetch.rfc822_size,
            body: fetch.body,
            recovered: true,
        }
    }

    /// Builds the metadata record for `uid` and records the quirks found
    /// on the way: an unusable date, flags that could not be kept.
    pub(crate) fn metadata(&self, uid: SourceUid, quirks: &mut QuirkLog) -> MessageMetadata {
        if matches!(self.date, ServerDate::Nil | ServerDate::Invalid) {
            quirks.record(Quirk::InternalDateUnusable {
                uid,
                reported: self.date,
            });
        }
        let (flags, dropped) = flags_from_text(self.flags.as_deref().unwrap_or_default());
        let dropped = dropped + self.flags_not_text;
        if dropped > 0 {
            quirks.record(Quirk::FlagsDropped { uid, count: dropped });
        }
        MessageMetadata {
            uid,
            flags,
            server_date: self.date,
            announced_size: self.size,
            recovered: self.recovered,
        }
    }
}

/// Builds a [`Flags`] set from flag text, leaving out what the type cannot
/// hold (empty, over-long, containing white space or a control character,
/// or beyond the count limit). Returns the set and how many were left out.
fn flags_from_text(flags: &[String]) -> (Flags, usize) {
    let mut kept: Vec<&str> = Vec::with_capacity(flags.len().min(MAX_FLAGS));
    let mut dropped = 0;
    for flag in flags {
        if kept.contains(&flag.as_str()) {
            continue;
        }
        if kept.len() < MAX_FLAGS && Flags::new([flag.as_str()]).is_ok() {
            kept.push(flag);
        } else {
            dropped += 1;
        }
    }
    (Flags::new(kept).unwrap_or_default(), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::DateOrigin;
    use crate::imap::lenient::{Lenient, parse};

    fn uid(n: u32) -> SourceUid {
        SourceUid::new(n).unwrap()
    }

    fn lenient(raw: &[u8]) -> FetchFields {
        match parse(raw) {
            Some(Lenient::Fetch(fetch)) => FetchFields::from_lenient(fetch),
            other => panic!("not a fetch: {other:?}"),
        }
    }

    fn utc(text: &str) -> Timestamp {
        Timestamp::parse_rfc3339(text).unwrap()
    }

    #[test]
    fn lenient_fields_become_metadata_with_quirks_for_what_was_substituted() {
        let mut quirks = QuirkLog::default();
        let fields = lenient(b"* 1 FETCH (UID 7 FLAGS (\\Seen $Label \\Recent) INTERNALDATE NIL RFC822.SIZE 30)\r\n");
        assert_eq!(fields.source_uid(), Some(uid(7)));
        let metadata = fields.metadata(uid(7), &mut quirks);
        assert_eq!(metadata.flags.to_vec(), ["$Label", "\\Recent", "\\Seen"]);
        assert!(metadata.is_seen());
        assert_eq!(metadata.server_date, ServerDate::Nil);
        assert_eq!(metadata.announced_size, Some(30));
        assert!(metadata.recovered);
        assert_eq!(
            quirks.take().quirks,
            [Quirk::InternalDateUnusable {
                uid: uid(7),
                reported: ServerDate::Nil
            }]
        );
    }

    #[test]
    fn lenient_dates_are_valid_invalid_or_missing() {
        let valid = lenient(b"* 1 FETCH (UID 1 INTERNALDATE \"01-Feb-2020 12:34:56 +0100\")\r\n");
        assert_eq!(valid.date, ServerDate::Valid(utc("2020-02-01T11:34:56Z")));
        let invalid = lenient(b"* 1 FETCH (UID 1 INTERNALDATE \"31-Foo-2020 99:00:00 +0000\")\r\n");
        assert_eq!(invalid.date, ServerDate::Invalid);
        let missing = lenient(b"* 1 FETCH (UID 1)\r\n");
        assert_eq!(missing.date, ServerDate::Missing);
        // A missing date is normal for a response that was not asked for
        // one, so it is not a quirk; an invalid one is.
        let mut quirks = QuirkLog::default();
        missing.metadata(uid(1), &mut quirks);
        assert!(quirks.take().quirks.is_empty());
        invalid.metadata(uid(1), &mut quirks);
        assert_eq!(quirks.take().quirks.len(), 1);
    }

    #[test]
    fn flags_that_cannot_be_represented_are_dropped_and_counted() {
        let mut quirks = QuirkLog::default();
        // One flag that is not UTF-8, one over-long, one duplicate, one fine.
        let long = "x".repeat(300);
        let raw = format!("* 1 FETCH (UID 2 FLAGS (\\Seen \\Seen {long} ok \u{0}))\r\n");
        let mut raw = raw.into_bytes();
        let position = raw.iter().position(|&b| b == 0).unwrap();
        raw[position] = 0xff;
        let fields = lenient(&raw);
        assert_eq!(fields.flags_not_text, 1);
        let metadata = fields.metadata(uid(2), &mut quirks);
        assert_eq!(metadata.flags.to_vec(), ["\\Seen", "ok"]);
        assert_eq!(quirks.take().quirks, [Quirk::FlagsDropped { uid: uid(2), count: 2 }]);
    }

    #[test]
    fn more_flags_than_the_archive_allows_are_dropped_and_counted() {
        let names: Vec<String> = (0..MAX_FLAGS + 3).map(|n| format!("k{n}")).collect();
        let (flags, dropped) = flags_from_text(&names);
        assert_eq!(flags.iter().count(), MAX_FLAGS);
        assert_eq!(dropped, 3);
    }

    #[test]
    fn missing_flags_are_an_empty_set_and_not_seen() {
        let mut quirks = QuirkLog::default();
        let metadata = lenient(b"* 1 FETCH (UID 3 RFC822.SIZE 5)\r\n").metadata(uid(3), &mut quirks);
        assert!(metadata.flags.is_empty());
        assert!(!metadata.is_seen());
        let seen = lenient(b"* 1 FETCH (UID 3 FLAGS (\\SEEN))\r\n").metadata(uid(3), &mut quirks);
        assert!(seen.is_seen());
    }

    #[test]
    fn uid_zero_is_not_an_identity() {
        assert_eq!(lenient(b"* 1 FETCH (UID 0)\r\n").source_uid(), None);
        assert_eq!(lenient(b"* 1 FETCH (FLAGS ())\r\n").source_uid(), None);
    }

    #[test]
    fn a_fetched_message_converts_to_an_archive_occurrence_without_loss() {
        let mut quirks = QuirkLog::default();
        let body = "Date: 1 Feb 2020 12:00:00 +0000\r\n\r\nbody\r\n";
        let raw = format!(
            "* 1 FETCH (UID 9 FLAGS (\\Answered $Keyword) INTERNALDATE NIL BODY[] {{{}}}\r\n{body})\r\n",
            body.len()
        );
        let fields = lenient(raw.as_bytes());
        let RawBody::Bytes(bytes) = fields.body.clone() else {
            panic!("no body")
        };
        assert_eq!(bytes, body.as_bytes());
        let message = FetchedMessage {
            metadata: fields.metadata(uid(9), &mut quirks),
            bytes,
        };
        let now = utc("2026-12-19T10:00:00Z");
        let occurrence = message.to_new_occurrence(SourceEpoch::new(42), now);
        assert_eq!(
            occurrence.source,
            SourceOccurrence {
                epoch: SourceEpoch::new(42),
                uid: uid(9)
            }
        );
        assert_eq!(occurrence.flags.to_vec(), ["$Keyword", "\\Answered"]);
        // The server gave no date, so the Date header is used and that is recorded.
        assert_eq!(
            occurrence.internal_date,
            InternalDate {
                at: utc("2020-02-01T12:00:00Z"),
                origin: DateOrigin::DateHeader
            }
        );
        assert_eq!(occurrence.message_id_hint, None);
    }
}
