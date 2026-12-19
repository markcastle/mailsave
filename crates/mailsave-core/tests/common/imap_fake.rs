//! A scripted fake IMAP server for the adapter's tests.
//!
//! It replays a transcript line by line over an in-memory pipe, so the
//! adapter can be tested against any server behaviour, however odd, without
//! that server. The transcripts of the quirks corpus in
//! `tests/fixtures/quirks/` (specification LG-10) are in this format; the
//! format is documented in that folder's README. Tests can also write a
//! script inline.
//!
//! The server is strict about what the client sends: a command that does
//! not match the script fails the test, so the scripts double as a check of
//! the exact commands the adapter issues. Two commands are answered without
//! being in the script, because the adapter sends them on its own
//! initiative and the older corpus files predate that: `CAPABILITY` (with
//! the capability list the script last sent) and, once the script is over,
//! anything (`OK`), with `LOGOUT` getting a `BYE` first.
//!
//! This file is shared by the integration tests (`tests/imap_*.rs`) and by
//! the unit tests inside `src/imap/`, which include it by path.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::task::JoinHandle;

/// One directive of a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// `S:` and `SR:`. Send these bytes (`{tag}` is replaced when sending).
    Send(Vec<u8>),
    /// `C:`. Read one command line; it must start with this text after the
    /// tag (optionally after `UID `), ignoring case.
    Expect(String),
    /// `C+:`. Like `C:`, but every literal the client announces in the
    /// command is accepted with a continuation and read.
    ExpectWithLiterals(String),
    /// `CL:`. Read one line of literal or SASL data. The text is a label.
    ExpectData(String),
    /// `CLOSE`. Close the connection.
    Close,
    /// `WAIT n`. Do nothing for `n` seconds (of Tokio time, so a test with
    /// paused time does not really wait).
    Wait(u64),
    /// `HANG`. Send nothing more and keep the connection open until the
    /// client closes it.
    Hang,
}

/// A parsed transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// The `# scenario:` header, or `fetch` if there is none.
    pub scenario: String,
    /// The `# expect-body:` header: the exact message bytes a correct
    /// client must return.
    pub expect_body: Option<Vec<u8>>,
    /// The directives in order.
    pub steps: Vec<Step>,
}

/// Decodes the escapes `\r`, `\n`, `\0`, `\xNN` and `\\`.
pub fn unescape(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' || at + 1 >= bytes.len() {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        match bytes[at + 1] {
            b'r' => out.push(b'\r'),
            b'n' => out.push(b'\n'),
            b'0' => out.push(0),
            b'\\' => out.push(b'\\'),
            b'x' if at + 3 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[at + 2..at + 4]).expect("hex escape");
                out.push(u8::from_str_radix(hex, 16).expect("hex escape"));
                at += 4;
                continue;
            }
            other => {
                out.push(b'\\');
                out.push(other);
            }
        }
        at += 2;
    }
    out
}

/// Parses a transcript. Panics on a line it does not understand, so a typo
/// in a fixture fails loudly.
pub fn parse(text: &str) -> Script {
    let mut script = Script {
        scenario: "fetch".into(),
        expect_body: None,
        steps: Vec::new(),
    };
    let lines: Vec<&str> = text.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("# scenario:") {
            script.scenario = rest.trim().to_owned();
        } else if let Some(rest) = line.strip_prefix("# expect-body: ") {
            script.expect_body = Some(unescape(rest));
        } else if line.starts_with('#') || line.trim().is_empty() {
        } else if let Some(text) = line.strip_prefix("SR: ") {
            script.steps.push(Step::Send(unescape(text)));
        } else if let Some(text) = line.strip_prefix("S: ").or_else(|| (*line == "S:").then_some("")) {
            let mut text = text.to_owned();
            if let Some(position) = text.find("{len:next}") {
                let next = lines[index + 1..]
                    .iter()
                    .find_map(|later| later.strip_prefix("SR: "))
                    .expect("{len:next} needs a following SR: line");
                text.replace_range(
                    position..position + "{len:next}".len(),
                    &format!("{{{}}}", unescape(next).len()),
                );
            }
            let mut bytes = unescape(&text);
            bytes.extend_from_slice(b"\r\n");
            script.steps.push(Step::Send(bytes));
        } else if let Some(text) = line.strip_prefix("CL: ") {
            script.steps.push(Step::ExpectData(text.trim().to_owned()));
        } else if let Some(text) = line.strip_prefix("C+: ") {
            script.steps.push(Step::ExpectWithLiterals(text.trim().to_owned()));
        } else if let Some(text) = line.strip_prefix("C: ") {
            script.steps.push(Step::Expect(text.trim().to_owned()));
        } else if line.trim() == "CLOSE" {
            script.steps.push(Step::Close);
        } else if let Some(seconds) = line.strip_prefix("WAIT ") {
            script
                .steps
                .push(Step::Wait(seconds.trim().parse().expect("WAIT needs whole seconds")));
        } else if line.trim() == "HANG" {
            script.steps.push(Step::Hang);
        } else {
            panic!("bad transcript line {}: {line}", index + 1);
        }
    }
    script
}

