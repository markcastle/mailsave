//! The Message-ID hint stored next to an archived message.
//!
//! The archive keeps a message's `Message-ID` header as a search hint for
//! later matching (MT-1). It is only ever a hint: it never decides whether
//! two messages are the same (ID-1), so getting it "wrong" for an odd
//! message costs nothing. This reads it with the least machinery that
//! works: the first `Message-ID:` line of the header block, with one folded
//! continuation line allowed. The message bytes are only looked at, never
//! changed.

use crate::archive::MAX_MESSAGE_ID_HINT_BYTES;

/// How far into a message the header is searched.
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// The message's `Message-ID` header value, or `None` if it has none, it is
/// not text, or it is longer than the archive stores.
#[must_use]
pub fn message_id_hint(message: &[u8]) -> Option<String> {
    let head = &message[..message.len().min(MAX_HEADER_BYTES)];
    let mut lines = head
        .split(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    while let Some(line) = lines.next() {
        if line.is_empty() {
            // The blank line that ends the header block.
            return None;
        }
        const NAME: &[u8] = b"message-id:";
        if line.len() < NAME.len() || !line[..NAME.len()].eq_ignore_ascii_case(NAME) {
            continue;
        }
        let mut value = line[NAME.len()..].to_vec();
        if value.iter().all(u8::is_ascii_whitespace) {
            // The value is on a folded continuation line.
            match lines.next() {
                Some(next) if next.first().is_some_and(|byte| *byte == b' ' || *byte == b'\t') => {
                    value = next.to_vec();
                }
                _ => return None,
            }
        }
        let text = String::from_utf8(value).ok()?;
        let text = text.trim();
        let usable = !text.is_empty() && text.len() <= MAX_MESSAGE_ID_HINT_BYTES && !text.chars().any(char::is_control);
        return usable.then(|| text.to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_message_id_of_the_header_block_is_taken() {
        let message =
            b"From: a@example.test\r\nMessage-ID: <one@example.test>\r\nSubject: x\r\n\r\nMessage-ID: <body>\r\n";
        assert_eq!(message_id_hint(message).as_deref(), Some("<one@example.test>"));
        assert_eq!(
            message_id_hint(b"MESSAGE-id:<two@x>\nSubject: bare LF\n\nbody").as_deref(),
            Some("<two@x>")
        );
        assert_eq!(
            message_id_hint(b"Message-ID:\r\n <folded@x>\r\n\r\n").as_deref(),
            Some("<folded@x>")
        );
    }

    #[test]
    fn a_missing_empty_binary_or_over_long_value_gives_no_hint() {
        assert_eq!(message_id_hint(b""), None);
        assert_eq!(message_id_hint(b"Subject: x\r\n\r\nMessage-ID: <in-body@x>\r\n"), None);
        assert_eq!(message_id_hint(b"Message-ID:   \r\nSubject: x\r\n\r\n"), None);
        assert_eq!(message_id_hint(b"Message-ID:"), None);
        assert_eq!(message_id_hint(b"Message-ID: <\xff\xfe@x>\r\n\r\n"), None);
        assert_eq!(message_id_hint(b"Message-ID: <a\x00b@x>\r\n\r\n"), None);
        let long = format!("Message-ID: <{}@x>\r\n\r\n", "a".repeat(MAX_MESSAGE_ID_HINT_BYTES));
        assert_eq!(message_id_hint(long.as_bytes()), None);
        // A header block longer than the search window is not read to its end.
        let far = format!("X-Pad: {}\r\nMessage-ID: <far@x>\r\n\r\n", "p".repeat(MAX_HEADER_BYTES));
        assert_eq!(message_id_hint(far.as_bytes()), None);
    }
}
