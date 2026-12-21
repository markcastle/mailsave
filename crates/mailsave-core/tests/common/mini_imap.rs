//! A very small IMAP server for tests, on a loopback TCP port.
//!
//! Unlike the scripted server of `imap_fake.rs`, which replays one fixed
//! conversation, this one holds a mailbox and answers whatever reading
//! commands a client sends: `LOGIN`, `LIST`, `EXAMINE`, `UID FETCH`,
//! `NOOP`, `LOGOUT`, and, as a destination, `CREATE`, `APPEND`, `SELECT`
//! and `UID STORE` with `+FLAGS.SILENT` or `-FLAGS.SILENT`. It is what lets the real `mailsave` program be run
//! end to end, and killed, on every platform without a mail server
//! installed.
//!
//! It is deliberately independent of MailSave: plain `std::net` and
//! threads, its own tiny parser, no code shared with the adapter under
//! test. Three things make it useful beyond that:
//!
//! - **It writes down every command it receives.** A test can check, from
//!   the server's side, that only reading commands arrived (A22). A
//!   command it does not know is answered `BAD` and still written down.
//! - **Folders can be generated instead of stored.** A folder of 100,000
//!   messages costs the server no memory: each message is made from its
//!   UID when it is asked for, and a large message is written to the
//!   socket in pieces. So a memory measurement of the client is not
//!   polluted by the server (A20).
//! - **It can misbehave on request:** cut the connection in the middle of
//!   a message, or mark messages as read when they are fetched.
//!
//! Synthetic mail only, loopback only.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// One stored message.
#[derive(Debug, Clone)]
pub struct MiniMessage {
    pub uid: u32,
    /// Flags as they appear inside the parentheses, for example `\Seen $Label`.
    pub flags: String,
    /// The internal date in IMAP form.
    pub internal_date: String,
    pub bytes: Vec<u8>,
}

impl MiniMessage {
    pub fn new(uid: u32, flags: &str, bytes: &[u8]) -> Self {
        Self {
            uid,
            flags: flags.to_owned(),
            internal_date: "01-Feb-2020 12:34:56 +0000".to_owned(),
            bytes: bytes.to_vec(),
        }
    }
}

/// What a folder holds.
#[derive(Debug, Clone)]
pub enum Messages {
    /// These messages.
    List(Vec<MiniMessage>),
    /// `count` messages with UIDs 1 to `count`, each `body_bytes` long,
    /// made on demand by [`generated_message`].
    Generated { count: u32, body_bytes: usize },
}

/// One folder.
#[derive(Debug, Clone)]
pub struct MiniFolder {
    /// The name as it goes on the wire (ASCII; modified UTF-7 for others).
    pub name: String,
    pub uid_validity: u32,
    pub messages: Messages,
}

impl MiniFolder {
    pub fn new(name: &str, messages: Vec<MiniMessage>) -> Self {
        Self {
            name: name.to_owned(),
            uid_validity: 7,
            messages: Messages::List(messages),
        }
    }

    pub fn generated(name: &str, count: u32, body_bytes: usize) -> Self {
        Self {
            name: name.to_owned(),
            uid_validity: 7,
            messages: Messages::Generated { count, body_bytes },
        }
    }

    fn count(&self) -> u32 {
        match &self.messages {
            Messages::List(list) => list.len() as u32,
            Messages::Generated { count, .. } => *count,
        }
    }

    /// The UID the next message gets: one above the highest in use.
    fn uid_next(&self) -> u32 {
        match &self.messages {
            Messages::List(list) => list.iter().map(|message| message.uid).max().unwrap_or(0) + 1,
            Messages::Generated { count, .. } => count + 1,
        }
    }
}

/// The pieces of a generated message, in order: a short header, then
/// lines of a repeating pattern that depends on the UID, cut so that the
/// whole is `body_bytes` long (or as long as the header, if that is more).
fn generated_pieces(uid: u32, body_bytes: usize) -> impl Iterator<Item = Vec<u8>> {
    let header = format!("Message-ID: <generated-{uid}@example.test>\r\nSubject: generated {uid}\r\n\r\n").into_bytes();
    let mut written = header.len();
    let mut line_number = 0usize;
    std::iter::once(header).chain(std::iter::from_fn(move || {
        if written >= body_bytes {
            return None;
        }
        let line = format!("{uid:08x} {line_number:08x} the quick brown fox jumps over the lazy dog\r\n").into_bytes();
        line_number += 1;
        let take = line.len().min(body_bytes - written);
        written += take;
        Some(line[..take].to_vec())
    }))
}

