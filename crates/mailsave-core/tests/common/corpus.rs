//! The synthetic mailbox of acceptance test A02, and a way to put it on a
//! real server that does not go through MailSave.
//!
//! # The corpus
//!
//! [`corpus`] builds the same mailbox every time from a fixed seed: more
//! than 1,000 messages in nested, empty and Unicode-named folders, with
//! everything A02 lists:
//!
//! - repeated `Message-ID`s on different messages;
//! - identical bytes twice in one folder and in several folders;
//! - multipart messages with binary attachments;
//! - read, unread, flagged, answered, deleted messages and keywords;
//! - odd but legal bytes: bare LF line ends, a NUL byte, raw 8-bit header
//!   bytes, no final newline, a line of 5,000 characters;
//! - a few large messages (1 to 5 MiB).
//!
//! All of it is made up. No real address, name or message is in it.
//!
//! # The loader
//!
//! [`RawImap`] is a few dozen lines of IMAP over `std::net::TcpStream`:
//! `LOGIN`, `CREATE`, `APPEND`, `STORE`, `EXPUNGE`, and a fetch that reads
//! literals by their length. It shares no code with MailSave's adapter, so
//! what it puts on the server, and what it reads back as the "truth" to
//! compare an archive with, is known independently of the code under test.
//!
//! One thing a test must know: Dovecot does not store every message byte
//! for byte. On delivery it turns a bare LF into CRLF and a NUL into 0x80
//! (seen with 2.3.21; recorded in `docs/COMPATIBILITY.md`). So for those
//! few messages the expected bytes are "what the server returns on an
//! independent raw fetch", not what was sent, and the tests check both
//! facts: that only those messages differ, and how.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// One message of the corpus.
#[derive(Debug, Clone)]
pub struct CorpusMessage {
    pub bytes: Vec<u8>,
    /// System flags and keywords, as they are written in an `APPEND`.
    pub flags: Vec<&'static str>,
    /// The internal date as seconds since 1970, UTC.
    pub internal_date: i64,
    /// True if the server is expected to store other bytes than these
    /// (bare LF or NUL; see the module notes).
    pub server_rewrites: bool,
}

/// One folder of the corpus.
#[derive(Debug, Clone)]
pub struct CorpusFolder {
    /// The name as people read it, which is what MailSave should show.
    pub display_name: &'static str,
    /// The name as it goes on the wire: modified UTF-7, written out by
    /// hand here so that it does not depend on MailSave's encoder.
    pub wire_name: &'static str,
    pub messages: Vec<CorpusMessage>,
}

/// A tiny deterministic random number generator (splitmix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| (self.next() >> 24) as u8).collect()
    }
}

const WORDS: &[&str] = &[
    "harbour", "lantern", "meadow", "quartz", "willow", "ember", "copper", "thistle", "orchard", "pebble", "saffron",
    "juniper", "marble", "cobalt", "velvet", "amber",
];

