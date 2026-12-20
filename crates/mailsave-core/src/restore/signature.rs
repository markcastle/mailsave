//! The equivalence signature: "the same message", for servers that do not
//! keep bytes.
//!
//! Some servers hand back exactly the bytes they were given. Others change
//! them: Exchange Online rebuilds every message, and even Dovecot, which
//! keeps ordinary mail byte for byte, turns a bare LF into CRLF and a NUL
//! into `0x80` on upload (specification 9.4, VF-6). After such a change a
//! hash of the bytes can never match, although the message is intact.
//!
//! The signature is what is compared instead. It is made from the parts of
//! a message that a server has no business changing:
//!
//! 1. The headers `Message-ID`, `Date`, `From`, `To`, `Cc` and `Subject`,
//!    every occurrence in order. Each value is unfolded (a line break
//!    followed by a space or tab is removed), runs of spaces and tabs
//!    become one space, and the ends are trimmed.
//! 2. The number of attachment parts.
//! 3. For each attachment part, in order, the SHA-256 of its **decoded**
//!    content, so a server that re-encodes an attachment (base64 with
//!    different line lengths, say) still matches.
//!
//! The text of the body is not part of it: that is exactly where the
//! rewriting servers differ (line endings, character sets, transfer
//! encodings). A match is therefore reported as "equivalent (signature
//! v1)", never as exact (VF-3).
//!
//! This is version 1. A change to what goes into the signature gets a new
//! [`SIGNATURE_VERSION`], because a level recorded as "equivalent" must
//! keep meaning what it meant when it was recorded.
//!
//! The message bytes are only read. Nothing here normalises what is stored
//! or sent (VF-4).

use mail_parser::MessageParser;
use sha2::{Digest, Sha256};

/// The version of the signature's definition, named in every report that
/// claims equivalence.
pub const SIGNATURE_VERSION: u32 = 1;

/// The headers that go into the signature, lower case.
const HEADERS: [&[u8]; 6] = [b"message-id", b"date", b"from", b"to", b"cc", b"subject"];

/// How far into a message its header block may reach.
const MAX_HEADER_BYTES: usize = 1024 * 1024;

/// The equivalence signature of one message (version
/// [`SIGNATURE_VERSION`]). Two messages with equal signatures are
/// "equivalent".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Signature([u8; 32]);

impl Signature {
    /// Computes the signature of a message. Never fails: bytes that are
    /// not a well-formed message still have headers (possibly none) and
    /// attachments (possibly none).
    #[must_use]
    pub fn of(message: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"mailsave equivalence signature v1\n");
        for (name, value) in signature_headers(message) {
            hasher.update(name);
            hasher.update(b":");
            hasher.update(&value);
            hasher.update(b"\n");
        }
        let attachments = attachment_hashes(message);
        hasher.update(format!("attachments:{}\n", attachments.len()).as_bytes());
        for hash in attachments {
            hasher.update(hash);
        }
        Self(hasher.finalize().into())
    }

    /// The signature as lowercase hex, for reports and diagnostics.
    #[must_use]
    pub fn to_hex(&self) -> String {
        crate::hex::encode(&self.0)
    }
}