/// How long a generated message is.
pub fn generated_len(uid: u32, body_bytes: usize) -> usize {
    generated_pieces(uid, 0)
        .map(|piece| piece.len())
        .sum::<usize>()
        .max(body_bytes)
}

/// The exact bytes of a generated message, for comparing with what a
/// client stored.
pub fn generated_message(uid: u32, body_bytes: usize) -> Vec<u8> {
    generated_pieces(uid, body_bytes).flatten().collect()
}

#[derive(Default)]
struct State {
    folders: Vec<MiniFolder>,
    /// Every command received, as `VERB` or `UID VERB`.
    commands: Vec<String>,
    connections: u32,
    bodies_sent: u32,
    /// Cut the connection half-way through this body (counted from 1 over
    /// the server's lifetime), once.
    drop_during_body: Option<u32>,
    /// Mark a message `\Seen` when its body is fetched, as a server that
    /// ignores `PEEK` does.
    mark_seen_on_fetch: bool,
    /// Wait this long before sending each message body.
    delay_per_body: std::time::Duration,
    /// Announce `UIDPLUS` and answer an `APPEND` with `APPENDUID`.
    uidplus: bool,
    /// Messages stored by `APPEND` so far.
    appended: u32,
    /// Store this `APPEND` (counted from 1), then cut the connection
    /// without answering, once.
    drop_after_append: Option<u32>,
    /// Let this many `APPEND`s through, then cut the connection on each
    /// of the next ones **without** storing its message: (to let
    /// through, to lose).
    lose_appends: (u32, u32),
    /// Refuse every `APPEND` with this text after `NO`.
    refuse_appends: Option<String>,
}

impl State {
    fn capabilities(&self) -> &'static str {
        if self.uidplus { "IMAP4rev1 UIDPLUS" } else { "IMAP4rev1" }
    }
}

/// The server. It stops when dropped.
pub struct MiniServer {
    address: SocketAddr,
    state: Arc<Mutex<State>>,
}

impl MiniServer {
    pub fn start(folders: Vec<MiniFolder>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State {
            folders,
            ..State::default()
        }));
        std::thread::spawn({
            let state = state.clone();
            move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    let state = state.clone();
                    std::thread::spawn(move || {
                        // A client that goes away mid-command is normal here.
                        let _ = serve(stream, &state);
                    });
                }
            }
        });
        Self { address, state }
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// Every command received so far, as `VERB` or `UID VERB`.
    pub fn commands(&self) -> Vec<String> {
        self.state.lock().unwrap().commands.clone()
    }

    pub fn connections(&self) -> u32 {
        self.state.lock().unwrap().connections
    }

    pub fn bodies_sent(&self) -> u32 {
        self.state.lock().unwrap().bodies_sent
    }

    /// Cuts the connection half-way through the `nth` message body sent
    /// from now on, once.
    pub fn drop_during_body(&self, nth: u32) {
        let mut state = self.state.lock().unwrap();
        state.drop_during_body = Some(state.bodies_sent + nth);
    }

    /// Makes every message body take this long, so that a test has time
    /// to act while a backup is running.
    pub fn delay_per_body(&self, delay: std::time::Duration) {
        self.state.lock().unwrap().delay_per_body = delay;
    }

    /// Announces `UIDPLUS`, so an `APPEND` is answered with `APPENDUID`.
    pub fn enable_uidplus(&self) {
        self.state.lock().unwrap().uidplus = true;
    }

    /// How many messages `APPEND` has stored.
    pub fn appended(&self) -> u32 {
        self.state.lock().unwrap().appended
    }

    /// Stores the `nth` `APPEND` from now on, then cuts the connection
    /// before answering it, once: the answer is lost, the message is not.
    pub fn drop_after_append(&self, nth: u32) {
        let mut state = self.state.lock().unwrap();
        state.drop_after_append = Some(state.appended + nth);
    }

    /// Lets `skip` `APPEND`s through, then cuts the connection on each of
    /// the next `times` without storing its message: the message and the
    /// answer are both lost.
    pub fn lose_appends(&self, skip: u32, times: u32) {
        self.state.lock().unwrap().lose_appends = (skip, times);
    }

    /// Refuses every `APPEND` from now on with `NO <text>`.
    pub fn refuse_appends(&self, text: &str) {
        self.state.lock().unwrap().refuse_appends = Some(text.to_owned());
    }

    /// Takes every `APPEND` again, after [`MiniServer::refuse_appends`].
    #[allow(dead_code)]
    pub fn accept_appends(&self) {
        self.state.lock().unwrap().refuse_appends = None;
    }

    /// The commands that are not ones a destination may be sent: anything
    /// but reading, `CREATE` and `APPEND`.
    pub fn commands_outside_the_destination_rule(&self) -> Vec<String> {
        self.commands_that_could_change_mail()
            .into_iter()
            .filter(|command| !["CREATE", "APPEND"].contains(&command.as_str()))
            .collect()
    }

    /// The same for a run that was asked to sync flags: `SELECT` and
    /// `UID STORE` are allowed on top.
    pub fn commands_outside_the_flag_sync_rule(&self) -> Vec<String> {
        self.commands_outside_the_destination_rule()
            .into_iter()
            .filter(|command| !["SELECT", "UID STORE"].contains(&command.as_str()))
            .collect()
    }

    pub fn mark_seen_on_fetch(&self, on: bool) {
        self.state.lock().unwrap().mark_seen_on_fetch = on;
    }

    /// Changes the mailbox.
    pub fn edit<R>(&self, change: impl FnOnce(&mut Vec<MiniFolder>) -> R) -> R {
        change(&mut self.state.lock().unwrap().folders)
    }

    /// The commands that are not ones a read-only client may send.
    pub fn commands_that_could_change_mail(&self) -> Vec<String> {
        const READING: &[&str] = &[
            "CAPABILITY",
            "LOGIN",
            "AUTHENTICATE",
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
        self.commands()
            .into_iter()
            .filter(|command| !READING.contains(&command.as_str()))
            .collect()
    }
}

