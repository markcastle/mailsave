//! Hostile but legal synthetic messages (spec LG-3). All content is invented.

/// A named synthetic message.
pub struct Msg {
    pub name: &'static str,
    pub bytes: Vec<u8>,
}

fn crlf(s: &str) -> Vec<u8> {
    s.replace('\n', "\r\n").into_bytes()
}

/// The corpus used for the exact-bytes tests.
pub fn corpus() -> Vec<Msg> {
    let mut v = Vec::new();

    v.push(Msg {
        name: "plain_crlf",
        bytes: crlf(
            "From: Alice <alice@example.test>\nTo: Bob <bob@example.test>\nSubject: plain\nDate: Mon, 01 Jan 2024 10:00:00 +0000\nMessage-ID: <plain@example.test>\n\nHello Bob.\n",
        ),
    });

    v.push(Msg {
        name: "bare_lf",
        bytes: b"From: a@example.test\nSubject: bare LF only\n\nline one\nline two\n".to_vec(),
    });

    let mut mixed = crlf("From: a@example.test\nSubject: mixed endings\n\n");
    mixed.extend_from_slice(b"crlf line\r\nlf line\nlone cr\rend\r\n");
    v.push(Msg {
        name: "mixed_endings",
        bytes: mixed,
    });

    let mut nul = crlf("From: a@example.test\nSubject: has NUL\n\n");
    nul.extend_from_slice(b"before\0after\r\n");
    v.push(Msg {
        name: "nul_byte",
        bytes: nul,
    });

    let mut eight = b"From: a@example.test\r\nSubject: caf".to_vec();
    eight.extend_from_slice(&[0xE9, b' ', 0xFF, 0xFE, b' ', 0xC3, 0xA9]); // latin-1, junk, utf-8
    eight.extend_from_slice(b"\r\n\r\nbody\r\n");
    v.push(Msg {
        name: "eight_bit_header",
        bytes: eight,
    });

    v.push(Msg {
        name: "no_final_newline",
        bytes: b"From: a@example.test\r\nSubject: no final newline\r\n\r\nlast line".to_vec(),
    });

    let mut long = crlf("From: a@example.test\nSubject: long line\n\n");
    long.extend(std::iter::repeat_n(b'x', 200_000));
    long.extend_from_slice(b"\r\n");
    v.push(Msg {
        name: "long_line_200k",
        bytes: long,
    });

    v
}

/// A large ASCII message of exactly `size` bytes with CRLF lines.
pub fn large(size: usize) -> Vec<u8> {
    let mut m = b"From: big@example.test\r\nSubject: large\r\n\r\n".to_vec();
    let line = b"0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz\r\n";
    while m.len() + line.len() <= size {
        m.extend_from_slice(line);
    }
    while m.len() < size {
        m.push(b'.');
    }
    m
}