/// The folder holding the quirks corpus.
pub fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/quirks")
}

/// Loads and parses one corpus file by name, for example
/// `01-wrong-rfc822-size.imap`.
pub fn load(name: &str) -> Script {
    let path = corpus_dir().join(name);
    parse(&std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())))
}

/// The names of all corpus files, sorted.
pub fn corpus_files() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(corpus_dir())
        .expect("quirks corpus directory")
        .map(|entry| {
            entry
                .expect("directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with(".imap"))
        .collect();
    names.sort();
    names
}

/// What the fake server saw, available once the client is done.
#[derive(Debug)]
pub struct Report {
    /// Every line the client sent, in order, without line endings. Literal
    /// data read by `C+:` is included in its command line.
    pub client_lines: Vec<String>,
    /// How many script steps were never reached.
    pub steps_left: usize,
}

impl Report {
    /// The commands the client sent, without their tags, in upper case up
    /// to the first argument: `LOGIN`, `UID FETCH`, `EXAMINE` and so on.
    pub fn verbs(&self) -> Vec<String> {
        self.client_lines
            .iter()
            .filter_map(|line| {
                let mut words = line.split(' ');
                let tag = words.next()?;
                if !tag.starts_with('M') {
                    return None;
                }
                let first = words.next()?.to_ascii_uppercase();
                if first == "UID" {
                    Some(format!("UID {}", words.next()?.to_ascii_uppercase()))
                } else {
                    Some(first)
                }
            })
            .collect()
    }

    /// True if any line the client sent contains `needle`.
    pub fn client_sent(&self, needle: &str) -> bool {
        self.client_lines.iter().any(|line| line.contains(needle))
    }
}

/// A running fake server.
pub struct FakeServer {
    task: JoinHandle<Result<usize, String>>,
    lines: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    /// Waits for the server to finish (the client must have closed its end
    /// or the script must have closed the connection) and returns what it
    /// saw. Panics if the client broke the script.
    pub async fn finish(self) -> Report {
        let steps_left = match self.task.await.expect("fake server task") {
            Ok(steps_left) => steps_left,
            Err(violation) => panic!("the client broke the script: {violation}"),
        };
        let client_lines = self.lines.lock().unwrap().clone();
        Report {
            client_lines,
            steps_left,
        }
    }

    /// The lines received so far, without waiting.
    pub fn lines_so_far(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

/// Starts a fake server for `script` and returns the client's end of the
/// connection together with the server handle.
pub fn spawn(script: Script) -> (DuplexStream, FakeServer) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let lines = Arc::new(Mutex::new(Vec::new()));
    let task = tokio::spawn(serve(server, script.steps, Arc::clone(&lines)));
    (client, FakeServer { task, lines })
}

/// Starts a fake server for an inline transcript.
pub fn spawn_text(text: &str) -> (DuplexStream, FakeServer) {
    spawn(parse(text))
}

struct Connection {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
    lines: Arc<Mutex<Vec<String>>>,
    tag: String,
    capabilities: String,
}

impl Connection {
    async fn send(&mut self, bytes: &[u8]) -> bool {
        self.writer.write_all(bytes).await.is_ok() && self.writer.flush().await.is_ok()
    }

    /// Reads one line without its line ending. `None` at end of stream.
    async fn read_line(&mut self) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        if self.reader.read_until(b'\n', &mut line).await.unwrap_or(0) == 0 {
            return None;
        }
        while matches!(line.last(), Some(b'\r' | b'\n')) {
            line.pop();
        }
        Some(line)
    }

    /// Reads one command. With `literals`, accepts and reads each literal
    /// the command announces, and returns the whole command as one line.
    async fn read_command(&mut self, literals: bool) -> Option<String> {
        let mut command = self.read_line().await?;
        while let Some(length) = literals.then(|| announced_literal(&command)).flatten() {
            if !self.send(b"+ go ahead\r\n").await {
                return None;
            }
            let mut literal = vec![0; length];
            self.reader.read_exact(&mut literal).await.ok()?;
            command.extend_from_slice(&literal);
            command.extend_from_slice(&self.read_line().await?);
        }
        let text = String::from_utf8_lossy(&command).into_owned();
        self.lines.lock().unwrap().push(text.clone());
        self.tag = text.split(' ').next().unwrap_or("*").to_owned();
        Some(text)
    }

    /// Reads commands until one matches `label`, answering unscripted
    /// `CAPABILITY` commands on the way. `Ok(false)` if the client closed
    /// the connection first; an error if it sent something else.
    async fn expect_command(&mut self, label: &str, literals: bool) -> Result<bool, String> {
        loop {
            let Some(command) = self.read_command(literals).await else {
                return Ok(false);
            };
            if matches_label(&command, label) {
                return Ok(true);
            }
            if !self.answer_unscripted(&command, false).await {
                let violation = format!("expected {label}, but the client sent: {}", command_text(&command));
                // Printed as well as returned: the client side of the test
                // usually fails first, on the closed connection.
                eprintln!("fake IMAP server: {violation}");
                return Err(violation);
            }
        }
    }

    /// Answers a command the script does not mention, if it is one the
    /// adapter may send on its own. Returns false if it is not.
    async fn answer_unscripted(&mut self, command: &str, script_over: bool) -> bool {
        let verb = command_text(command).to_ascii_uppercase();
        let reply = if verb.starts_with("CAPABILITY") {
            format!(
                "* CAPABILITY {}\r\n{} OK capability (automatic)\r\n",
                self.capabilities, self.tag
            )
        } else if !script_over {
            return false;
        } else if verb.starts_with("LOGOUT") {
            format!("* BYE fake\r\n{} OK logout\r\n", self.tag)
        } else {
            format!("{} OK fake fallback\r\n", self.tag)
        };
        self.send(reply.as_bytes()).await;
        true
    }
}

/// The command without its tag.
fn command_text(line: &str) -> &str {
    line.split_once(' ').map_or("", |(_, rest)| rest)
}

fn announced_literal(line: &[u8]) -> Option<usize> {
    let inner = line.strip_suffix(b"}")?;
    let inner = inner.strip_suffix(b"+").unwrap_or(inner);
    let open = inner.iter().rposition(|&b| b == b'{')?;
    std::str::from_utf8(&inner[open + 1..]).ok()?.parse().ok()
}

fn matches_label(command: &str, label: &str) -> bool {
    let text = command_text(command).to_ascii_uppercase();
    let label = label.to_ascii_uppercase();
    text.starts_with(&label) || text.strip_prefix("UID ").is_some_and(|rest| rest.starts_with(&label))
}

/// Remembers the capability list in something the script sends, so that an
/// unscripted `CAPABILITY` command can be answered consistently.
fn capabilities_in(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    if let Some(start) = text.find("[CAPABILITY ") {
        let rest = &text[start + "[CAPABILITY ".len()..];
        return rest.find(']').map(|end| rest[..end].to_owned());
    }
    text.strip_prefix("* CAPABILITY ")
        .map(|rest| rest.trim_end().to_owned())
}

fn with_tag(bytes: &[u8], tag: &str) -> Vec<u8> {
    let needle = b"{tag}";
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(needle) {
            out.extend_from_slice(tag.as_bytes());
            at += needle.len();
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    out
}

async fn serve(stream: DuplexStream, steps: Vec<Step>, lines: Arc<Mutex<Vec<String>>>) -> Result<usize, String> {
    let (reader, writer) = tokio::io::split(stream);
    let mut connection = Connection {
        reader: BufReader::new(reader),
        writer,
        lines,
        tag: "*".into(),
        capabilities: "IMAP4rev1".into(),
    };
    let total = steps.len();
    for (index, step) in steps.into_iter().enumerate() {
        let left = total - index;
        match step {
            Step::Send(bytes) => {
                if let Some(capabilities) = capabilities_in(&bytes) {
                    connection.capabilities = capabilities;
                }
                let bytes = with_tag(&bytes, &connection.tag);
                if !connection.send(&bytes).await {
                    return Ok(left);
                }
            }
            Step::Expect(label) => {
                if !connection.expect_command(&label, false).await? {
                    return Ok(left);
                }
            }
            Step::ExpectWithLiterals(label) => {
                if !connection.expect_command(&label, true).await? {
                    return Ok(left);
                }
            }
            Step::ExpectData(_) => {
                let Some(line) = connection.read_line().await else {
                    return Ok(left);
                };
                connection
                    .lines
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&line).into_owned());
            }
            Step::Wait(seconds) => tokio::time::sleep(std::time::Duration::from_secs(seconds)).await,
            Step::Close => return Ok(left - 1),
            Step::Hang => {
                // Wait for the client to give up and close.
                while connection.read_line().await.is_some() {}
                return Ok(left - 1);
            }
        }
    }
    while let Some(command) = connection.read_command(true).await {
        connection.answer_unscripted(&command, true).await;
    }
    Ok(0)
}
