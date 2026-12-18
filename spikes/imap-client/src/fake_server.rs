//! A tiny scripted IMAP server that replays a canned transcript (quirks corpus, spec LG-10).
//!
//! Transcript format, one directive per line:
//!
//! ```text
//! # comment            ignored (a line `# scenario: fetch` picks the client scenario)
//! S: text              send `text` + CRLF; `{tag}` is replaced with the last client tag
//! SR: text             send `text` with no CRLF appended
//! C: WORD              read one client command line; remember its tag; WORD is informational
//! CL: WORD             read one client line that is literal data (tag not updated)
//! CLOSE                close the connection
//! ```
//!
//! Escapes in `S:`/`SR:` text: `\r`, `\n`, `\0`, `\xNN`, `\\`. `{len:N}` is replaced by the
//! byte length of the literal on the next `SR:` line (handy for writing literals by hand).
//! After the script ends, every further client line gets `{tag} OK fake fallback`, and LOGOUT
//! gets `* BYE` plus a tagged OK.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub enum Step {
    Send(Vec<u8>),
    Expect(String),
    ExpectData(String),
    Close,
}

pub fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            match b[i + 1] {
                b'r' => out.push(b'\r'),
                b'n' => out.push(b'\n'),
                b'0' => out.push(0),
                b'\\' => out.push(b'\\'),
                b'x' if i + 3 < b.len() => {
                    let h = std::str::from_utf8(&b[i + 2..i + 4]).unwrap();
                    out.push(u8::from_str_radix(h, 16).unwrap());
                    i += 4;
                    continue;
                }
                other => {
                    out.push(b'\\');
                    out.push(other);
                }
            }
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// Parse a transcript. Returns the scenario name and the steps.
pub fn parse(text: &str) -> (String, Vec<Step>) {
    let mut scenario = "fetch".to_string();
    let mut steps = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    for (n, line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("# scenario:") {
            scenario = rest.trim().to_string();
        } else if line.starts_with('#') || line.trim().is_empty() {
        } else if let Some(t) = line.strip_prefix("SR: ") {
            steps.push(Step::Send(unescape(t)));
        } else if let Some(t) = line.strip_prefix("S: ") {
            let mut t = t.to_string();
            if let Some(p) = t.find("{len:next}") {
                let next = lines[n + 1..].iter().find_map(|l| l.strip_prefix("SR: ")).unwrap();
                t.replace_range(p..p + 10, &format!("{{{}}}", unescape(next).len()));
            }
            let mut v = unescape(&t);
            v.extend_from_slice(b"\r\n");
            steps.push(Step::Send(v));
        } else if let Some(t) = line.strip_prefix("CL: ") {
            steps.push(Step::ExpectData(t.trim().to_string()));
        } else if let Some(t) = line.strip_prefix("C: ") {
            steps.push(Step::Expect(t.trim().to_string()));
        } else if line.trim() == "CLOSE" {
            steps.push(Step::Close);
        } else {
            panic!("bad transcript line {}: {line}", n + 1);
        }
    }
    (scenario, steps)
}

fn with_tag(bytes: &[u8], tag: &str) -> Vec<u8> {
    let s = bytes.to_vec();
    let needle = b"{tag}";
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i..].starts_with(needle) {
            out.extend_from_slice(tag.as_bytes());
            i += needle.len();
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// Bind on an ephemeral localhost port and serve one connection with the script.
/// Returns the port. Every client line is logged to stderr with a `C>` prefix.
pub async fn serve_once(steps: Vec<Step>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (sock, _) = l.accept().await.unwrap();
        let (r, mut w) = sock.into_split();
        let mut r = BufReader::new(r);
        let mut tag = String::from("*");
        let mut line = Vec::new();
        for step in steps {
            match step {
                Step::Send(b) => {
                    if w.write_all(&with_tag(&b, &tag)).await.is_err() {
                        return;
                    }
                }
                Step::Expect(word) => {
                    line.clear();
                    if r.read_until(b'\n', &mut line).await.unwrap_or(0) == 0 {
                        eprintln!("   fake server: client closed while waiting for {word}");
                        return;
                    }
                    let s = String::from_utf8_lossy(&line).trim_end().to_string();
                    eprintln!("   C> {s}");
                    tag = s.split(' ').next().unwrap_or("*").to_string();
                }
                Step::ExpectData(word) => {
                    line.clear();
                    if r.read_until(b'\n', &mut line).await.unwrap_or(0) == 0 {
                        eprintln!("   fake server: client closed while waiting for {word}");
                        return;
                    }
                    eprintln!("   C> {} (literal data)", String::from_utf8_lossy(&line).trim_end());
                }
                Step::Close => return,
            }
        }
        loop {
            line.clear();
            if r.read_until(b'\n', &mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let s = String::from_utf8_lossy(&line).trim_end().to_string();
            eprintln!("   C> {s} (after script)");
            let t = s.split(' ').next().unwrap_or("*").to_string();
            let reply = if s.to_ascii_uppercase().contains("LOGOUT") {
                format!("* BYE fake\r\n{t} OK logout\r\n")
            } else {
                format!("{t} OK fake fallback\r\n")
            };
            if w.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
        }
    });
    port
}
