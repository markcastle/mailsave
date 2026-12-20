//! Modified UTF-7, the encoding IMAP uses for folder names.
//!
//! RFC 3501 section 5.1.3: printable ASCII stands for itself, `&` is written
//! `&-`, and everything else is written as `&`, then the text as UTF-16BE in
//! a base64 variant (`,` instead of `/`, no `=` padding), then `-`. So the
//! folder `Entwürfe` travels as `Entw&APw-rfe`.
//!
//! No helper for this exists in the IMAP library MailSave uses (ADR 0001),
//! so it lives here. Two rules shape the API:
//!
//! - **Decoding never decides identity.** A folder is identified by the
//!   bytes the server sent ([`crate::archive::FolderWireName`]). [`decode`]
//!   only produces a name for people, and returns an error for anything that
//!   is not well-formed so the caller can fall back to a lossy display name
//!   (specification LG-6).
//! - **Encoding is strict.** [`encode`] is for names a person typed for a
//!   destination and always produces canonical output that any server
//!   accepts ("tolerant reader, strict writer").

use std::fmt;

/// The alphabet of modified base64: standard base64 with `,` for `/`.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

/// Why bytes are not well-formed modified UTF-7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Utf7Error {
    /// A byte outside printable ASCII appeared outside a `&...-` section.
    /// The name is probably raw UTF-8 or a legacy 8-bit encoding.
    RawByte {
        /// Where in the input.
        at: usize,
    },
    /// A `&` section was not closed with `-`.
    UnterminatedShift {
        /// Where the section starts.
        at: usize,
    },
    /// A `&...-` section contains a character that is not modified base64,
    /// or leaves bits over that are not zero.
    InvalidBase64 {
        /// Where the section starts.
        at: usize,
    },
    /// The section's base64 does not decode to whole, valid UTF-16.
    InvalidUtf16 {
        /// Where the section starts.
        at: usize,
    },
}

impl fmt::Display for Utf7Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RawByte { at } => write!(f, "byte {at} is not printable ASCII"),
            Self::UnterminatedShift { at } => write!(f, "the encoded section starting at byte {at} is never closed"),
            Self::InvalidBase64 { at } => write!(f, "the encoded section starting at byte {at} is not valid base64"),
            Self::InvalidUtf16 { at } => write!(f, "the encoded section starting at byte {at} is not valid UTF-16"),
        }
    }
}

impl std::error::Error for Utf7Error {}

/// Decodes a modified UTF-7 folder name to text.
///
/// Accepts every well-formed name, including ones a strict encoder would
/// have written differently (for example printable ASCII inside a `&...-`
/// section). ASCII control characters outside a section are passed through,
/// because old servers send them and the result is only for display.
///
/// # Errors
///
/// [`Utf7Error`] says what is malformed and where. The caller keeps the wire
/// bytes regardless and shows a lossy name instead.
pub fn decode(wire: &[u8]) -> Result<String, Utf7Error> {
    let mut out = String::with_capacity(wire.len());
    let mut at = 0;
    while at < wire.len() {
        let byte = wire[at];
        if byte >= 0x80 {
            return Err(Utf7Error::RawByte { at });
        }
        if byte != b'&' {
            out.push(char::from(byte));
            at += 1;
            continue;
        }
        let start = at;
        let end = wire[start + 1..]
            .iter()
            .position(|&b| b == b'-')
            .map(|offset| start + 1 + offset)
            .ok_or(Utf7Error::UnterminatedShift { at: start })?;
        let section = &wire[start + 1..end];
        if section.is_empty() {
            out.push('&');
        } else {
            decode_section(section, start, &mut out)?;
        }
        at = end + 1;
    }
    Ok(out)
}