fn sentence(rng: &mut Rng, words: usize) -> String {
    (0..words)
        .map(|_| WORDS[rng.below(WORDS.len() as u64) as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// (year, month 1-12, day, hour, minute, second) of a UTC instant.
fn civil(seconds: i64) -> (i64, usize, i64, i64, i64, i64) {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month as usize, day, rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The instant in the form `APPEND` takes: `01-Feb-2020 12:34:56 +0000`.
pub fn imap_date(seconds: i64) -> String {
    let (year, month, day, hour, minute, second) = civil(seconds);
    format!(
        "{day:02}-{}-{year:04} {hour:02}:{minute:02}:{second:02} +0000",
        MONTHS[month - 1]
    )
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for (index, chunk) in bytes.chunks(3).enumerate() {
        if index > 0 && index % 19 == 0 {
            out.push_str("\r\n");
        }
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn headers(rng: &mut Rng, folder: &str, number: usize, message_id: &str, date: i64) -> String {
    let (year, month, day, hour, minute, second) = civil(date);
    format!(
        "From: sender{}@example.test\r\nTo: reader@example.test\r\nSubject: {} ({folder} {number})\r\n\
         Date: {day} {} {year} {hour:02}:{minute:02}:{second:02} +0000\r\nMessage-ID: <{message_id}>\r\n",
        rng.below(40),
        sentence(rng, 4),
        MONTHS[month - 1],
    )
}

fn flags(rng: &mut Rng) -> Vec<&'static str> {
    let mut flags = Vec::new();
    for (percent, flag) in [
        (60, "\\Seen"),
        (10, "\\Flagged"),
        (10, "\\Answered"),
        (2, "\\Draft"),
        (3, "\\Deleted"),
        (8, "$Label1"),
        (5, "$Forwarded"),
        (4, "NonJunk"),
    ] {
        if rng.chance(percent) {
            flags.push(flag);
        }
    }
    flags
}

fn ordinary(rng: &mut Rng, folder: &str, number: usize) -> CorpusMessage {
    let date = 1_420_070_400 + rng.below(360_000_000) as i64;
    let id = format!(
        "{folder_tag}-{number}-{:x}@example.test",
        rng.next(),
        folder_tag = folder.len()
    );
    let mut text = headers(rng, folder, number, &id, date);
    if rng.chance(10) {
        // A multipart message with a binary attachment.
        let boundary = format!("=_part_{:x}", rng.next());
        let size = 1_000 + rng.below(20_000) as usize;
        let attachment = rng.bytes(size);
        text.push_str(&format!(
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n--{boundary}\r\n\
             Content-Type: application/octet-stream; name=\"file{number}.bin\"\r\n\
             Content-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"file{number}.bin\"\r\n\r\n\
             {}\r\n--{boundary}--\r\n",
            sentence(rng, 12),
            base64(&attachment)
        ));
    } else {
        text.push_str("\r\n");
        for _ in 0..1 + rng.below(12) {
            text.push_str(&sentence(rng, 10));
            text.push_str("\r\n");
        }
    }
    CorpusMessage {
        bytes: text.into_bytes(),
        flags: flags(rng),
        internal_date: date,
        server_rewrites: false,
    }
}

fn fixed(bytes: &[u8], flags: Vec<&'static str>, date: i64, server_rewrites: bool) -> CorpusMessage {
    CorpusMessage {
        bytes: bytes.to_vec(),
        flags,
        internal_date: date,
        server_rewrites,
    }
}

/// The messages with odd but legal bytes (LG-3).
fn odd_messages() -> Vec<CorpusMessage> {
    let date = 1_500_000_000;
    let long_line = format!("Subject: one very long line\r\n\r\n{}\r\n", "L".repeat(5_000));
    vec![
        // Bare LF line ends: Dovecot stores CRLF instead.
        fixed(
            b"Subject: bare LF\nFrom: a@example.test\n\nline one\nline two\n",
            vec![],
            date,
            true,
        ),
        // A NUL byte in the body: Dovecot stores 0x80 instead.
        fixed(
            b"Subject: NUL inside\r\n\r\nbefore\0after\r\n",
            vec!["\\Seen"],
            date + 1,
            true,
        ),
        // Raw 8-bit bytes in a header (Latin-1 "Gruesse" with real umlauts).
        fixed(
            b"Subject: Gr\xfc\xdfe aus K\xf6ln\r\nFrom: b@example.test\r\n\r\ncaf\xe9\r\n",
            vec![],
            date + 2,
            false,
        ),
        // No final newline.
        fixed(
            b"Subject: no final newline\r\n\r\nthe last line just stops",
            vec!["\\Flagged"],
            date + 3,
            false,
        ),
        // A line far longer than the 998 characters mail is supposed to keep to.
        fixed(long_line.as_bytes(), vec![], date + 4, false),
        // No headers at all, and an empty body.
        fixed(b"\r\n", vec![], date + 5, false),
    ]
}

fn large(rng: &mut Rng, megabytes: usize, number: usize) -> CorpusMessage {
    let mut bytes =
        format!("Subject: large message {number}\r\nMessage-ID: <large-{number}@example.test>\r\n\r\n").into_bytes();
    let line = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ-0123456789\r\n";
    while bytes.len() < megabytes * 1024 * 1024 {
        bytes.extend_from_slice(line);
    }
    CorpusMessage {
        bytes,
        flags: flags(rng),
        internal_date: 1_600_000_000 + number as i64,
        server_rewrites: false,
    }
}

/// Builds the A02 mailbox. Always the same for the same `seed`.
pub fn corpus(seed: u64) -> Vec<CorpusFolder> {
    let mut rng = Rng(seed);
    // The same bytes in three folders.
    let newsletter = fixed(
        b"From: news@example.test\r\nSubject: the same newsletter everywhere\r\nMessage-ID: <newsletter@example.test>\r\n\r\nidentical in every folder\r\n",
        vec!["\\Seen"],
        1_550_000_000,
        false,
    );
    let plan: [(&'static str, &'static str, usize); 11] = [
        ("INBOX", "INBOX", 600),
        ("Projects", "Projects", 40),
        ("Projects/2026", "Projects/2026", 120),
        ("Projects/2026/Q4", "Projects/2026/Q4", 60),
        ("Empty", "Empty", 0),
        ("Gr\u{fc}\u{df}e", "Gr&APwA3w-e", 40),
        ("\u{65e5}\u{672c}\u{8a9e}", "&ZeVnLIqe-", 30),
        ("Archiv/\u{c4}rzte & Co", "Archiv/&AMQ-rzte &- Co", 30),
        ("Sent", "Sent", 60),
        ("Trash", "Trash", 20),
        ("Junk", "Junk", 10),
    ];
    let mut folders = Vec::new();
    for (display_name, wire_name, count) in plan {
        let mut messages: Vec<CorpusMessage> = Vec::new();
        for number in 0..count {
            let message = ordinary(&mut rng, wire_name, number);
            if number % 37 == 36 {
                // A different message that carries the previous one's Message-ID.
                let previous = String::from_utf8_lossy(&messages[number - 1].bytes).into_owned();
                let id_line = previous
                    .lines()
                    .find(|line| line.starts_with("Message-ID:"))
                    .unwrap_or("")
                    .to_owned();
                let own = String::from_utf8_lossy(&message.bytes).into_owned();
                let replaced: String = own
                    .split("\r\n")
                    .map(|line| {
                        if line.starts_with("Message-ID:") {
                            id_line.as_str()
                        } else {
                            line
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\r\n");
                messages.push(CorpusMessage {
                    bytes: replaced.into_bytes(),
                    ..message
                });
            } else if number % 41 == 40 {
                // Exactly the same bytes as the message before, again.
                let mut twin = messages[number - 1].clone();
                twin.flags = flags(&mut rng);
                messages.push(twin);
            } else {
                messages.push(message);
            }
        }
        match display_name {
            "INBOX" => {
                messages.extend(odd_messages());
                messages.push(newsletter.clone());
                for (number, megabytes) in [2usize, 5, 1].into_iter().enumerate() {
                    messages.push(large(&mut rng, megabytes, number));
                }
                // The newsletter twice in the same folder.
                messages.push(newsletter.clone());
            }
            "Projects" | "Gr\u{fc}\u{df}e" => messages.push(newsletter.clone()),
            _ => {}
        }
        folders.push(CorpusFolder {
            display_name,
            wire_name,
            messages,
        });
    }
    folders
}

/// What the server holds for one message, read without MailSave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Truth {
    pub uid: u32,
    /// The flags, sorted, without `\Recent` (which belongs to a session).
    pub flags: Vec<String>,
    /// The internal date exactly as the server wrote it.
    pub internal_date: String,
    pub bytes: Vec<u8>,
}

/// A few lines of raw IMAP. See the module notes.
pub struct RawImap {
    stream: BufReader<TcpStream>,
    next_tag: u32,
}

impl RawImap {
    pub fn sign_in(address: &str, user: &str, password: &str) -> Self {
        let stream = TcpStream::connect(address).expect("the test server is not reachable");
        let mut raw = Self {
            stream: BufReader::new(stream),
            next_tag: 0,
        };
        raw.line();
        let answer = raw.command(&format!("LOGIN {user} {password}"));
        assert!(answer.last().unwrap().contains(" OK"), "{answer:?}");
        raw
    }

    fn send(&mut self, bytes: &[u8]) {
        self.stream.get_mut().write_all(bytes).unwrap();
    }

    fn line(&mut self) -> String {
        let mut line = Vec::new();
        self.stream.read_until(b'\n', &mut line).unwrap();
        String::from_utf8_lossy(&line).trim_end().to_owned()
    }

    fn tag(&mut self) -> String {
        self.next_tag += 1;
        format!("R{}", self.next_tag)
    }

    /// Sends one command and returns every line up to its tagged answer.
    pub fn command(&mut self, text: &str) -> Vec<String> {
        let tag = self.tag();
        self.send(format!("{tag} {text}\r\n").as_bytes());
        let mut lines = Vec::new();
        loop {
            let line = self.line();
            let done = line.starts_with(&format!("{tag} "));
            lines.push(line);
            if done {
                return lines;
            }
        }
    }

    fn ok(&mut self, text: &str) {
        let answer = self.command(text);
        assert!(answer.last().unwrap().contains(" OK"), "{text}: {answer:?}");
    }

    /// Every folder name the server lists, as written on the wire.
    pub fn folders(&mut self) -> Vec<String> {
        self.command("LIST \"\" \"*\"")
            .iter()
            .filter(|line| line.starts_with("* LIST"))
            .map(|line| {
                let name = line.rsplit_once("\" ").map_or("", |(_, name)| name);
                name.trim_matches('"').to_owned()
            })
            .collect()
    }

    /// Removes every message and every folder that can be removed, so that
    /// a test starts from an empty account whatever ran before.
    pub fn empty_the_account(&mut self) {
        let mut names = self.folders();
        // Children before parents.
        names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        for name in names {
            let selected = self.command(&format!("SELECT \"{name}\""));
            if selected.last().unwrap().contains(" OK") {
                self.command("STORE 1:* +FLAGS.SILENT (\\Deleted)");
                self.command("CLOSE");
            }
            // INBOX and the server's own special folders refuse; that is fine.
            self.command(&format!("DELETE \"{name}\""));
        }
    }

    /// Creates the folders and appends the messages of `corpus`, in order.
    pub fn load(&mut self, corpus: &[CorpusFolder]) {
        for folder in corpus {
            self.command(&format!("CREATE \"{}\"", folder.wire_name));
            for message in &folder.messages {
                let tag = self.tag();
                // A non-synchronising literal: no wait for a go-ahead.
                self.send(
                    format!(
                        "{tag} APPEND \"{}\" ({}) \"{}\" {{{}+}}\r\n",
                        folder.wire_name,
                        message.flags.join(" "),
                        imap_date(message.internal_date),
                        message.bytes.len()
                    )
                    .as_bytes(),
                );
                self.send(&message.bytes);
                self.send(b"\r\n");
                loop {
                    let line = self.line();
                    if line.starts_with(&format!("{tag} ")) {
                        assert!(line.contains(" OK"), "APPEND to {}: {line}", folder.wire_name);
                        break;
                    }
                }
            }
        }
    }

    /// Appends one message to a folder. The server stamps it with the
    /// time it arrived.
    pub fn append(&mut self, wire_name: &str, flags: &str, bytes: &[u8]) {
        self.append_with_date(wire_name, flags, None, bytes);
    }

    /// Appends one message with a chosen internal date, written as IMAP
    /// writes it (`"21-Dec-2026 10:00:00 +0000"` without the quotes). A
    /// test that compares the dates of two accounts needs this: two
    /// appends stamped by the server can fall either side of a second.
    pub fn append_dated(&mut self, wire_name: &str, flags: &str, date: &str, bytes: &[u8]) {
        self.append_with_date(wire_name, flags, Some(date), bytes);
    }

    fn append_with_date(&mut self, wire_name: &str, flags: &str, date: Option<&str>, bytes: &[u8]) {
        let tag = self.tag();
        let date = date.map(|date| format!(" \"{date}\"")).unwrap_or_default();
        self.send(format!("{tag} APPEND \"{wire_name}\" ({flags}){date} {{{}+}}\r\n", bytes.len()).as_bytes());
        self.send(bytes);
        self.send(b"\r\n");
        loop {
            let line = self.line();
            if line.starts_with(&format!("{tag} ")) {
                assert!(line.contains(" OK"), "{line}");
                break;
            }
        }
    }

    /// Replaces the flags of one message.
    pub fn set_flags(&mut self, wire_name: &str, uid: u32, flags: &str) {
        self.ok(&format!("SELECT \"{wire_name}\""));
        self.ok(&format!("UID STORE {uid} FLAGS.SILENT ({flags})"));
        // Not CLOSE: that would expunge every message marked \Deleted.
        self.ok("UNSELECT");
    }

    /// Deletes one message for good.
    pub fn delete(&mut self, wire_name: &str, uid: u32) {
        self.ok(&format!("SELECT \"{wire_name}\""));
        self.ok(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"));
        self.ok(&format!("UID EXPUNGE {uid}"));
        self.ok("UNSELECT");
    }

    /// Everything the server holds in a folder, in UID order, read with
    /// `EXAMINE` and `BODY.PEEK[]` so that nothing is changed by reading.
    pub fn truth(&mut self, wire_name: &str) -> Vec<Truth> {
        self.ok(&format!("EXAMINE \"{wire_name}\""));
        let tag = self.tag();
        self.send(format!("{tag} UID FETCH 1:* (UID FLAGS INTERNALDATE BODY.PEEK[])\r\n").as_bytes());
        let mut all = Vec::new();
        loop {
            let line = self.line();
            if line.starts_with(&format!("{tag} ")) {
                assert!(line.contains(" OK"), "{line}");
                break;
            }
            if !line.starts_with("* ") || !line.contains(" FETCH (") {
                continue;
            }
            let field = |name: &str, open: char, close: char| -> String {
                let start = line.find(name).unwrap_or_else(|| panic!("no {name} in {line}")) + name.len();
                let rest = &line[start..];
                let from = rest.find(open).unwrap() + 1;
                let to = from + rest[from..].find(close).unwrap();
                rest[from..to].to_owned()
            };
            let uid: u32 = line
                .split("UID ")
                .nth(1)
                .and_then(|rest| rest.split([' ', ')']).next())
                .and_then(|text| text.parse().ok())
                .unwrap_or_else(|| panic!("no UID in {line}"));
            let mut flags: Vec<String> = field("FLAGS ", '(', ')')
                .split(' ')
                .filter(|flag| !flag.is_empty() && !flag.eq_ignore_ascii_case("\\Recent"))
                .map(str::to_owned)
                .collect();
            flags.sort();
            let internal_date = field("INTERNALDATE ", '"', '"');
            let length: usize = line
                .rsplit_once('{')
                .and_then(|(_, rest)| rest.strip_suffix('}'))
                .and_then(|text| text.parse().ok())
                .unwrap_or_else(|| panic!("no literal in {line}"));
            let mut bytes = vec![0u8; length];
            self.stream.read_exact(&mut bytes).unwrap();
            // The rest of the response: the closing parenthesis.
            self.line();
            all.push(Truth {
                uid,
                flags,
                internal_date,
                bytes,
            });
        }
        all.sort_by_key(|truth| truth.uid);
        all
    }
}

/// What Dovecot is known to do to a message on delivery: bare LF becomes
/// CRLF, NUL becomes 0x80.
pub fn as_dovecot_stores(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'\n' if index == 0 || bytes[index - 1] != b'\r' => out.extend_from_slice(b"\r\n"),
            0 => out.push(0x80),
            other => out.push(*other),
        }
    }
    out
}

/// The session logs the test Dovecot wrote for `user` (see
/// `tests/servers/dovecot/start.sh`): the names of the `.in` files, which
/// hold what clients sent.
pub fn session_logs(run_dir: &std::path::Path, user: &str) -> Vec<std::path::PathBuf> {
    let dir = run_dir.join("rawlog").join(user);
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("the test Dovecot's session logs are not at {}: {error}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "in"))
        .collect();
    files.sort();
    files
}

/// The commands recorded in one session log, as `VERB` or `UID VERB`, each
/// with its full line.
pub fn commands_in(log: &std::path::Path) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(&std::fs::read(log).unwrap()).into_owned();
    text.lines()
        .filter_map(|line| {
            // "<time> <tag> <command> ..."
            let mut parts = line.splitn(3, ' ');
            let (_time, _tag, rest) = (parts.next()?, parts.next()?, parts.next()?);
            let upper = rest.to_ascii_uppercase();
            let mut words = upper.split(' ');
            let first = words.next()?;
            let verb = if first == "UID" {
                format!("UID {}", words.next()?)
            } else {
                first.to_owned()
            };
            Some((verb, rest.to_owned()))
        })
        .collect()
}

/// The commands a client that only reads may send after signing in.
pub const READING_COMMANDS: &[&str] = &[
    "CAPABILITY",
    "NAMESPACE",
    "LIST",
    "XLIST",
    "EXAMINE",
    "STATUS",
    "UID FETCH",
    "FETCH",
    "NOOP",
    "LOGOUT",
];
