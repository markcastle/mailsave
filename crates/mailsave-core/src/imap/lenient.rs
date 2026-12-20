//! The tolerant parser: a second opinion on responses the strict one rejects.
//!
//! The protocol library parses IMAP strictly. That is right for almost
//! everything, but old servers send FETCH and LIST responses that break the
//! grammar in small ways while the data in them is perfectly usable:
//! `INTERNALDATE NIL`, a date that is not a date, a missing space between
//! two items, a NUL byte inside a message, a folder name in raw Latin-1.
//! When the library rejects a response it hands back the raw bytes, and this
//! module pulls the fields MailSave needs out of them (ADR 0001, items 3 and
//! 4 of "what the adapter must own").
//!
//! It is used only after the strict parser has rejected a response, never in
//! its place, so a well-behaved server is never affected by its leniency.
//!
//! # What it guarantees
//!
//! - **Message bytes are exact.** A body is taken from a literal, by its
//!   announced length. Nothing inside the literal is interpreted, so NUL
//!   bytes, bare line feeds and text that looks like protocol are all kept
//!   as they are (LG-3).
//! - **It cannot read out of bounds or loop.** Every step consumes input or
//!   stops, lengths are checked against what is left, and nesting is capped
//!   at [`MAX_NESTING`].
//! - **It says nothing rather than guess.** [`parse`] returns `None` for a
//!   response that is not a FETCH or LIST it can follow. The caller records
//!   a quirk and fails that one message or folder (LG-2).
//!
//! Values are returned as raw bytes. Interpreting them (is this date valid,
//! is this flag acceptable) is the caller's job, shared with the strict path.

/// How deeply parenthesised lists may nest before the parser gives up. Real
/// FETCH data MailSave asks for nests one level; this only bounds recursion
/// on hostile input.
const MAX_NESTING: usize = 32;

/// A response the tolerant parser understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lenient {
    /// `* n FETCH (...)`.
    Fetch(LenientFetch),
    /// `* LIST ...` or `* XLIST ...`.
    List(LenientList),
}

/// An `INTERNALDATE` value as found on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum RawDate {
    /// No `INTERNALDATE` item.
    #[default]
    Absent,
    /// `INTERNALDATE NIL`.
    Nil,
    /// The text of the value, without quotes. May or may not be a date.
    Text(Vec<u8>),
}

/// A `BODY[]` or `RFC822` value as found on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum RawBody {
    /// No body item.
    #[default]
    Absent,
    /// `BODY[] NIL`.
    Nil,
    /// The exact bytes of the message.
    Bytes(Vec<u8>),
}

/// The fields of a FETCH response that MailSave uses.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LenientFetch {
    /// The `UID` item, if present and numeric.
    pub uid: Option<u32>,
    /// The `FLAGS` item: each flag's bytes, or `None` if there is no item.
    pub flags: Option<Vec<Vec<u8>>>,
    /// The `INTERNALDATE` item.
    pub internal_date: RawDate,
    /// The `RFC822.SIZE` item, if present and numeric.
    pub rfc822_size: Option<u64>,
    /// The whole-message item (`BODY[]` or `RFC822`).
    pub body: RawBody,
}

/// Which listing command a LIST-shaped response belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListKind {
    /// `* LIST`.
    List,
    /// `* XLIST`, the pre-standard Gmail and Exchange form.
    Xlist,
}

/// The fields of a LIST or XLIST response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LenientList {
    /// Which command the response answers.
    pub kind: ListKind,
    /// The name attributes, such as `\Noselect`, as bytes.
    pub attributes: Vec<Vec<u8>>,
    /// The hierarchy delimiter, or `None` for `NIL`.
    pub delimiter: Option<u8>,
    /// The folder name exactly as sent, after removing quoting.
    pub name: Vec<u8>,
}

/// One parsed value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    /// A bare word: an atom, a number, `NIL`, a flag.
    Word(Vec<u8>),
    /// A quoted string or a literal, with quoting removed.
    Text(Vec<u8>),
    /// A parenthesised list.
    List(Vec<Value>),
}

impl Value {
    fn is_nil(&self) -> bool {
        matches!(self, Self::Word(word) if word.eq_ignore_ascii_case(b"NIL"))
    }