/// Decodes the base64 between `&` and `-` and appends the text to `out`.
fn decode_section(section: &[u8], start: usize, out: &mut String) -> Result<(), Utf7Error> {
    let mut units: Vec<u16> = Vec::with_capacity(section.len() * 3 / 8 + 1);
    let mut bits: u32 = 0;
    let mut bit_count = 0;
    for &byte in section {
        let value = ALPHABET
            .iter()
            .position(|&symbol| symbol == byte)
            .ok_or(Utf7Error::InvalidBase64 { at: start })?;
        // `value` is below 64, so the conversion cannot lose anything.
        bits = (bits << 6) | u32::try_from(value).unwrap_or(0);
        bit_count += 6;
        if bit_count >= 16 {
            bit_count -= 16;
            units.push(u16::try_from((bits >> bit_count) & 0xffff).unwrap_or(0));
            bits &= (1 << bit_count) - 1;
        }
    }
    // What is left must be padding: fewer than six bits, all zero. Six or
    // more would mean a whole base64 character carried no data.
    if bit_count >= 6 || bits != 0 {
        return Err(Utf7Error::InvalidBase64 { at: start });
    }
    for unit in char::decode_utf16(units) {
        out.push(unit.map_err(|_| Utf7Error::InvalidUtf16 { at: start })?);
    }
    Ok(())
}

/// Encodes text as a canonical modified UTF-7 folder name.
///
/// Printable ASCII is copied, `&` becomes `&-`, and each run of other
/// characters becomes one `&...-` section. The output is pure ASCII, and
/// [`decode`] returns the original text for it.
#[must_use]
pub fn encode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut pending: Vec<u16> = Vec::new();
    for character in text.chars() {
        if matches!(character, ' '..='~') {
            flush_section(&mut pending, &mut out);
            if character == '&' {
                out.extend_from_slice(b"&-");
            } else {
                // The range above is ASCII, so this is one byte.
                out.push(character as u8);
            }
        } else {
            let mut buffer = [0u16; 2];
            pending.extend_from_slice(character.encode_utf16(&mut buffer));
        }
    }
    flush_section(&mut pending, &mut out);
    out
}

