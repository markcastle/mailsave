//! An opt-in record of what was said on the wire, safe to show to a person.
//!
//! When something goes wrong with an unusual server, the conversation itself
//! is the best evidence. The specification (LG-9) allows capturing it only
//! with credentials and message content removed, and (SE-2) forbids secrets
//! in any log. This module does the removing:
//!
//! - **Literals are never kept.** IMAP sends message bodies, and any other
//!   awkward string, as a literal: a `{N}` announcement followed by N raw
//!   bytes. `LineScrubber` follows that framing and replaces the bytes with
//!   a note of their length. Folder names sent as literals are removed too;
//!   that loses a little diagnostic detail and is the safe way round.
//! - **Quoted strings in FETCH responses are removed** except the one after
//!   `INTERNALDATE`, because a server may send a short message body or header
//!   as a quoted string instead of a literal.
//! - **Sign-in commands are never passed through.** The driver records a
//!   fixed placeholder line for `LOGIN` and `AUTHENTICATE` instead of the
//!   bytes it sent.
//! - **Everything is bounded.** Lines are cut at [`MAX_LINE_BYTES`] and the
//!   transcript keeps the most recent [`MAX_LINES`] lines, so a hostile
//!   server cannot grow it without limit.
//!
//! The same scrubber makes the short excerpts stored in errors and quirks
//! (`excerpt`).

use std::collections::VecDeque;
use std::fmt::Write as _;

/// The longest line kept, in bytes. The rest of a longer line is dropped and
/// the line is marked as cut.
pub const MAX_LINE_BYTES: usize = 2000;

/// The number of lines a transcript keeps. Older lines are dropped first.
pub const MAX_LINES: usize = 10_000;

/// The longest excerpt stored in an error or a quirk, in characters.
pub(crate) const MAX_EXCERPT_CHARS: usize = 200;

/// How many trailing bytes of a line are remembered to recognise a literal
/// announcement such as `{4294967295+}` even when the line was cut.
const ANNOUNCEMENT_TAIL: usize = 16;

/// Who sent a transcript line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// MailSave sent it.
    Client,
    /// The server sent it.
    Server,
}

/// One line of a transcript, already scrubbed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptLine {
    /// Who sent it.
    pub direction: Direction,
    /// The line without its line ending. Bytes outside printable ASCII are
    /// shown as `\xNN`.
    pub text: String,
}

/// A scrubbed record of one session's protocol conversation (LG-9).
///
/// Obtain it from the session when capture was switched on in
/// [`SessionOptions::capture_transcript`]. It never contains credentials or
/// message content; see the module documentation for what is removed.
///
/// [`SessionOptions::capture_transcript`]: crate::imap::SessionOptions::capture_transcript
#[derive(Debug, Default)]
pub struct Transcript {
    lines: VecDeque<TranscriptLine>,
    dropped: u64,
    client: LineScrubber,
    server: LineScrubber,
}

impl Transcript {
    /// Adds bytes the server sent.
    pub(crate) fn received(&mut self, bytes: &[u8]) {
        let mut done = Vec::new();
        self.server.feed(bytes, &mut done);
        self.push_all(Direction::Server, done);
    }

    /// Adds bytes MailSave sent. Must not be used for sign-in commands; use
    /// [`Transcript::note_client`] with a placeholder for those.
    pub(crate) fn sent(&mut self, bytes: &[u8]) {
        let mut done = Vec::new();
        self.client.feed(bytes, &mut done);
        self.push_all(Direction::Client, done);
    }

    /// Adds a line that stands in for bytes that must not be recorded.
    pub(crate) fn note_client(&mut self, text: String) {
        self.push_all(Direction::Client, vec![text]);
    }

    fn push_all(&mut self, direction: Direction, texts: Vec<String>) {
        for text in texts {
            if self.lines.len() == MAX_LINES {
                self.lines.pop_front();
                self.dropped += 1;
            }
            self.lines.push_back(TranscriptLine { direction, text });
        }
    }

    /// The lines kept, oldest first.
    pub fn lines(&self) -> impl Iterator<Item = &TranscriptLine> {
        self.lines.iter()
    }

    /// How many of the oldest lines were dropped to stay within
    /// [`MAX_LINES`].
    #[must_use]
    pub fn dropped_lines(&self) -> u64 {
        self.dropped
    }