/// The header block of a message: everything before the first empty line.
fn header_block(message: &[u8]) -> &[u8] {
    let head = &message[..message.len().min(MAX_HEADER_BYTES)];
    let mut line_start = 0;
    while line_start < head.len() {
        let line_end = head[line_start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(head.len(), |offset| line_start + offset);
        let line = &head[line_start..line_end];
        if line.is_empty() || line == b"\r" {
            return &head[..line_start];
        }
        line_start = line_end + 1;
    }
    head
}

/// The signature's headers of a message, in the order they appear, each
/// with its normalised value.
fn signature_headers(message: &[u8]) -> Vec<(&'static [u8], Vec<u8>)> {
    let mut found: Vec<(&'static [u8], Vec<u8>)> = Vec::new();
    // Whether the header being read is one of ours; its value grows over
    // folded continuation lines.
    let mut current: Option<(&'static [u8], Vec<u8>)> = None;
    for line in header_block(message).split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.first().is_some_and(|byte| *byte == b' ' || *byte == b'\t') {
            if let Some((_, value)) = &mut current {
                value.push(b' ');
                value.extend_from_slice(line);
            }
            continue;
        }
        found.extend(current.take());
        let Some(colon) = line.iter().position(|byte| *byte == b':') else {
            continue;
        };
        let name = line[..colon].trim_ascii();
        if let Some(wanted) = HEADERS.iter().find(|wanted| name.eq_ignore_ascii_case(wanted)) {
            current = Some((wanted, line[colon + 1..].to_vec()));
        }
    }
    found.extend(current);
    for (_, value) in &mut found {
        *value = collapse_whitespace(value);
    }
    found
}

/// Runs of spaces and tabs become one space; the ends are trimmed.
fn collapse_whitespace(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    for word in value
        .split(|byte| *byte == b' ' || *byte == b'\t')
        .filter(|word| !word.is_empty())
    {
        if !out.is_empty() {
            out.push(b' ');
        }
        out.extend_from_slice(word);
    }
    out
}

/// The SHA-256 of the decoded content of each attachment part, in order.
fn attachment_hashes(message: &[u8]) -> Vec<[u8; 32]> {
    let Some(parsed) = MessageParser::default().parse(message) else {
        return Vec::new();
    };
    parsed
        .attachments()
        .map(|part| Sha256::digest(part.contents()).into())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: &[u8] = b"Message-ID: <one@example.test>\r\nDate: Sat, 01 Feb 2020 12:34:56 +0000\r\n\
From: Ada <ada@example.test>\r\nTo: bob@example.test\r\nSubject: Hello there\r\n\r\nThe body.\r\n";

    fn with_attachment(encoded: &str, body: &str) -> Vec<u8> {
        format!(
            "Message-ID: <two@example.test>\r\nFrom: a@example.test\r\nSubject: with file\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n{body}\r\n--b\r\n\
Content-Type: application/octet-stream; name=\"f.bin\"\r\nContent-Disposition: attachment; filename=\"f.bin\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\n{encoded}\r\n--b--\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn the_same_bytes_have_the_same_signature_and_it_is_hex() {
        assert_eq!(Signature::of(PLAIN), Signature::of(PLAIN));
        let hex = Signature::of(PLAIN).to_hex();
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn what_dovecot_does_to_a_message_keeps_the_signature() {
        // Bare LF line ends become CRLF, and a NUL in the body becomes 0x80.
        let bare_lf = b"Message-ID: <lf@example.test>\nSubject: bare\n\nline one\nline\0two\n";
        let stored = b"Message-ID: <lf@example.test>\r\nSubject: bare\r\n\r\nline one\r\nline\x80two\r\n";
        assert_eq!(Signature::of(bare_lf), Signature::of(stored));
    }

    #[test]
    fn folding_and_spacing_of_a_header_do_not_matter_but_its_words_do() {
        let folded = b"Subject: Hello\r\n\t there\r\nMessage-ID:   <one@example.test>\r\n\r\nbody";
        let flat = b"Subject: Hello there\r\nMessage-ID: <one@example.test>\r\n\r\nbody";
        assert_eq!(Signature::of(folded), Signature::of(flat));
        let other = b"Subject: Hello here\r\nMessage-ID: <one@example.test>\r\n\r\nbody";
        assert_ne!(Signature::of(flat), Signature::of(other));
        // Header names are compared without regard to case.
        let shouting = b"SUBJECT: Hello there\r\nmessage-id: <one@example.test>\r\n\r\nbody";
        assert_eq!(Signature::of(flat), Signature::of(shouting));
    }

    #[test]
    fn every_occurrence_of_a_header_counts_and_other_headers_do_not() {
        let once = b"To: a@example.test\r\nX-Other: 1\r\n\r\nbody";
        let other_header_changed = b"To: a@example.test\r\nX-Other: 2\r\nReceived: by somewhere\r\n\r\nbody";
        assert_eq!(Signature::of(once), Signature::of(other_header_changed));
        let twice = b"To: a@example.test\r\nTo: b@example.test\r\n\r\nbody";
        assert_ne!(Signature::of(once), Signature::of(twice));
    }

    #[test]
    fn a_header_in_the_body_is_not_a_header() {
        let message = b"Subject: real\r\n\r\nSubject: not a header\r\n";
        assert_eq!(signature_headers(message), vec![(&b"subject"[..], b"real".to_vec())]);
        // No blank line at all: everything is header.
        assert_eq!(signature_headers(b"Subject: only").len(), 1);
        // A line without a colon is skipped, and a continuation of a
        // header that is not ours is ignored.
        assert_eq!(
            signature_headers(b"garbage line\r\nX-A: 1\r\n more\r\nCc: c@example.test\r\n\r\n"),
            vec![(&b"cc"[..], b"c@example.test".to_vec())]
        );
    }

    #[test]
    fn the_body_text_is_not_part_of_the_signature() {
        let a = b"Message-ID: <x@example.test>\r\n\r\nfirst body\r\n";
        let b = b"Message-ID: <x@example.test>\r\n\r\nsecond body\r\n";
        assert_eq!(Signature::of(a), Signature::of(b));
    }

    #[test]
    fn an_attachment_is_compared_by_its_decoded_content() {
        // "attachment content" in base64, in one line and in two.
        let one_line = with_attachment("YXR0YWNobWVudCBjb250ZW50", "see file");
        let two_lines = with_attachment("YXR0YWNobWVu\r\ndCBjb250ZW50", "see file");
        assert_eq!(Signature::of(&one_line), Signature::of(&two_lines));
        assert_eq!(attachment_hashes(&one_line).len(), 1);

        // Another file is another message.
        let other_file = with_attachment("b3RoZXIgY29udGVudA==", "see file");
        assert_ne!(Signature::of(&one_line), Signature::of(&other_file));

        // A message without the attachment is another message too.
        let none = b"Message-ID: <two@example.test>\r\nFrom: a@example.test\r\nSubject: with file\r\n\r\nsee file\r\n";
        assert_ne!(Signature::of(&one_line), Signature::of(none));
    }

    #[test]
    fn bytes_that_are_not_a_message_still_have_a_signature() {
        for odd in [&b""[..], &b"\0\0\0"[..], &b"\r\n\r\n"[..], &[0xff, 0xfe, 0x00][..]] {
            assert_eq!(Signature::of(odd), Signature::of(odd));
        }
        assert_ne!(Signature::of(b""), Signature::of(PLAIN));
    }
}