/// Writes the pending UTF-16 units as one `&...-` section and clears them.
fn flush_section(pending: &mut Vec<u16>, out: &mut Vec<u8>) {
    if pending.is_empty() {
        return;
    }
    out.push(b'&');
    let mut bits: u32 = 0;
    let mut bit_count = 0;
    for &unit in pending.iter() {
        bits = (bits << 16) | u32::from(unit);
        bit_count += 16;
        while bit_count >= 6 {
            bit_count -= 6;
            out.push(ALPHABET[((bits >> bit_count) & 0x3f) as usize]);
        }
        bits &= (1 << bit_count) - 1;
    }
    if bit_count > 0 {
        out.push(ALPHABET[((bits << (6 - bit_count)) & 0x3f) as usize]);
    }
    out.push(b'-');
    pending.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (text, wire) pairs that must round-trip in both directions.
    const PAIRS: &[(&str, &str)] = &[
        ("", ""),
        ("INBOX", "INBOX"),
        ("Sent Items", "Sent Items"),
        ("Tom & Jerry", "Tom &- Jerry"),
        ("&", "&-"),
        // RFC 3501 section 5.1.3: mixed English, Chinese and Japanese.
        ("~peter/mail/台北/日本語", "~peter/mail/&U,BTFw-/&ZeVnLIqe-"),
        // RFC 2060 section 5.1.3 example.
        ("~peter/mail/日本語/台北", "~peter/mail/&ZeVnLIqe-/&U,BTFw-"),
        ("Entwürfe", "Entw&APw-rfe"),
        ("Café", "Caf&AOk-"),
        ("été", "&AOk-t&AOk-"),
        ("Отправленные", "&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-"),
        // One, two and three UTF-16 units exercise every padding length.
        ("é", "&AOk-"),
        ("éé", "&AOkA6Q-"),
        ("ééé", "&AOkA6QDp-"),
        // A character outside the Basic Multilingual Plane (surrogate pair).
        ("😀 mail", "&2D3eAA- mail"),
        // Control characters are not printable, so they are encoded.
        ("a\tb", "a&AAk-b"),
        ("x&é", "x&-&AOk-"),
    ];

    #[test]
    fn encodes_the_known_examples() {
        for (text, wire) in PAIRS {
            assert_eq!(String::from_utf8(encode(text)).unwrap(), *wire, "encoding {text:?}");
        }
    }

    #[test]
    fn decodes_the_known_examples() {
        for (text, wire) in PAIRS {
            assert_eq!(decode(wire.as_bytes()).as_deref(), Ok(*text), "decoding {wire:?}");
        }
    }

    #[test]
    fn rfc_3501_does_not_end_a_section_early() {
        // RFC 3501: "&Jjo!" is not a shift sequence end; the section runs to
        // the next "-". Here "!" is not base64, so the name is invalid.
        assert_eq!(decode(b"&Jjo!"), Err(Utf7Error::UnterminatedShift { at: 0 }));
        assert_eq!(decode(b"&Jjo!-"), Err(Utf7Error::InvalidBase64 { at: 0 }));
        // The RFC's own example of a correct name with a literal "&".
        assert_eq!(decode(b"&Jjo-!").as_deref(), Ok("\u{263a}!"));
    }

    #[test]
    fn accepts_well_formed_but_non_canonical_input() {
        // Printable ASCII inside a section: a strict encoder would not write
        // this, but it decodes without ambiguity.
        assert_eq!(decode(b"&AEEAQg-").as_deref(), Ok("AB"));
        // Two adjacent sections.
        assert_eq!(decode(b"&AOk-&AOk-").as_deref(), Ok("éé"));
        // Raw control characters are passed through for display.
        assert_eq!(decode(b"a\tb").as_deref(), Ok("a\tb"));
    }

    #[test]
    fn rejects_malformed_input_and_says_where() {
        // The cases from the quirks corpus (case 09).
        assert_eq!(decode(b"&AOk"), Err(Utf7Error::UnterminatedShift { at: 0 }));
        assert_eq!(decode(b"Bad&-x&Jjo!-"), Err(Utf7Error::InvalidBase64 { at: 6 }));
        // Raw 8-bit bytes: Latin-1 and UTF-8 (cases 07, 08 and 21).
        assert_eq!(decode(b"Caf\xe9"), Err(Utf7Error::RawByte { at: 3 }));
        assert_eq!(decode("Café".as_bytes()), Err(Utf7Error::RawByte { at: 3 }));
        // Standard base64's "/" is not in the modified alphabet.
        assert_eq!(decode(b"&U/BTFw-"), Err(Utf7Error::InvalidBase64 { at: 0 }));
        // Padding characters are not allowed.
        assert_eq!(decode(b"&AOk=-"), Err(Utf7Error::InvalidBase64 { at: 0 }));
        // Left-over bits that are not zero.
        assert_eq!(decode(b"&AOl-"), Err(Utf7Error::InvalidBase64 { at: 0 }));
        // A whole extra base64 character that carries no data.
        assert_eq!(decode(b"&AOkA-"), Err(Utf7Error::InvalidBase64 { at: 0 }));
        // Too short to hold one UTF-16 unit.
        assert_eq!(decode(b"&AA-"), Err(Utf7Error::InvalidBase64 { at: 0 }));
        assert_eq!(decode(b"&A-"), Err(Utf7Error::InvalidBase64 { at: 0 }));
        // A lone high surrogate, and a lone low surrogate.
        assert_eq!(decode(b"&2D0-"), Err(Utf7Error::InvalidUtf16 { at: 0 }));
        assert_eq!(decode(b"x&3gA-"), Err(Utf7Error::InvalidUtf16 { at: 1 }));
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            Utf7Error::RawByte { at: 3 }.to_string(),
            "byte 3 is not printable ASCII"
        );
        assert!(
            Utf7Error::UnterminatedShift { at: 0 }
                .to_string()
                .contains("never closed")
        );
        assert!(Utf7Error::InvalidBase64 { at: 0 }.to_string().contains("base64"));
        assert!(Utf7Error::InvalidUtf16 { at: 0 }.to_string().contains("UTF-16"));
    }

    #[test]
    fn every_scalar_value_class_round_trips() {
        let samples = [
            "plain",
            "tab\tand\nnewline",
            "\u{7f}",
            "\u{80}\u{ff}",
            "\u{fffd}",
            "\u{10000}\u{10ffff}",
            "mixed-ü-&-😀-end",
            "&&&",
            "---",
        ];
        for text in samples {
            let wire = encode(text);
            assert!(
                wire.iter().all(|b| (0x20..=0x7e).contains(b)),
                "{text:?} must encode to printable ASCII"
            );
            assert_eq!(decode(&wire).as_deref(), Ok(text));
        }
    }
}