    /// The transcript as text, one line per protocol line, each starting
    /// with `C: ` (sent by MailSave) or `S: ` (sent by the server).
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        if self.dropped > 0 {
            let _ = writeln!(out, "# {} earlier lines were dropped", self.dropped);
        }
        for line in &self.lines {
            let prefix = match line.direction {
                Direction::Client => "C: ",
                Direction::Server => "S: ",
            };
            let _ = writeln!(out, "{prefix}{}", line.text);
        }
        out
    }
}

/// Splits a byte stream into protocol lines and removes what must not be
/// kept.
///
/// Feed it the bytes of one direction in the order they crossed the wire.
/// A "line" here is a whole IMAP response or command: the text before a
/// literal, a note standing in for the literal, and the text after it are
/// joined into one line.
#[derive(Debug, Default)]
pub(crate) struct LineScrubber {
    /// The visible part of the line so far, at most [`MAX_LINE_BYTES`].
    line: Vec<u8>,
    /// True once bytes were dropped from `line`.
    cut: bool,
    /// The last few bytes of the current physical line, to spot `{N}`.
    tail: Vec<u8>,
    /// Bytes of a literal still to skip.
    literal_remaining: u64,
}

impl LineScrubber {
    /// Consumes `bytes` and appends every line completed by them to `done`.
    pub(crate) fn feed(&mut self, mut bytes: &[u8], done: &mut Vec<String>) {
        while !bytes.is_empty() {
            if self.literal_remaining > 0 {
                let skip = usize::try_from(self.literal_remaining)
                    .unwrap_or(usize::MAX)
                    .min(bytes.len());
                self.literal_remaining -= skip as u64;
                bytes = &bytes[skip..];
                continue;
            }
            let Some(newline) = bytes.iter().position(|&b| b == b'\n') else {
                self.push_visible(bytes);
                break;
            };
            self.push_visible(&bytes[..newline]);
            bytes = &bytes[newline + 1..];
            match announced_literal(&self.tail) {
                Some(length) => {
                    self.push_marker(&format!("<{length} bytes removed>"));
                    self.literal_remaining = length;
                    self.tail.clear();
                }
                None => done.push(self.finish_line()),
            }
        }
    }

    /// Ends the current line even if no line ending arrived, and returns it
    /// if it has any content. Used for excerpts of incomplete input.
    pub(crate) fn flush(&mut self) -> Option<String> {
        if self.line.is_empty() && !self.cut {
            return None;
        }
        Some(self.finish_line())
    }

    fn push_visible(&mut self, bytes: &[u8]) {
        let room = MAX_LINE_BYTES.saturating_sub(self.line.len());
        let kept = bytes.len().min(room);
        self.line.extend_from_slice(&bytes[..kept]);
        if kept < bytes.len() {
            self.cut = true;
        }
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > ANNOUNCEMENT_TAIL {
            let excess = self.tail.len() - ANNOUNCEMENT_TAIL;
            self.tail.drain(..excess);
        }
    }

    /// Appends a note to the visible line, even when the line is full: a
    /// marker is short and must not be lost.
    fn push_marker(&mut self, marker: &str) {
        if self.line.last() == Some(&b'\r') {
            self.line.pop();
        }
        self.line.extend_from_slice(marker.as_bytes());
    }

    fn finish_line(&mut self) -> String {
        if self.line.last() == Some(&b'\r') {
            self.line.pop();
        }
        let mut text = escape_bytes(&scrub_fetch_strings(&self.line));
        if self.cut {
            text.push_str("<line cut>");
        }
        self.line.clear();
        self.tail.clear();
        self.cut = false;
        text
    }
}