    /// The bytes of a word or string. `None` for a list.
    fn into_bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::Word(bytes) | Self::Text(bytes) => Some(bytes),
            Self::List(_) => None,
        }
    }

    fn as_number(&self) -> Option<u64> {
        match self {
            Self::Word(word) | Self::Text(word) => std::str::from_utf8(word).ok()?.parse().ok(),
            Self::List(_) => None,
        }
    }
}

/// Tries to read a rejected response as a FETCH or a LIST.
///
/// `raw` is one whole response as the protocol library returned it: the
/// line, any literals, and the line ending.
pub(crate) fn parse(raw: &[u8]) -> Option<Lenient> {
    let mut cursor = Cursor { input: raw, at: 0 };
    cursor.expect(b'*')?;
    cursor.skip_spaces();
    let first = cursor.word();
    if first.eq_ignore_ascii_case(b"LIST") {
        return parse_list(&mut cursor, ListKind::List).map(Lenient::List);
    }
    if first.eq_ignore_ascii_case(b"XLIST") {
        return parse_list(&mut cursor, ListKind::Xlist).map(Lenient::List);
    }
    // FETCH responses start with the message sequence number.
    if first.is_empty() || !first.iter().all(u8::is_ascii_digit) {
        return None;
    }
    cursor.skip_spaces();
    if !cursor.word().eq_ignore_ascii_case(b"FETCH") {
        return None;
    }
    parse_fetch(&mut cursor).map(Lenient::Fetch)
}

/// Finds a numeric response code such as `[UIDVALIDITY 0]` in a rejected
/// status line and returns its number.
///
/// Used for values the strict grammar refuses, the known case being a
/// UIDVALIDITY or UIDNEXT of zero. `name` is matched without regard to case.
pub(crate) fn code_number(raw: &[u8], name: &str) -> Option<u32> {
    let open = raw.iter().position(|&b| b == b'[')?;
    let close = open + raw[open..].iter().position(|&b| b == b']')?;
    number_in_code(&raw[open + 1..close], name)
}

/// Reads the number from the inside of a response code, `UIDVALIDITY 0`
/// without the brackets, if the code's name is `name`.
///
/// The strict parser hands an out-of-range code over as an unknown code
/// with exactly this text, rather than rejecting the line.
pub(crate) fn number_in_code(code: &[u8], name: &str) -> Option<u32> {
    let mut words = code.split(|&b| b == b' ').filter(|word| !word.is_empty());
    if !words.next()?.eq_ignore_ascii_case(name.as_bytes()) {
        return None;
    }
    std::str::from_utf8(words.next()?).ok()?.parse().ok()
}

fn parse_fetch(cursor: &mut Cursor<'_>) -> Option<LenientFetch> {
    cursor.skip_spaces();
    cursor.expect(b'(')?;
    let mut fetch = LenientFetch::default();
    loop {
        cursor.skip_spaces();
        if cursor.at_line_end() || cursor.peek() == Some(b')') {
            break;
        }
        let name = cursor.item_name().to_ascii_uppercase();
        if name.is_empty() {
            break;
        }
        cursor.skip_spaces();
        // If a value cannot be followed, stop and keep what was understood
        // so far: a body already extracted is still exact.
        let Some(value) = cursor.value(0) else { break };
        match name.as_slice() {
            b"UID" => fetch.uid = value.as_number().and_then(|n| u32::try_from(n).ok()),
            b"RFC822.SIZE" => fetch.rfc822_size = value.as_number(),
            b"FLAGS" => {
                if let Value::List(items) = value {
                    fetch.flags = Some(items.into_iter().filter_map(Value::into_bytes).collect());
                }
            }
            b"INTERNALDATE" => {
                fetch.internal_date = if value.is_nil() {
                    RawDate::Nil
                } else {
                    value.into_bytes().map_or(RawDate::Absent, RawDate::Text)
                };
            }
            // The whole message: BODY[] as requested, or RFC822 from servers
            // that answer with the older name.
            b"BODY[]" | b"RFC822" => {
                fetch.body = if value.is_nil() {
                    RawBody::Nil
                } else {
                    match value {
                        Value::Text(bytes) => RawBody::Bytes(bytes),
                        Value::Word(_) | Value::List(_) => RawBody::Absent,
                    }
                };
            }
            _ => {}
        }
    }
    Some(fetch)
}

