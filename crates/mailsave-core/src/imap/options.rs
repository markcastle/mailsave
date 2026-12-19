//! The limits and timeouts one session runs under.
//!
//! Everything here has the default the specification gives (RL-3, RL-4,
//! RL-5) and can be changed per connection. The values are plain data: the
//! driver reads them, nothing here does any work.

use std::time::Duration;

/// How many bytes of protocol overhead a response may have on top of the
/// message it carries (the `* n FETCH (...` line, flags, the closing
/// parenthesis). Added to the per-message ceiling to get the response limit.
const RESPONSE_OVERHEAD_BYTES: u64 = 64 * 1024;

/// Whether the server's greeting is still to come on the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GreetingMode {
    /// A fresh connection: the first thing the server sends is its greeting.
    #[default]
    Expect,
    /// The greeting was already read by whoever prepared the stream, which is
    /// the case after a `STARTTLS` upgrade. The adapter then asks for the
    /// capabilities itself, as RFC 3501 section 6.2.1 requires after an
    /// upgrade.
    AlreadyConsumed,
}

/// Limits, timeouts and switches for one IMAP session.
///
/// Build one with [`SessionOptions::default`] and change the fields that
/// differ. The defaults are the specification's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOptions {
    /// Time allowed for sign-in and metadata commands (RL-5, default 30 s).
    ///
    /// For commands with one short answer (sign-in, `EXAMINE`, `STATUS`,
    /// `NOOP`, a metadata batch) this bounds the whole command. For the two
    /// listings whose answer grows with the mailbox (`LIST` and the UID
    /// list) it bounds the silence between two pieces of the answer, so a
    /// very large but steadily arriving listing is not cut off.
    pub metadata_timeout: Duration,
    /// Longest silence allowed while a message body is being transferred
    /// (RL-5, default 120 s). Idle time, not total time.
    pub body_idle_timeout: Duration,
    /// The largest message, in bytes, that [`fetch_message`] will return
    /// (RL-4, default 64 MiB). A larger message fails with
    /// [`ImapError::MessageTooLarge`]; it is never truncated.
    ///
    /// The underlying library buffers a whole response, and holds roughly
    /// twice this much while a message of this size is being received
    /// (ADR 0001).
    ///
    /// [`fetch_message`]: crate::imap::MailboxReader::fetch_message
    /// [`ImapError::MessageTooLarge`]: crate::imap::ImapError::MessageTooLarge
    pub max_message_bytes: u64,
    /// Accept protocol lines that end in a bare LF instead of CRLF. On by
    /// default because old servers do this; it relaxes nothing else.
    pub crlf_relaxed: bool,
    /// Whether the greeting is still to be read from the stream.
    pub greeting: GreetingMode,
    /// Keep a diagnostic transcript of the session, with credentials and
    /// message content removed (LG-9). Off by default.
    pub capture_transcript: bool,
}

impl SessionOptions {
    /// The default ceiling for one message: 64 MiB (RL-4).
    pub const DEFAULT_MAX_MESSAGE_BYTES: u64 = 64 * 1024 * 1024;

    /// The default number of messages whose metadata is requested in one
    /// command (RL-3).
    pub const DEFAULT_INVENTORY_BATCH: usize = 100;

    /// The size limit handed to the protocol library for one whole response.
    ///
    /// It is the message ceiling plus room for the response's own framing,
    /// capped at what the library can express (4 GiB).
    #[must_use]
    pub(crate) fn max_response_size(&self) -> u32 {
        u32::try_from(self.max_message_bytes.saturating_add(RESPONSE_OVERHEAD_BYTES)).unwrap_or(u32::MAX)
    }
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            metadata_timeout: Duration::from_secs(30),
            body_idle_timeout: Duration::from_secs(120),
            max_message_bytes: Self::DEFAULT_MAX_MESSAGE_BYTES,
            crlf_relaxed: true,
            greeting: GreetingMode::Expect,
            capture_transcript: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_specification_values() {
        let options = SessionOptions::default();
        assert_eq!(options.metadata_timeout, Duration::from_secs(30));
        assert_eq!(options.body_idle_timeout, Duration::from_secs(120));
        assert_eq!(options.max_message_bytes, 64 * 1024 * 1024);
        assert!(options.crlf_relaxed);
        assert_eq!(options.greeting, GreetingMode::Expect);
        assert!(!options.capture_transcript);
        assert_eq!(SessionOptions::DEFAULT_INVENTORY_BATCH, 100);
    }

    #[test]
    fn response_limit_is_the_message_ceiling_plus_framing_and_never_overflows() {
        let mut options = SessionOptions::default();
        assert_eq!(
            u64::from(options.max_response_size()),
            options.max_message_bytes + RESPONSE_OVERHEAD_BYTES
        );
        options.max_message_bytes = u64::MAX;
        assert_eq!(options.max_response_size(), u32::MAX);
    }
}