/// If a physical line (without its LF) ends in a literal announcement
/// `{N}`, `{N+}` or `{N-}`, returns N.
///
/// RFC 3501 section 4.3 and RFC 7888: the announcement is the last thing on
/// the line. A trailing CR is ignored so LF-only servers are handled too.
fn announced_literal(tail: &[u8]) -> Option<u64> {
    let tail = tail.strip_suffix(b"\r").unwrap_or(tail);
    let inner = tail.strip_suffix(b"}")?;
    let inner = inner
        .strip_suffix(b"+")
        .or_else(|| inner.strip_suffix(b"-"))
        .unwrap_or(inner);
    let open = inner.iter().rposition(|&b| b == b'{')?;
    let digits = &inner[open + 1..];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// In a FETCH response, replaces the content of every quoted string except
/// the one after `INTERNALDATE`.
///
/// A server may send short message data as a quoted string rather than a
/// literal (RFC 3501 `nstring`), so quoted strings in FETCH lines are
/// treated as message content. Other lines are returned unchanged.
fn scrub_fetch_strings(line: &[u8]) -> Vec<u8> {
    if !contains_ignore_case(line, b" FETCH (") {
        return line.to_vec();
    }
    let mut out = Vec::with_capacity(line.len());
    let mut at = 0;
    while at < line.len() {
        if line[at] != b'"' {
            out.push(line[at]);
            at += 1;
            continue;
        }
        let end = quoted_end(line, at);
        if ends_with_ignore_case(&out, b"INTERNALDATE ") {
            out.extend_from_slice(&line[at..end]);
        } else {
            out.extend_from_slice(b"\"<removed>\"");
        }
        at = end;
    }
    out
}

/// The index just past the quoted string that opens at `start`, honouring
/// backslash escapes. An unterminated string runs to the end of the line.
fn quoted_end(line: &[u8], start: usize) -> usize {
    let mut at = start + 1;
    while at < line.len() {
        match line[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    line.len()
}

fn contains_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn ends_with_ignore_case(haystack: &[u8], suffix: &[u8]) -> bool {
    haystack.len() >= suffix.len() && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// Shows bytes as text: printable ASCII as is, a backslash doubled, and
/// every other byte as `\xNN`.
pub(crate) fn escape_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        match byte {
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(char::from(byte)),
            other => {
                let _ = write!(out, "\\x{other:02x}");
            }
        }
    }
    out
}

/// A short, safe description of raw response bytes for an error or a quirk.
///
/// It is the first protocol line of `raw` with literals and FETCH strings
/// removed, at most [`MAX_EXCERPT_CHARS`] characters long.
pub(crate) fn excerpt(raw: &[u8]) -> String {
    let mut scrubber = LineScrubber::default();
    let mut lines = Vec::new();
    scrubber.feed(raw, &mut lines);
    let first = lines
        .into_iter()
        .next()
        .or_else(|| scrubber.flush())
        .unwrap_or_default();
    if first.chars().count() > MAX_EXCERPT_CHARS {
        let mut cut: String = first.chars().take(MAX_EXCERPT_CHARS).collect();
        cut.push('…');
        cut
    } else {
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrub(chunks: &[&[u8]]) -> Vec<String> {
        let mut scrubber = LineScrubber::default();
        let mut lines = Vec::new();
        for chunk in chunks {
            scrubber.feed(chunk, &mut lines);
        }
        lines
    }

    #[test]
    fn plain_lines_pass_through_with_crlf_or_bare_lf() {
        let lines = scrub(&[b"* OK ready\r\nA1 OK done\n* BYE"]);
        assert_eq!(lines, ["* OK ready", "A1 OK done"]);
    }

    #[test]
    fn a_literal_is_replaced_by_its_length_and_the_line_continues() {
        let lines = scrub(&[b"* 1 FETCH (UID 7 BODY[] {12}\r\nSECRET\r\nBODY)\r\nA2 OK done\r\n"]);
        assert_eq!(lines, ["* 1 FETCH (UID 7 BODY[] {12}<12 bytes removed>)", "A2 OK done"]);
    }

    #[test]
    fn a_literal_split_over_many_reads_is_still_removed() {
        let lines = scrub(&[b"* 1 FETCH (BODY[] {1", b"0}\r", b"\nSEC", b"RET", b"-XY", b"Z)\r\n"]);
        assert_eq!(lines, ["* 1 FETCH (BODY[] {10}<10 bytes removed>)"]);
        assert!(!lines.concat().contains("SEC"));
    }

    #[test]
    fn literal_plus_minus_and_literal8_announcements_are_recognised() {
        assert_eq!(announced_literal(b"x {5+}"), Some(5));
        assert_eq!(announced_literal(b"x {5-}\r"), Some(5));
        assert_eq!(announced_literal(b"x ~{7}"), Some(7));
        assert_eq!(announced_literal(b"x {}"), None);
        assert_eq!(announced_literal(b"x {a}"), None);
        assert_eq!(announced_literal(b"x 5}"), None);
        assert_eq!(announced_literal(b"no literal"), None);
        assert_eq!(announced_literal(b"x {99999999999999999999999}"), None);
    }

    #[test]
    fn a_literal_inside_the_literal_text_does_not_confuse_the_framing() {
        // The body itself contains something that looks like an announcement
        // and a tagged line. Only the announced length counts.
        let body = b"{3}\r\nA1 OK fake\r\n";
        let mut wire = format!("* 1 FETCH (BODY[] {{{}}}\r\n", body.len()).into_bytes();
        wire.extend_from_slice(body);
        wire.extend_from_slice(b")\r\nA1 OK real\r\n");
        let lines = scrub(&[&wire]);
        assert_eq!(
            lines,
            [
                format!("* 1 FETCH (BODY[] {{{0}}}<{0} bytes removed>)", body.len()),
                "A1 OK real".into()
            ]
        );
    }

    #[test]
    fn quoted_strings_in_fetch_lines_are_removed_except_the_internal_date() {
        let lines = scrub(&[
            b"* 1 FETCH (UID 1 INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" BODY[] \"Subject: secret \\\" plan\")\r\n",
        ]);
        assert_eq!(
            lines,
            ["* 1 FETCH (UID 1 INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" BODY[] \"<removed>\")"]
        );
        // An unterminated quoted string is removed to the end of the line.
        let lines = scrub(&[b"* 1 FETCH (RFC822 \"never closed\r\n"]);
        assert_eq!(lines, ["* 1 FETCH (RFC822 \"<removed>\""]);
        // Quoted strings outside FETCH responses are folder names and the
        // like, and are kept.
        let lines = scrub(&[b"* LIST (\\HasNoChildren) \"/\" \"Sent Items\"\r\n"]);
        assert_eq!(lines, ["* LIST (\\\\HasNoChildren) \"/\" \"Sent Items\""]);
    }

    #[test]
    fn non_ascii_and_control_bytes_are_escaped() {
        assert_eq!(escape_bytes(b"Caf\xe9\x00\\"), "Caf\\xe9\\x00\\\\");
    }

    #[test]
    fn over_long_lines_are_cut_and_marked_but_their_literal_is_still_skipped() {
        let mut wire = vec![b'a'; MAX_LINE_BYTES + 500];
        wire.extend_from_slice(b" {6}\r\nSECRET tail\r\nnext\r\n");
        let lines = scrub(&[&wire]);
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].ends_with("<6 bytes removed><line cut>"),
            "{}",
            &lines[0][lines[0].len() - 60..]
        );
        assert!(!lines[0].contains("SECRET"));
        assert_eq!(lines[1], "next");
    }

    #[test]
    fn the_transcript_labels_directions_and_keeps_only_the_newest_lines() {
        let mut transcript = Transcript::default();
        transcript.received(b"* OK ready\r\n");
        transcript.note_client("M1 LOGIN <credentials removed>".into());
        transcript.sent(b"M2 EXAMINE {5}\r\n");
        transcript.sent(b"Inbox\r\n");
        let text = transcript.to_text();
        assert_eq!(
            text,
            "S: * OK ready\nC: M1 LOGIN <credentials removed>\nC: M2 EXAMINE {5}<5 bytes removed>\n"
        );
        assert_eq!(transcript.lines().count(), 3);
        assert_eq!(transcript.lines().next().map(|l| l.direction), Some(Direction::Server));

        for _ in 0..MAX_LINES {
            transcript.received(b"* 1 EXISTS\r\n");
        }
        assert_eq!(transcript.lines().count(), MAX_LINES);
        assert_eq!(transcript.dropped_lines(), 3);
        assert!(transcript.to_text().starts_with("# 3 earlier lines were dropped\n"));
    }

    #[test]
    fn excerpts_are_one_scrubbed_bounded_line() {
        assert_eq!(
            excerpt(b"* 1 FETCH (BODY[] {6}\r\nSECRET)\r\nA1 OK\r\n"),
            "* 1 FETCH (BODY[] {6}<6 bytes removed>)"
        );
        assert_eq!(excerpt(b"no line ending"), "no line ending");
        assert_eq!(excerpt(b""), "");
        // A literal that never completes still yields the start of the line.
        assert_eq!(
            excerpt(b"* 1 FETCH (BODY[] {400}\r\nSEC"),
            "* 1 FETCH (BODY[] {400}<400 bytes removed>"
        );
        let long = excerpt(&[b'z'; 5000]);
        assert_eq!(long.chars().count(), MAX_EXCERPT_CHARS + 1);
    }
}