/// The UIDs a set such as `1:3,7,9:*` names, as inclusive ranges.
fn parse_set(text: &str, highest: u32) -> Vec<(u32, u32)> {
    let number = |part: &str| {
        if part == "*" {
            highest
        } else {
            part.parse().unwrap_or(0)
        }
    };
    text.split(',')
        .map(|item| match item.split_once(':') {
            Some((a, b)) => {
                let (a, b) = (number(a), number(b));
                (a.min(b), a.max(b))
            }
            None => (number(item), number(item)),
        })
        .collect()
}

/// A folder name argument: quoted or bare.
fn unquote(text: &str) -> String {
    let text = text.trim();
    match text.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
        Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => text.to_owned(),
    }
}

fn serve(stream: TcpStream, state: &Arc<Mutex<State>>) -> std::io::Result<()> {
    state.lock().unwrap().connections += 1;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, stream);
    let capabilities = state.lock().unwrap().capabilities();
    write!(out, "* OK [CAPABILITY {capabilities}] mini ready\r\n")?;
    out.flush()?;
    let mut open: Option<usize> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let line = line.trim_end();
        let Some((tag, rest)) = line.split_once(' ') else {
            continue;
        };
        let upper = rest.to_ascii_uppercase();
        let (verb, arguments) = if let Some(after) = upper.strip_prefix("UID ") {
            let word = after.split(' ').next().unwrap_or_default();
            (format!("UID {word}"), rest[4 + word.len()..].trim().to_owned())
        } else {
            let word = upper.split(' ').next().unwrap_or_default().to_owned();
            let arguments = rest[word.len()..].trim().to_owned();
            (word, arguments)
        };
        state.lock().unwrap().commands.push(verb.clone());
        let capabilities = state.lock().unwrap().capabilities();
        match verb.as_str() {
            "CAPABILITY" => write!(out, "* CAPABILITY {capabilities}\r\n{tag} OK done\r\n")?,
            "LOGIN" => write!(out, "{tag} OK [CAPABILITY {capabilities}] signed in\r\n")?,
            "STATUS" => {
                let (name, _) = take_name(&arguments);
                let found = {
                    let state = state.lock().unwrap();
                    state
                        .folders
                        .iter()
                        .find(|folder| folder.name == name)
                        .map(|folder| (folder.count(), folder.uid_next(), folder.uid_validity))
                };
                match found {
                    Some((count, next, validity)) => write!(
                        out,
                        "* STATUS \"{name}\" (MESSAGES {count} UIDNEXT {next} UIDVALIDITY {validity})\r\n{tag} OK status\r\n"
                    )?,
                    None => write!(out, "{tag} NO no such mailbox\r\n")?,
                }
            }
            "CREATE" => {
                let (name, _) = take_name(&arguments);
                let mut state = state.lock().unwrap();
                if state.folders.iter().any(|folder| folder.name == name) {
                    write!(out, "{tag} NO [ALREADYEXISTS] mailbox exists\r\n")?;
                } else {
                    let mut created = MiniFolder::new(&name, Vec::new());
                    created.uid_validity = 100 + state.folders.len() as u32;
                    state.folders.push(created);
                    write!(out, "{tag} OK created\r\n")?;
                }
            }
            "APPEND" => {
                if !append(&mut reader, &mut out, state, tag, &arguments)? {
                    // The connection was cut on purpose.
                    return Ok(());
                }
            }
            "NOOP" => write!(out, "{tag} OK nothing happened\r\n")?,
            "LOGOUT" => {
                write!(out, "* BYE goodbye\r\n{tag} OK done\r\n")?;
                out.flush()?;
                return Ok(());
            }
            "LIST" => {
                let names: Vec<String> = state.lock().unwrap().folders.iter().map(|f| f.name.clone()).collect();
                for name in names {
                    write!(out, "* LIST (\\HasNoChildren) \"/\" \"{name}\"\r\n")?;
                }
                write!(out, "{tag} OK listed\r\n")?;
            }
            "UID STORE" => {
                // `<uid> +FLAGS.SILENT (a b)` or `<uid> -FLAGS.SILENT (a b)`.
                let Some(index) = open else {
                    write!(out, "{tag} BAD no mailbox is open\r\n")?;
                    out.flush()?;
                    continue;
                };
                let mut words = arguments.splitn(3, ' ');
                let uid: u32 = words.next().unwrap_or_default().parse().unwrap_or(0);
                let kind = words.next().unwrap_or_default().to_ascii_uppercase();
                let named: Vec<String> = words
                    .next()
                    .unwrap_or_default()
                    .trim_matches(|c| c == '(' || c == ')')
                    .split(' ')
                    .filter(|flag| !flag.is_empty())
                    .map(str::to_owned)
                    .collect();
                let mut state = state.lock().unwrap();
                let found = match &mut state.folders[index].messages {
                    Messages::List(list) => list.iter_mut().find(|message| message.uid == uid),
                    Messages::Generated { .. } => None,
                };
                match (found, kind.as_str()) {
                    (Some(message), "+FLAGS.SILENT" | "-FLAGS.SILENT") => {
                        let mut flags: Vec<String> = message
                            .flags
                            .split(' ')
                            .filter(|f| !f.is_empty())
                            .map(str::to_owned)
                            .collect();
                        for flag in named {
                            let at = flags.iter().position(|have| have.eq_ignore_ascii_case(&flag));
                            match (kind.starts_with('+'), at) {
                                (true, None) => flags.push(flag),
                                (false, Some(at)) => drop(flags.remove(at)),
                                _ => {}
                            }
                        }
                        message.flags = flags.join(" ");
                        write!(out, "{tag} OK stored\r\n")?;
                    }
                    (Some(_), _) => write!(out, "{tag} BAD the mini server only adds and removes flags\r\n")?,
                    (None, _) => write!(out, "{tag} OK nothing to store\r\n")?,
                }
            }
            "EXAMINE" | "SELECT" => {
                let name = unquote(&arguments);
                let found = {
                    let state = state.lock().unwrap();
                    state
                        .folders
                        .iter()
                        .position(|folder| folder.name == name)
                        .map(|index| {
                            let folder = &state.folders[index];
                            (index, folder.count(), folder.uid_validity, folder.uid_next())
                        })
                };
                match found {
                    Some((index, count, validity, next)) => {
                        open = Some(index);
                        write!(
                            out,
                            "* {count} EXISTS\r\n* OK [UIDVALIDITY {validity}] valid\r\n* OK [UIDNEXT {next}] next\r\n{tag} OK [{}] opened\r\n",
                            if verb == "SELECT" { "READ-WRITE" } else { "READ-ONLY" }
                        )?;
                    }
                    None => {
                        open = None;
                        write!(out, "{tag} NO no such mailbox\r\n")?;
                    }
                }
            }
            "UID FETCH" => {
                let Some(index) = open else {
                    write!(out, "{tag} BAD no mailbox is open\r\n")?;
                    out.flush()?;
                    continue;
                };
                let (set, items) = arguments.split_once(' ').unwrap_or((&arguments, ""));
                let wants_body = items.to_ascii_uppercase().contains("BODY.PEEK[]");
                let only_uid = items.trim() == "(UID)" || items.trim().eq_ignore_ascii_case("UID");
                if !fetch(&mut out, state, index, set, wants_body, only_uid)? {
                    // The connection was cut on purpose.
                    return Ok(());
                }
                write!(out, "{tag} OK fetched\r\n")?;
            }
            _ => write!(out, "{tag} BAD the mini server does not know {verb}\r\n")?,
        }
        out.flush()?;
    }
}