fn parse_list(cursor: &mut Cursor<'_>, kind: ListKind) -> Option<LenientList> {
    cursor.skip_spaces();
    let Value::List(attributes) = cursor.value(0)? else {
        return None;
    };
    let attributes = attributes.into_iter().filter_map(Value::into_bytes).collect();
    cursor.skip_spaces();
    let delimiter = cursor.value(0)?;
    let delimiter = if delimiter.is_nil() {
        None
    } else {
        delimiter.into_bytes()?.first().copied()
    };
    cursor.skip_spaces();
    let name = match cursor.peek()? {
        b'"' | b'{' | b'~' => cursor.value(0)?.into_bytes()?,
        // An unquoted name runs to the end of the line. Strictly it is an
        // atom and ends at a space, but a server that sends raw 8-bit names
        // unquoted may well send spaces too.
        _ => {
            let name = cursor.rest_of_line();
            if name.is_empty() {
                return None;
            }
            name.to_vec()
        }
    };
    Some(LenientList {
        kind,
        attributes,
        delimiter,
        name,
    })
}

/// A position in the raw bytes. Every method either consumes input or
/// leaves the position alone; none can move past the end.
struct Cursor<'a> {
    input: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.at).copied()
    }

    fn rest(&self) -> &'a [u8] {
        self.input.get(self.at..).unwrap_or_default()
    }

    fn at_line_end(&self) -> bool {
        matches!(self.peek(), None | Some(b'\r' | b'\n'))
    }

    fn skip_spaces(&mut self) {
        while self.peek() == Some(b' ') {
            self.at += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        (self.peek() == Some(byte)).then(|| self.at += 1)
    }

    /// Consumes `count` bytes and returns them.
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let bytes = self.input.get(self.at..end)?;
        self.at = end;
        Some(bytes)
    }

    /// A bare word: everything up to a space, a parenthesis, a quote or the
    /// end of the line. May be empty.
    fn word(&mut self) -> &'a [u8] {
        let length = self
            .rest()
            .iter()
            .position(|b| matches!(b, b' ' | b'(' | b')' | b'"' | b'\r' | b'\n'))
            .unwrap_or(self.rest().len());
        self.take(length).unwrap_or_default()
    }

    /// A FETCH item name. Like a word, except that a `[...]` section may
    /// contain spaces and parentheses, as in
    /// `BODY[HEADER.FIELDS (DATE FROM)]`.
    fn item_name(&mut self) -> &'a [u8] {
        let rest = self.rest();
        let mut length = 0;
        while let Some(&byte) = rest.get(length) {
            match byte {
                b'[' => match rest[length..]
                    .iter()
                    .position(|&b| b == b']' || b == b'\r' || b == b'\n')
                {
                    Some(close) if rest[length + close] == b']' => length += close + 1,
                    _ => length += 1,
                },
                b' ' | b'(' | b')' | b'"' | b'\r' | b'\n' => break,
                _ => length += 1,
            }
        }
        self.take(length).unwrap_or_default()
    }

    /// The rest of the current line, without its line ending.
    fn rest_of_line(&mut self) -> &'a [u8] {
        let rest = self.rest();
        let length = rest
            .iter()
            .position(|b| matches!(b, b'\r' | b'\n'))
            .unwrap_or(rest.len());
        self.take(length).unwrap_or_default()
    }

    /// One value: a list, a quoted string, a literal or a bare word.
    fn value(&mut self, depth: usize) -> Option<Value> {
        match self.peek()? {
            b'(' => self.list(depth),
            b'"' => self.quoted().map(Value::Text),
            b'{' => self.literal().map(Value::Text),
            // `~{n}` is a binary literal (RFC 3516), framed the same way.
            b'~' if self.input.get(self.at + 1) == Some(&b'{') => {
                self.at += 1;
                self.literal().map(Value::Text)
            }
            _ => {
                let word = self.word();
                (!word.is_empty()).then(|| Value::Word(word.to_vec()))
            }
        }
    }

    fn list(&mut self, depth: usize) -> Option<Value> {
        if depth >= MAX_NESTING {
            return None;
        }
        self.expect(b'(')?;
        let mut items = Vec::new();
        loop {
            self.skip_spaces();
            if self.expect(b')').is_some() {
                return Some(Value::List(items));
            }
            items.push(self.value(depth + 1)?);
        }
    }

    /// A quoted string. A backslash makes the next byte literal (RFC 3501
    /// `quoted-specials`); any other byte, 8-bit ones included, is kept.
    fn quoted(&mut self) -> Option<Vec<u8>> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            match self.take(1)?[0] {
                b'"' => return Some(out),
                b'\\' => out.push(self.take(1)?[0]),
                // A quoted string cannot span lines; an unterminated one is
                // not understood.
                b'\r' | b'\n' => return None,
                other => out.push(other),
            }
        }
    }

    /// A literal: `{N}` (or `{N+}`), a line ending, then exactly N bytes.
    fn literal(&mut self) -> Option<Vec<u8>> {
        self.expect(b'{')?;
        let close = self.rest().iter().position(|&b| b == b'}')?;
        let digits = self.take(close)?;
        let digits = digits
            .strip_suffix(b"+")
            .or_else(|| digits.strip_suffix(b"-"))
            .unwrap_or(digits);
        self.expect(b'}')?;
        let length: usize = std::str::from_utf8(digits).ok()?.parse().ok()?;
        // CRLF, or a bare LF from servers that end lines that way.
        let _ = self.expect(b'\r');
        self.expect(b'\n')?;
        self.take(length).map(<[u8]>::to_vec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetch(raw: &[u8]) -> LenientFetch {
        match parse(raw) {
            Some(Lenient::Fetch(fetch)) => fetch,
            other => panic!("expected a FETCH, got {other:?}"),
        }
    }

    fn list(raw: &[u8]) -> LenientList {
        match parse(raw) {
            Some(Lenient::List(list)) => list,
            other => panic!("expected a LIST, got {other:?}"),
        }
    }

    fn flags(names: &[&str]) -> Option<Vec<Vec<u8>>> {
        Some(names.iter().map(|name| name.as_bytes().to_vec()).collect())
    }

    #[test]
    fn a_normal_fetch_response_is_read_in_full() {
        let raw = b"* 3 FETCH (UID 17 FLAGS (\\Seen $Label1) INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 4 BODY[] {4}\r\nbody)\r\n";
        assert_eq!(
            fetch(raw),
            LenientFetch {
                uid: Some(17),
                flags: flags(&["\\Seen", "$Label1"]),
                internal_date: RawDate::Text(b"01-Feb-2020 12:34:56 +0100".to_vec()),
                rfc822_size: Some(4),
                body: RawBody::Bytes(b"body".to_vec()),
            }
        );
    }

    #[test]
    fn internaldate_nil_and_garbage_dates_are_reported_as_found() {
        // Quirks corpus cases 03 and 02.
        let nil = fetch(b"* 1 FETCH (UID 1 FLAGS () INTERNALDATE NIL RFC822.SIZE 30 BODY[] {2}\r\nok)\r\n");
        assert_eq!(nil.internal_date, RawDate::Nil);
        assert_eq!(nil.flags, flags(&[]));
        assert_eq!(nil.body, RawBody::Bytes(b"ok".to_vec()));
        let bad = fetch(b"* 1 FETCH (UID 1 INTERNALDATE \"31-Foo-2020 99:00:00 +0000\")\r\n");
        assert_eq!(bad.internal_date, RawDate::Text(b"31-Foo-2020 99:00:00 +0000".to_vec()));
        let lowercase_nil = fetch(b"* 1 fetch (uid 1 internaldate nil)\r\n");
        assert_eq!(lowercase_nil.internal_date, RawDate::Nil);
        assert_eq!(lowercase_nil.uid, Some(1));
        // A list is not a date.
        let list_date = fetch(b"* 1 FETCH (INTERNALDATE (a b) UID 2)\r\n");
        assert_eq!(list_date.internal_date, RawDate::Absent);
        assert_eq!(list_date.uid, Some(2));
    }

    #[test]
    fn a_missing_space_between_items_is_tolerated() {
        // Quirks corpus case 06.
        let raw = b"* 1 FETCH (UID 1 FLAGS (\\Seen)INTERNALDATE \"01-Feb-2020 12:34:56 +0100\" RFC822.SIZE 30 BODY[] {4}\r\nbody)\r\n";
        let parsed = fetch(raw);
        assert_eq!(parsed.flags, flags(&["\\Seen"]));
        assert_eq!(
            parsed.internal_date,
            RawDate::Text(b"01-Feb-2020 12:34:56 +0100".to_vec())
        );
        assert_eq!(parsed.rfc822_size, Some(30));
        assert_eq!(parsed.body, RawBody::Bytes(b"body".to_vec()));
    }

    #[test]
    fn body_bytes_are_exact_whatever_they_contain() {
        // NUL, bare LF, lone CR, 8-bit bytes, a parenthesis, a fake literal
        // announcement and a fake tagged line (cases 10 and 11).
        let body: &[u8] = b"a\0b\nc\rd\xff\xfe) {3}\r\nM1 OK fake\r\n* BYE";
        let mut raw = format!("* 1 FETCH (UID 9 BODY[] {{{}}}\r\n", body.len()).into_bytes();
        raw.extend_from_slice(body);
        raw.extend_from_slice(b" FLAGS (\\Answered))\r\n");
        let parsed = fetch(&raw);
        assert_eq!(parsed.body, RawBody::Bytes(body.to_vec()));
        assert_eq!(parsed.uid, Some(9));
        // Items after the literal are still read.
        assert_eq!(parsed.flags, flags(&["\\Answered"]));
    }

    #[test]
    fn bare_lf_after_a_literal_announcement_and_literal_variants_work() {
        // Case 12: LF-only line endings.
        assert_eq!(
            fetch(b"* 1 FETCH (BODY[] {2}\nhi)\n").body,
            RawBody::Bytes(b"hi".to_vec())
        );
        // Non-synchronising and binary literal forms.
        assert_eq!(
            fetch(b"* 1 FETCH (BODY[] {2+}\r\nhi)\r\n").body,
            RawBody::Bytes(b"hi".to_vec())
        );
        assert_eq!(
            fetch(b"* 1 FETCH (BODY[] ~{2}\r\nhi)\r\n").body,
            RawBody::Bytes(b"hi".to_vec())
        );
        // The older item name.
        assert_eq!(
            fetch(b"* 1 FETCH (RFC822 {2}\r\nhi)\r\n").body,
            RawBody::Bytes(b"hi".to_vec())
        );
        // A short body sent as a quoted string.
        assert_eq!(
            fetch(b"* 1 FETCH (BODY[] \"a \\\"b\\\" \\\\\")\r\n").body,
            RawBody::Bytes(b"a \"b\" \\".to_vec())
        );
        // An empty literal is an empty message, not a missing one.
        assert_eq!(
            fetch(b"* 1 FETCH (BODY[] {0}\r\n)\r\n").body,
            RawBody::Bytes(Vec::new())
        );
    }

    #[test]
    fn body_nil_and_non_string_bodies_are_not_bytes() {
        // Case 16.
        assert_eq!(fetch(b"* 1 FETCH (UID 1 BODY[] NIL)\r\n").body, RawBody::Nil);
        assert_eq!(fetch(b"* 1 FETCH (UID 1 BODY[] 42)\r\n").body, RawBody::Absent);
        assert_eq!(fetch(b"* 1 FETCH (UID 1 BODY[] (a))\r\n").body, RawBody::Absent);
        assert_eq!(fetch(b"* 1 FETCH (UID 1)\r\n").body, RawBody::Absent);
    }

    #[test]
    fn unknown_items_and_sections_are_skipped() {
        let raw = b"* 1 FETCH (MODSEQ (12345) BODY[HEADER.FIELDS (DATE FROM)] {3}\r\nx\r\n X-GM-LABELS (\"a b\" (nested (deep))) UID 5 ENVELOPE NIL BODY[1]<0> \"part\")\r\n";
        let parsed = fetch(raw);
        assert_eq!(parsed.uid, Some(5));
        // A partial section is not the whole message.
        assert_eq!(parsed.body, RawBody::Absent);
    }

    #[test]
    fn a_truncated_literal_keeps_what_came_before_it() {
        // The announced length is longer than what is there (case 13 shape).
        let parsed = fetch(b"* 1 FETCH (UID 4 BODY[] {400}\r\nshort");
        assert_eq!(parsed.uid, Some(4));
        assert_eq!(parsed.body, RawBody::Absent);
        // A literal length too large for the platform cannot be allocated or read.
        let parsed = fetch(b"* 1 FETCH (UID 4 BODY[] {99999999999999999999999}\r\nx)\r\n");
        assert_eq!(parsed.body, RawBody::Absent);
        // Garbage in the literal length.
        assert_eq!(fetch(b"* 1 FETCH (UID 4 BODY[] {x}\r\nx)\r\n").body, RawBody::Absent);
        // No line ending after the announcement.
        assert_eq!(fetch(b"* 1 FETCH (UID 4 BODY[] {1}x)\r\n").body, RawBody::Absent);
        // An unterminated quoted string, and one cut by the line ending.
        assert_eq!(fetch(b"* 1 FETCH (UID 4 BODY[] \"abc").body, RawBody::Absent);
        assert_eq!(fetch(b"* 1 FETCH (UID 4 BODY[] \"abc\r\n\")\r\n").body, RawBody::Absent);
        assert_eq!(fetch(b"* 1 FETCH (UID 4 BODY[] \"abc\\").body, RawBody::Absent);
    }

    #[test]
    fn odd_numbers_and_shapes_do_not_become_values() {
        assert_eq!(
            fetch(b"* 1 FETCH (UID abc RFC822.SIZE -1)\r\n"),
            LenientFetch::default()
        );
        assert_eq!(fetch(b"* 1 FETCH (UID 99999999999)\r\n").uid, None);
        assert_eq!(fetch(b"* 1 FETCH (UID (1))\r\n").uid, None);
        assert_eq!(fetch(b"* 1 FETCH (RFC822.SIZE \"12\")\r\n").rfc822_size, Some(12));
        // FLAGS that is not a list is ignored.
        assert_eq!(
            fetch(b"* 1 FETCH (FLAGS \\Seen UID 3)\r\n"),
            LenientFetch {
                uid: Some(3),
                ..Default::default()
            }
        );
        // A nested list inside FLAGS is dropped, the plain flags are kept.
        assert_eq!(
            fetch(b"* 1 FETCH (FLAGS (\\Seen (x) \"quoted\"))\r\n").flags,
            flags(&["\\Seen", "quoted"])
        );
        // Empty parentheses and stray closing ones.
        assert_eq!(fetch(b"* 1 FETCH ()\r\n"), LenientFetch::default());
        assert_eq!(fetch(b"* 1 FETCH (UID 1 \"oops\")\r\n").uid, Some(1));
        // An unbalanced bracket in an item name does not swallow the line.
        assert_eq!(fetch(b"* 1 FETCH (X[ 1 UID 8)\r\n").uid, Some(8));
        assert_eq!(fetch(b"* 1 FETCH (X[\r\n").uid, None);
    }

    #[test]
    fn deep_nesting_is_refused_without_overflowing_the_stack() {
        let mut raw = b"* 1 FETCH (UID 2 X ".to_vec();
        raw.extend(std::iter::repeat_n(b'(', 100_000));
        let parsed = fetch(&raw);
        assert_eq!(parsed.uid, Some(2));
    }

    #[test]
    fn things_that_are_not_fetch_or_list_are_not_understood() {
        for raw in [
            &b""[..],
            b"M1 OK done\r\n",
            b"* OK [UIDVALIDITY 0] zero\r\n",
            b"* XSERVERINFO load=0.5 (busy)\r\n",
            b"* 1 XWEIRD foo bar\r\n",
            b"* 1 EXISTS\r\n",
            b"* FETCH (UID 1)\r\n",
            b"* 1 FETCH UID 1\r\n",
            b"*",
            b"* LIST\r\n",
            b"* LIST \\Noselect \"/\" x\r\n",
            b"* LIST (\\Noselect)\r\n",
            b"* LIST (\\Noselect) \"/\"\r\n",
            b"* LIST (\\Noselect) (a) x\r\n",
            b"* LIST (\\Noselect) \"/\" \"unterminated\r\n",
        ] {
            assert_eq!(parse(raw), None, "{}", raw.escape_ascii());
        }
    }

    #[test]
    fn list_names_keep_their_exact_bytes() {
        // Cases 07 and 08: Latin-1 in a quoted string and as an atom.
        let quoted = list(b"* LIST (\\HasNoChildren) \"/\" \"Caf\xe9\"\r\n");
        assert_eq!(quoted.name, b"Caf\xe9");
        assert_eq!(quoted.delimiter, Some(b'/'));
        assert_eq!(quoted.attributes, vec![b"\\HasNoChildren".to_vec()]);
        assert_eq!(quoted.kind, ListKind::List);
        let atom = list(b"* LIST (\\HasNoChildren) \"/\" Caf\xe9\r\n");
        assert_eq!(atom.name, b"Caf\xe9");
        // Case 21: raw UTF-8.
        assert_eq!(list(b"* LIST () \"/\" \"Caf\xc3\xa9\"\r\n").name, "Café".as_bytes());
        // Escapes inside a quoted name, and a backslash delimiter.
        let escaped = list(b"* LIST () \"\\\\\" \"a\\\"b\\\\c\"\r\n");
        assert_eq!(escaped.name, b"a\"b\\c");
        assert_eq!(escaped.delimiter, Some(b'\\'));
        // A name sent as a literal, which may contain anything.
        assert_eq!(list(b"* LIST () \".\" {5}\r\na\"b\r\n\r\n").name, b"a\"b\r\n");
        assert_eq!(list(b"* LIST () \".\" ~{2}\r\nab\r\n").name, b"ab");
        // An unquoted name with spaces runs to the end of the line.
        assert_eq!(list(b"* LIST () \"/\" Sent Items\r\n").name, b"Sent Items");
        assert_eq!(list(b"* LIST () \"/\" INBOX").name, b"INBOX");
    }

    #[test]
    fn list_delimiters_and_attributes_are_read_tolerantly() {
        // Case 17: NIL delimiter.
        let flat = list(b"* LIST (\\Noselect \\HasChildren) NIL \"Archive\"\r\n");
        assert_eq!(flat.delimiter, None);
        assert_eq!(flat.attributes.len(), 2);
        assert_eq!(list(b"* list () nil x\r\n").delimiter, None);
        // An empty quoted delimiter and an unquoted one.
        assert_eq!(list(b"* LIST () \"\" x\r\n").delimiter, None);
        assert_eq!(list(b"* LIST () / x\r\n").delimiter, Some(b'/'));
        // Extra spaces.
        assert_eq!(list(b"*  LIST  ( \\A  \\B )  \"/\"  x\r\n").attributes.len(), 2);
        // XLIST, as Gmail and old Exchange send it.
        let xlist = list(b"* XLIST (\\HasNoChildren \\Sent) \"/\" \"[Gmail]/Sent Mail\"\r\n");
        assert_eq!(xlist.kind, ListKind::Xlist);
        assert_eq!(xlist.name, b"[Gmail]/Sent Mail");
        // A nested list among the attributes is dropped.
        assert_eq!(list(b"* LIST (\\A (x)) \"/\" y\r\n").attributes, vec![b"\\A".to_vec()]);
    }

    #[test]
    fn numeric_codes_are_found_in_rejected_status_lines() {
        assert_eq!(code_number(b"* OK [UIDVALIDITY 0] zero\r\n", "UIDVALIDITY"), Some(0));
        assert_eq!(code_number(b"* OK [uidnext 0] zero\r\n", "UIDNEXT"), Some(0));
        assert_eq!(
            code_number(b"* OK [UIDVALIDITY  42] spaced\r\n", "UIDVALIDITY"),
            Some(42)
        );
        assert_eq!(code_number(b"* OK [UIDNEXT 5] x\r\n", "UIDVALIDITY"), None);
        assert_eq!(code_number(b"* OK [UIDVALIDITY] x\r\n", "UIDVALIDITY"), None);
        assert_eq!(code_number(b"* OK [UIDVALIDITY abc] x\r\n", "UIDVALIDITY"), None);
        assert_eq!(
            code_number(b"* OK [UIDVALIDITY 99999999999] x\r\n", "UIDVALIDITY"),
            None
        );
        assert_eq!(code_number(b"* OK no code\r\n", "UIDVALIDITY"), None);
        assert_eq!(
            code_number(b"* OK [UIDVALIDITY 1 never closed\r\n", "UIDVALIDITY"),
            None
        );
        assert_eq!(code_number(b"* OK [] x\r\n", "UIDVALIDITY"), None);
        assert_eq!(number_in_code(b"UIDVALIDITY 0", "uidvalidity"), Some(0));
        assert_eq!(number_in_code(b"UIDNEXT 0", "UIDVALIDITY"), None);
        assert_eq!(number_in_code(b"", "UIDVALIDITY"), None);
    }
}