/// The folder name that starts `arguments` (quoted or bare) and the rest.
fn take_name(arguments: &str) -> (String, &str) {
    let arguments = arguments.trim_start();
    if let Some(rest) = arguments.strip_prefix('"') {
        let mut end = 0;
        let mut escaped = false;
        for (index, character) in rest.char_indices() {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                end = index;
                break;
            }
        }
        (unquote(&arguments[..end + 2]), &rest[end + 1..])
    } else {
        let end = arguments.find(' ').unwrap_or(arguments.len());
        (arguments[..end].to_owned(), &arguments[end..])
    }
}

/// Answers one `APPEND name [(flags)] ["date"] {n}` (or `~{n}`): asks for
/// the literal, reads it and stores the message under the next UID.
/// Returns `false` if the connection was cut.
fn append(
    reader: &mut BufReader<TcpStream>,
    out: &mut std::io::BufWriter<TcpStream>,
    state: &Arc<Mutex<State>>,
    tag: &str,
    arguments: &str,
) -> std::io::Result<bool> {
    use std::io::Read;
    let (name, rest) = take_name(arguments);
    let flags = rest
        .split_once('(')
        .and_then(|(_, after)| after.split_once(')'))
        .map(|(flags, _)| flags.to_owned())
        .unwrap_or_default();
    let date = rest
        .split('"')
        .nth(1)
        .map_or_else(|| "01-Jan-2024 00:00:00 +0000".to_owned(), str::to_owned);
    let size: Option<usize> = rest
        .rsplit_once('{')
        .and_then(|(_, after)| after.trim_end_matches('}').trim_end_matches('+').parse().ok());
    let refusal = {
        let state = state.lock().unwrap();
        match state.folders.iter().find(|folder| folder.name == name) {
            None => Some("[TRYCREATE] no such mailbox".to_owned()),
            Some(folder) if !matches!(folder.messages, Messages::List(_)) => {
                Some("this folder is read-only".to_owned())
            }
            Some(_) => state.refuse_appends.clone(),
        }
    };
    let (Some(size), None) = (size, &refusal) else {
        let text = refusal.unwrap_or_else(|| "the mini server cannot read that APPEND".to_owned());
        write!(out, "{tag} NO {text}\r\n")?;
        return Ok(true);
    };
    write!(out, "+ go ahead\r\n")?;
    out.flush()?;
    let mut bytes = vec![0u8; size];
    reader.read_exact(&mut bytes)?;
    let mut end_of_command = String::new();
    reader.read_line(&mut end_of_command)?;
    {
        let mut state = state.lock().unwrap();
        match &mut state.lose_appends {
            (0, 0) => {}
            (0, times) => {
                *times -= 1;
                drop(state);
                out.flush()?;
                let _ = out.get_ref().shutdown(std::net::Shutdown::Both);
                return Ok(false);
            }
            (skip, _) => *skip -= 1,
        }
    }
    let (uid, validity, uidplus, cut) = {
        let mut state = state.lock().unwrap();
        state.appended += 1;
        let cut = state.drop_after_append == Some(state.appended);
        if cut {
            state.drop_after_append = None;
        }
        let uidplus = state.uidplus;
        let Some(folder) = state.folders.iter_mut().find(|folder| folder.name == name) else {
            return Ok(true);
        };
        let uid = folder.uid_next();
        if let Messages::List(list) = &mut folder.messages {
            list.push(MiniMessage {
                uid,
                flags,
                internal_date: date,
                bytes,
            });
        }
        (uid, folder.uid_validity, uidplus, cut)
    };
    if cut {
        out.flush()?;
        let _ = out.get_ref().shutdown(std::net::Shutdown::Both);
        return Ok(false);
    }
    if uidplus {
        write!(out, "{tag} OK [APPENDUID {validity} {uid}] appended\r\n")?;
    } else {
        write!(out, "{tag} OK appended\r\n")?;
    }
    Ok(true)
}

/// Answers one `UID FETCH`. Returns `false` if the connection was cut.
fn fetch(
    out: &mut std::io::BufWriter<TcpStream>,
    state: &Arc<Mutex<State>>,
    index: usize,
    set: &str,
    wants_body: bool,
    only_uid: bool,
) -> std::io::Result<bool> {
    // A snapshot of what is needed, so the lock is not held while writing.
    let (highest, generated, listed) = {
        let state = state.lock().unwrap();
        match &state.folders[index].messages {
            Messages::Generated { count, body_bytes } => (*count, Some(*body_bytes), Vec::new()),
            Messages::List(list) => (
                list.iter().map(|message| message.uid).max().unwrap_or(0),
                None,
                list.iter().map(|message| message.uid).collect::<Vec<u32>>(),
            ),
        }
    };
    for (start, end) in parse_set(set, highest) {
        for uid in start.max(1)..=end.min(highest) {
            let sequence = match generated {
                Some(_) => uid,
                None => match listed.iter().position(|known| *known == uid) {
                    Some(position) => position as u32 + 1,
                    None => continue,
                },
            };
            if only_uid {
                write!(out, "* {sequence} FETCH (UID {uid})\r\n")?;
                continue;
            }
            let (flags, date, stored) = match generated {
                Some(_) => (String::new(), "01-Feb-2020 12:34:56 +0000".to_owned(), None),
                None => {
                    let state = state.lock().unwrap();
                    let Messages::List(list) = &state.folders[index].messages else {
                        continue;
                    };
                    let Some(message) = list.iter().find(|message| message.uid == uid) else {
                        continue;
                    };
                    (
                        message.flags.clone(),
                        message.internal_date.clone(),
                        Some(message.bytes.clone()),
                    )
                }
            };
            let length = match (&stored, generated) {
                (Some(bytes), _) => bytes.len(),
                (None, Some(body_bytes)) => generated_len(uid, body_bytes),
                (None, None) => continue,
            };
            write!(
                out,
                "* {sequence} FETCH (UID {uid} FLAGS ({flags}) INTERNALDATE \"{date}\" RFC822.SIZE {length}"
            )?;
            if !wants_body {
                write!(out, ")\r\n")?;
                continue;
            }
            let (cut, delay) = {
                let mut state = state.lock().unwrap();
                state.bodies_sent += 1;
                if state.mark_seen_on_fetch
                    && let Messages::List(list) = &mut state.folders[index].messages
                    && let Some(message) = list.iter_mut().find(|message| message.uid == uid)
                    && !message.flags.contains("\\Seen")
                {
                    message.flags = format!("{} \\Seen", message.flags).trim().to_owned();
                }
                let cut = state.drop_during_body == Some(state.bodies_sent);
                if cut {
                    state.drop_during_body = None;
                }
                (cut, state.delay_per_body)
            };
            if !delay.is_zero() {
                out.flush()?;
                std::thread::sleep(delay);
            }
            write!(out, " BODY[] {{{length}}}\r\n")?;
            // A message is written in pieces, so that a large generated
            // one never exists whole in the server's memory.
            let limit = if cut { length / 2 } else { length };
            let mut written = 0usize;
            let pieces: Box<dyn Iterator<Item = Vec<u8>>> = match (stored, generated) {
                (Some(bytes), _) => Box::new(std::iter::once(bytes)),
                (None, Some(body_bytes)) => Box::new(generated_pieces(uid, body_bytes)),
                (None, None) => Box::new(std::iter::empty()),
            };
            for piece in pieces {
                let take = piece.len().min(limit - written);
                out.write_all(&piece[..take])?;
                written += take;
                if written >= limit {
                    break;
                }
            }
            if cut {
                out.flush()?;
                let _ = out.get_ref().shutdown(std::net::Shutdown::Both);
                return Ok(false);
            }
            write!(out, ")\r\n")?;
        }
    }
    Ok(true)
}
