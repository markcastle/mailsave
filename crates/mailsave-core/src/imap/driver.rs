//! The I/O loop: one connection, one command at a time.
//!
//! The protocol library (`imap-next`) is a state machine with no I/O of its
//! own. It says "write these bytes" or "I need more input" and turns input
//! into events. [`Driver`] is the loop around it that MailSave owns
//! (ADR 0001, item 1): it moves bytes between the state machine and the
//! stream, and adds everything the library leaves to its user.
//!
//! - **Any stream.** The connection is a boxed [`ImapStream`]: plain TCP, a
//!   rustls stream, the legacy TLS backend or an in-memory pipe in tests.
//!   The driver neither knows nor cares which.
//! - **Timeouts** on every command (specification RL-5), as a limit on the
//!   whole command or on silence, chosen by the caller with [`Wait`].
//! - **A size limit** on every response (RL-4). The library keeps at most
//!   that many bytes of a response and keeps the framing correct past it,
//!   so a server announcing a 4 GiB literal cannot make MailSave allocate
//!   it.
//! - **Survival of bad responses** (LG-2). A response the strict parser
//!   rejects comes back as raw bytes in [`Exchange::rejected`]; the caller
//!   decides whether the tolerant parser can use it. If the rejected line
//!   is the command's own completion, recognised by its tag, the command
//!   still completes (recorded as [`Quirk::CompletionRecovered`]).
//! - **The audit** of every command sent, by name, and the rule that a
//!   source session sends only reading commands (IM-11).
//! - **The transcript**, when switched on, with sign-in commands replaced by
//!   a placeholder.
//!
//! # When a connection becomes unusable
//!
//! After a timeout, an I/O error or an unexpected end of stream the driver
//! cannot know what the server will send next, so it marks itself broken and
//! refuses further commands with [`ImapError::SessionUnusable`]. A response
//! that merely fails to parse does not break the connection, because the
//! library keeps the framing intact.
//!
//! Two rarer cases also end the session, because the library's sending side
//! would otherwise be out of step with the server and hold back every later
//! command: a command that the server completes before it was fully sent
//! (a `NO` in answer to a literal announcement, where the library only
//! recognises `BAD`), and an `AUTHENTICATE` whose completion does not parse.
//!
//! # Secrets
//!
//! Commands that carry credentials pass through this module on their way to
//! the wire. They are never formatted with `Debug` (the library's `Secret`
//! wrapper prints its content in debug builds), never written to the
//! transcript, and dropped as soon as the library reports them sent.

use std::time::Duration;

use imap_next::client::{Client, Error as ClientError, Event, Options as ClientOptions};
use imap_next::{Interrupt, Io, State};
use imap_types::IntoStatic;
use imap_types::auth::{AuthMechanism, AuthenticateData};
use imap_types::command::{Command, CommandBody};
use imap_types::fetch::{MacroOrMessageDataItemNames, MessageDataItemName};
use imap_types::flag::{Flag, StoreType};
use imap_types::response::{
    Code, CommandContinuationRequest, Data, Greeting as WireGreeting, GreetingKind as WireGreetingKind, Status,
    StatusBody, StatusKind,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

use super::audit::{CommandAudit, is_destination_safe, is_flag_sync_verb, is_source_safe};
use super::error::{ImapError, TimeoutKind, server_text};
use super::options::{GreetingMode, SessionOptions};
use super::quirk::{Quirk, QuirkLog};
use super::transcript::{Transcript, excerpt};

/// Size of the buffer one read from the stream fills.
const READ_BUFFER_BYTES: usize = 64 * 1024;

/// How many bytes are handed to the stream in one write.
const WRITE_PIECE_BYTES: usize = 64 * 1024;

/// How many bytes of an over-long response are kept to describe it.
const OVERSIZED_PREFIX_BYTES: usize = 512;

/// How long closing the stream may take before it is simply dropped.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// A connected byte stream the adapter can talk IMAP over.
///
/// Implemented for everything that is `AsyncRead + AsyncWrite + Unpin +
/// Send`, so a `TcpStream`, a TLS stream and a `tokio::io::DuplexStream`
/// all qualify. The sibling `tls` module produces these; this module only
/// consumes them.
///
/// This is the very trait the `tls` module returns its streams as
/// ([`crate::tls::MailStream`]), under the name this module has always used,
/// so a `Box<dyn MailStream>` from [`crate::tls::connect`] is handed to
/// [`ImapConnection::open`](super::ImapConnection::open) as it is.
pub use crate::tls::MailStream as ImapStream;

/// How long the driver waits for a command (specification RL-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// The whole command must finish within the metadata timeout. For
    /// sign-in and commands with one short answer.
    Total,
    /// The server may not stay silent for longer than the metadata timeout.
    /// For listings whose length grows with the mailbox.
    ListingIdle,
    /// The server may not stay silent for longer than the body idle
    /// timeout, and may not take longer than that to accept the next piece
    /// of an upload. For fetching and for appending a message.
    BodyIdle,
}

/// A resolved [`Wait`]: either a fixed end, or a maximum silence.
#[derive(Debug, Clone, Copy)]
enum Deadline {
    Total { end: Instant, limit: Duration },
    Idle { limit: Duration },
}

impl Deadline {
    /// How long the next read or write may take, or `None` if a total
    /// deadline has already passed.
    fn allowance(&self) -> Option<Duration> {
        match self {
            Self::Total { end, .. } => {
                let left = end.saturating_duration_since(Instant::now());
                (!left.is_zero()).then_some(left)
            }
            Self::Idle { limit } => Some(*limit),
        }
    }

    fn timeout_error(&self, during: &'static str) -> ImapError {
        let (limit, kind) = match self {
            Self::Total { limit, .. } => (limit, TimeoutKind::Total),
            Self::Idle { limit } => (limit, TimeoutKind::Idle),
        };
        ImapError::Timeout {
            during,
            seconds: limit.as_secs(),
            kind,
        }
    }
}

/// How the server completed a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionKind {
    /// `OK`: it worked.
    Ok,
    /// `NO`: the server refused.
    No,
    /// `BAD`: the server did not understand the command.
    Bad,
}

/// The tagged line that ended a command.
#[derive(Debug)]
pub(crate) struct Completion {
    /// The status word.
    pub kind: CompletionKind,
    /// The response code, when the line parsed and had one. Always `None`
    /// for a completion that did not parse and was recognised by its tag
    /// (a [`Quirk::CompletionRecovered`] is recorded for those).
    pub code: Option<Code<'static>>,
    /// The human-readable text, shortened and without control characters.
    pub text: String,
}

/// Everything the server sent in answer to one command.
#[derive(Debug)]
pub(crate) struct Exchange {
    /// Untagged data responses, in order. Empty when the command was run
    /// with a sink, which received them instead.
    pub data: Vec<Data<'static>>,
    /// Untagged `OK`, `NO` and `BAD` responses, in order.
    pub statuses: Vec<StatusBody<'static>>,
    /// Raw bytes of each response the strict parser rejected, in order.
    /// The caller may try the tolerant parser on them, and must record a
    /// quirk for each one it cannot use.
    pub rejected: Vec<Vec<u8>>,
    /// How many responses were over the size limit and discarded. Each has
    /// already been recorded as [`Quirk::OversizedResponse`].
    pub oversized: usize,
    /// The tagged completion.
    pub completion: Completion,
}

/// What the server said first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GreetingInfo {
    /// True if the server greeted with `PREAUTH`.
    pub preauthenticated: bool,
    /// The capability list from the greeting's response code, if any.
    pub capabilities: Option<Vec<String>>,
    /// The greeting's text, shortened.
    pub text: String,
}

/// A command the library cannot express, sent as fixed text.
///
/// Both parts are `&'static str`, so they can only be written into the
/// source code, never assembled from user or server data. That is what
/// keeps this path free of injection (specification IM-5) without a second
/// encoder.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawCommand {
    /// The command name, as recorded in the audit.
    pub verb: &'static str,
    /// The arguments, already in wire form.
    pub arguments: &'static str,
}

/// The callback of a SASL exchange: given a decoded server challenge, it
/// returns the response to send.
pub(crate) type Responder<'a> = dyn FnMut(&[u8]) -> Result<Vec<u8>, ImapError> + Send + 'a;

/// A callback that receives each data response of a command as it arrives.
pub(crate) type DataSink<'a> = dyn FnMut(Data<'static>) + Send + 'a;

/// How one command's answer is collected.
struct Collect<'r, 's> {
    /// The SASL responder, for `AUTHENTICATE` only.
    respond: Option<&'r mut Responder<'r>>,
    /// Where data responses go instead of [`Exchange::data`], if anywhere.
    sink: Option<&'s mut DataSink<'s>>,
    /// Whether the command is already on the wire (true for a raw command)
    /// or the library still has to write it.
    fully_sent: bool,
}

/// One step of the event loop.
enum Step {
    /// The library decoded something.
    Event(Box<Event>),
    /// The strict parser rejected a response; these are its raw bytes.
    Rejected(Vec<u8>),
    /// A response was over the size limit; this is how it began.
    Oversized(Vec<u8>),
}

/// What a connection is used for, which decides the commands it may send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Not yet a session: greeting, capabilities, sign-in.
    Connecting,
    /// A source mailbox: reading commands only (IM-11).
    Source,
    /// A destination mailbox: reading commands, `CREATE` and `APPEND`.
    Destination,
}

/// One connection and the state machine that speaks IMAP on it.
pub(crate) struct Driver {
    stream: Box<dyn ImapStream>,
    client: Client,
    read_buffer: Vec<u8>,
    next_tag: u32,
    options: SessionOptions,
    audit: CommandAudit,
    transcript: Option<Transcript>,
    quirks: QuirkLog,
    /// Which commands the session may send.
    role: Role,
    /// True while a sign-in command is being sent: nothing it writes goes
    /// to the transcript.
    mute_sent: bool,
    broken: bool,
    last_activity: Instant,
}

impl std::fmt::Debug for Driver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The stream and the state machine are deliberately not shown: the
        // state machine may hold a queued sign-in command.
        f.debug_struct("Driver")
            .field("next_tag", &self.next_tag)
            .field("role", &self.role)
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

impl Driver {
    /// Wraps a connected stream. Nothing is read or written yet.
    pub(crate) fn new(stream: Box<dyn ImapStream>, options: SessionOptions) -> Self {
        let mut client_options = ClientOptions::default();
        client_options.crlf_relaxed = options.crlf_relaxed;
        client_options.max_response_size = options.max_response_size();
        client_options.discard_greeting = options.greeting == GreetingMode::AlreadyConsumed;
        Self {
            stream,
            client: Client::new(client_options),
            read_buffer: vec![0; READ_BUFFER_BYTES],
            next_tag: 0,
            transcript: options.capture_transcript.then(Transcript::default),
            options,
            audit: CommandAudit::default(),
            quirks: QuirkLog::default(),
            role: Role::Connecting,
            mute_sent: false,
            broken: false,
            last_activity: Instant::now(),
        }
    }

    /// The commands sent so far.
    pub(crate) fn audit(&self) -> &CommandAudit {
        &self.audit
    }

    /// The transcript, if capture was switched on.
    pub(crate) fn transcript(&self) -> Option<&Transcript> {
        self.transcript.as_ref()
    }

    /// The session's quirk log.
    pub(crate) fn quirks(&mut self) -> &mut QuirkLog {
        &mut self.quirks
    }

    /// The options the session runs under.
    pub(crate) fn options(&self) -> &SessionOptions {
        &self.options
    }

    /// From now on, refuse every command a source session must not send.
    pub(crate) fn restrict_to_source_commands(&mut self) {
        self.role = Role::Source;
    }

    /// From now on, refuse every command a destination session must not
    /// send: everything but reading, `CREATE` and `APPEND`.
    pub(crate) fn restrict_to_destination_commands(&mut self) {
        self.role = Role::Destination;
    }

    /// Time since the last command finished (or since the connection was
    /// wrapped). The caller uses it to decide when a keepalive is due.
    pub(crate) fn idle_for(&self) -> Duration {
        self.last_activity.elapsed()
    }

    /// Closes the stream and refuses every further command. Errors while
    /// closing are ignored: the connection is being given up either way.
    pub(crate) async fn close(&mut self) {
        self.broken = true;
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.stream.shutdown()).await;
    }

    /// Reads the server's greeting.
    ///
    /// # Errors
    ///
    /// [`ImapError::ServerRefused`] for a `BYE` greeting,
    /// [`ImapError::GreetingUnreadable`] if the first line is not a
    /// greeting, and the I/O and timeout errors. All leave the driver
    /// broken.
    pub(crate) async fn read_greeting(&mut self) -> Result<GreetingInfo, ImapError> {
        const DURING: &str = super::error::GREETING_STEP;
        let deadline = self.deadline(Wait::Total);
        loop {
            match self.step(&deadline, DURING).await? {
                Step::Event(event) => {
                    if let Event::GreetingReceived { greeting } = *event {
                        return self.accept_greeting(greeting);
                    }
                }
                Step::Rejected(raw) | Step::Oversized(raw) => {
                    self.broken = true;
                    return Err(ImapError::GreetingUnreadable { excerpt: excerpt(&raw) });
                }
            }
        }
    }

    fn accept_greeting(&mut self, greeting: WireGreeting<'static>) -> Result<GreetingInfo, ImapError> {
        let text = server_text(greeting.text.inner());
        if greeting.kind == WireGreetingKind::Bye {
            self.broken = true;
            return Err(ImapError::ServerRefused { text });
        }
        let capabilities = match &greeting.code {
            Some(Code::Capability(list)) => Some(list.as_ref().iter().map(ToString::to_string).collect()),
            _ => None,
        };
        Ok(GreetingInfo {
            preauthenticated: greeting.kind == WireGreetingKind::PreAuth,
            capabilities,
            text,
        })
    }

    /// Sends one command built with the library's types and collects the
    /// answer up to its tagged completion.
    ///
    /// The command's parameters were validated and will be encoded by the
    /// library (IM-5). The command's name goes to the audit before anything
    /// is written.
    ///
    /// # Errors
    ///
    /// [`ImapError::ForbiddenOnSource`] if the session is a source session
    /// and the command is not a reading one (nothing is sent),
    /// [`ImapError::SessionUnusable`] if an earlier failure broke the
    /// connection, and the I/O, timeout and end-of-stream errors. A `NO` or
    /// `BAD` completion is not an error here: it is in the returned
    /// [`Exchange`].
    pub(crate) async fn run(&mut self, body: CommandBody<'_>, wait: Wait) -> Result<Exchange, ImapError> {
        self.run_streaming(body, wait, None).await
    }

    /// Like [`Driver::run`], but hands each data response to `sink` as it
    /// arrives instead of collecting it in [`Exchange::data`].
    ///
    /// For commands whose answer grows with the mailbox, such as listing
    /// every UID of a folder with a million messages: the caller keeps the
    /// few bytes it needs from each response and the rest is dropped at
    /// once, so memory does not grow with the typed responses.
    ///
    /// # Errors
    ///
    /// As [`Driver::run`].
    pub(crate) async fn run_streaming<'s>(
        &mut self,
        body: CommandBody<'_>,
        wait: Wait,
        sink: Option<&'s mut DataSink<'s>>,
    ) -> Result<Exchange, ImapError> {
        let verb = body.name();
        self.check_allowed(verb, fetch_marks_seen(&body) || store_is_forbidden(&body))?;
        let tag = self.new_tag();
        // AUTHENTICATE normally goes through `Driver::authenticate`. If one
        // is ever passed here with an initial response, it is still kept
        // out of the transcript.
        let secret = matches!(body, CommandBody::Login { .. } | CommandBody::Authenticate { .. });
        let uid = is_uid_form(&body);
        let command = Command::new(tag.clone(), body)
            .map_err(|_| invalid_parameter("command tag"))?
            .into_static();
        self.audit.record(verb, uid);
        if secret {
            self.note_secret_command(&tag, verb, "");
        }
        self.client.enqueue_command(command);
        let deadline = self.deadline(wait);
        let parts = Collect {
            respond: None,
            sink,
            fully_sent: false,
        };
        let result = self.collect_until(&tag, verb, deadline, parts).await;
        self.mute_sent = false;
        result
    }

    /// Sends a fixed-text command the library has no type for.
    ///
    /// The line is written straight to the stream. This is only safe while
    /// the library has nothing queued, which holds because the driver runs
    /// one command to completion before the next.
    ///
    /// # Errors
    ///
    /// As [`Driver::run`].
    pub(crate) async fn run_raw(&mut self, command: RawCommand, wait: Wait) -> Result<Exchange, ImapError> {
        self.check_allowed(command.verb, false)?;
        let tag = self.new_tag();
        let line = format!("{tag} {} {}\r\n", command.verb, command.arguments);
        self.audit.record(command.verb, false);
        let deadline = self.deadline(wait);
        self.write(line.as_bytes(), &deadline, command.verb).await?;
        let parts = Collect {
            respond: None,
            sink: None,
            fully_sent: true,
        };
        self.collect_until(&tag, command.verb, deadline, parts).await
    }

    /// Runs `AUTHENTICATE` with the given SASL mechanism.
    ///
    /// `respond` is called with each server challenge (already
    /// base64-decoded) and returns the response to send (not yet encoded).
    /// If it returns an error, the exchange is cancelled with `*` as RFC
    /// 3501 section 6.2.2 prescribes and that error is returned once the
    /// server has answered.
    ///
    /// Nothing the client sends during the exchange is written to the
    /// transcript.
    ///
    /// # Errors
    ///
    /// As [`Driver::run`], plus whatever `respond` returned.
    pub(crate) async fn authenticate(
        &mut self,
        mechanism: AuthMechanism<'static>,
        respond: &mut Responder<'_>,
    ) -> Result<Exchange, ImapError> {
        const VERB: &str = "AUTHENTICATE";
        self.check_allowed(VERB, false)?;
        let tag = self.new_tag();
        let mechanism_name = mechanism.to_string();
        let command = Command::new(tag.clone(), CommandBody::authenticate(mechanism))
            .map_err(|_| invalid_parameter("command tag"))?
            .into_static();
        self.audit.record(VERB, false);
        self.note_secret_command(&tag, VERB, &mechanism_name);
        self.client.enqueue_command(command);
        let deadline = self.deadline(Wait::Total);
        let parts = Collect {
            respond: Some(respond),
            sink: None,
            fully_sent: false,
        };
        let result = self.collect_until(&tag, VERB, deadline, parts).await;
        self.mute_sent = false;
        result
    }

    /// `forbidden_form` is true for a command whose name is allowed but
    /// whose arguments are not: a fetch that would mark a message as read,
    /// or a `STORE` that is anything but "add or remove these flags, by
    /// UID, and never `\Deleted`".
    fn check_allowed(&self, verb: &'static str, forbidden_form: bool) -> Result<(), ImapError> {
        if self.broken {
            return Err(ImapError::SessionUnusable);
        }
        match self.role {
            Role::Connecting => Ok(()),
            Role::Source if !is_source_safe(verb) || forbidden_form => Err(ImapError::ForbiddenOnSource { verb }),
            // A fetch that would mark a message as read changes a message
            // the app may not have created, so a destination refuses it too.
            Role::Destination if !(is_destination_safe(verb) || is_flag_sync_verb(verb)) || forbidden_form => {
                Err(ImapError::ForbiddenOnDestination { verb })
            }
            Role::Source | Role::Destination => Ok(()),
        }
    }

    fn new_tag(&mut self) -> String {
        self.next_tag = self.next_tag.wrapping_add(1);
        format!("M{:04}", self.next_tag)
    }

    /// Records a placeholder for a command that carries credentials and
    /// stops the transcript from seeing what is written until it is done.
    fn note_secret_command(&mut self, tag: &str, verb: &str, detail: &str) {
        self.mute_sent = true;
        if let Some(transcript) = &mut self.transcript {
            let detail = if detail.is_empty() {
                String::new()
            } else {
                format!(" {detail}")
            };
            transcript.note_client(format!("{tag} {verb}{detail} <credentials removed>"));
        }
    }

    fn deadline(&self, wait: Wait) -> Deadline {
        match wait {
            Wait::Total => {
                let limit = self.options.metadata_timeout;
                Deadline::Total {
                    end: Instant::now() + limit,
                    limit,
                }
            }
            Wait::ListingIdle => Deadline::Idle {
                limit: self.options.metadata_timeout,
            },
            Wait::BodyIdle => Deadline::Idle {
                limit: self.options.body_idle_timeout,
            },
        }
    }

    /// The heart of the driver: pumps events until the command tagged `tag`
    /// completes.
    ///
    async fn collect_until(
        &mut self,
        tag: &str,
        verb: &'static str,
        deadline: Deadline,
        parts: Collect<'_, '_>,
    ) -> Result<Exchange, ImapError> {
        let Collect {
            mut respond,
            mut sink,
            mut fully_sent,
        } = parts;
        let authenticating = respond.is_some();
        let mut data = Vec::new();
        let mut statuses = Vec::new();
        let mut rejected = Vec::new();
        let mut oversized = 0;
        // The text of an untagged BYE, if one arrived: the server is about
        // to hang up, and the end of stream that follows is explained by it.
        let mut bye: Option<String> = None;
        // An error from the SASL responder, returned once the server has
        // acknowledged the cancellation.
        let mut responder_error: Option<ImapError> = None;
        // `fully_sent` tracks whether the library finished writing the
        // command. A command with a synchronising literal is written in two
        // parts, and the library only abandons the second part when the
        // server answers the first with BAD. If the server completes the
        // command in any other way before it was fully sent (a NO, or a
        // line that does not parse), the library is left waiting to send
        // the literal and would hold back every later command. The
        // connection is then given up rather than left to time out.

        let completion = loop {
            let step = match self.step(&deadline, verb).await {
                Ok(step) => step,
                Err(ImapError::ConnectionClosed { during }) if bye.is_some() => {
                    return Err(ImapError::ServerBye {
                        during,
                        text: bye.take().unwrap_or_default(),
                    });
                }
                Err(error) => return Err(error),
            };
            let event = match step {
                Step::Event(event) => *event,
                Step::Rejected(raw) => {
                    if let Some(completion) = recover_completion(&raw, tag) {
                        self.quirks.record(Quirk::CompletionRecovered {
                            during: verb,
                            excerpt: excerpt(&raw),
                        });
                        if authenticating || !fully_sent {
                            self.broken = true;
                        }
                        break completion;
                    }
                    rejected.push(raw);
                    continue;
                }
                Step::Oversized(prefix) => {
                    oversized += 1;
                    self.quirks.record(Quirk::OversizedResponse {
                        during: verb,
                        limit_bytes: u64::from(self.options.max_response_size()),
                        excerpt: excerpt(&prefix),
                    });
                    continue;
                }
            };
            match event {
                Event::CommandSent { .. } => fully_sent = true,
                Event::DataReceived { data: item } => match sink.as_mut() {
                    Some(sink) => sink(item),
                    None => data.push(item),
                },
                Event::StatusReceived { status } => match status {
                    Status::Tagged(tagged) if tagged.tag.inner() == tag => {
                        if !fully_sent {
                            self.broken = true;
                        }
                        break completion_of(tagged.body);
                    }
                    Status::Tagged(tagged) => self.quirks.record(Quirk::UnrecognisedResponse {
                        during: verb,
                        excerpt: format!("a completion for the unknown tag {}", server_text(tagged.tag.inner())),
                    }),
                    Status::Untagged(body) => statuses.push(body),
                    Status::Bye(body) => bye = Some(server_text(body.text.inner())),
                },
                // The server refused a literal the command needed to send.
                Event::CommandRejected { status, .. } | Event::AuthenticateStatusReceived { status, .. } => {
                    match status {
                        Status::Tagged(tagged) => break completion_of(tagged.body),
                        Status::Untagged(body) => break completion_of(body),
                        Status::Bye(body) => bye = Some(server_text(body.text.inner())),
                    }
                }
                Event::AuthenticateContinuationRequestReceived {
                    continuation_request, ..
                } => {
                    let challenge = challenge_bytes(&continuation_request);
                    let answer = match respond.as_mut() {
                        Some(respond) if responder_error.is_none() => respond(&challenge),
                        _ => Err(ImapError::SessionUnusable),
                    };
                    let reply = match answer {
                        Ok(bytes) => AuthenticateData::r#continue(bytes),
                        Err(error) => {
                            responder_error.get_or_insert(error);
                            AuthenticateData::Cancel
                        }
                    };
                    // The library accepts the data whenever it has just
                    // asked for it, which is the case here.
                    let _ = self.client.set_authenticate_data(reply);
                }
                Event::ContinuationRequestReceived { .. } => {
                    self.quirks.record(Quirk::UnrecognisedResponse {
                        during: verb,
                        excerpt: "a continuation request (+) that nothing was waiting for".into(),
                    });
                }
                _ => {}
            }
        };
        self.last_activity = Instant::now();
        if let Some(error) = responder_error {
            return Err(error);
        }
        Ok(Exchange {
            data,
            statuses,
            rejected,
            oversized,
            completion,
        })
    }

    /// Advances the state machine until it has something to report, doing
    /// the reads and writes it asks for.
    async fn step(&mut self, deadline: &Deadline, during: &'static str) -> Result<Step, ImapError> {
        loop {
            match self.client.next() {
                Ok(event) => return Ok(Step::Event(Box::new(event))),
                Err(Interrupt::Io(Io::Output(bytes))) => self.write(&bytes, deadline, during).await?,
                Err(Interrupt::Io(Io::NeedMoreInput)) => self.read(deadline, during).await?,
                Err(Interrupt::Error(error)) => {
                    return Ok(match error {
                        ClientError::MalformedMessage { discarded_bytes }
                        | ClientError::ExpectedCrlfGotLf { discarded_bytes } => {
                            Step::Rejected(discarded_bytes.declassify().to_vec())
                        }
                        ClientError::ResponseTooLong { discarded_bytes } => {
                            let kept = discarded_bytes.declassify();
                            Step::Oversized(kept[..kept.len().min(OVERSIZED_PREFIX_BYTES)].to_vec())
                        }
                    });
                }
            }
        }
    }

    async fn write(&mut self, bytes: &[u8], deadline: &Deadline, during: &'static str) -> Result<(), ImapError> {
        if !self.mute_sent
            && let Some(transcript) = &mut self.transcript
        {
            transcript.sent(bytes);
        }
        // Written a piece at a time, each piece under the deadline's
        // allowance: for an idle deadline that bounds the time the server
        // may take to accept the next piece, not the whole upload, so a
        // large message on a slow line is not cut off while it is moving.
        for piece in bytes.chunks(WRITE_PIECE_BYTES) {
            let Some(allowance) = deadline.allowance() else {
                self.broken = true;
                return Err(deadline.timeout_error(during));
            };
            let stream = &mut self.stream;
            let outcome = tokio::time::timeout(allowance, async {
                stream.write_all(piece).await?;
                stream.flush().await
            })
            .await;
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(source)) => {
                    self.broken = true;
                    return Err(ImapError::Io { during, source });
                }
                Err(_) => {
                    self.broken = true;
                    return Err(deadline.timeout_error(during));
                }
            }
        }
        Ok(())
    }

    async fn read(&mut self, deadline: &Deadline, during: &'static str) -> Result<(), ImapError> {
        let Some(allowance) = deadline.allowance() else {
            self.broken = true;
            return Err(deadline.timeout_error(during));
        };
        match tokio::time::timeout(allowance, self.stream.read(&mut self.read_buffer)).await {
            Ok(Ok(0)) => {
                self.broken = true;
                Err(ImapError::ConnectionClosed { during })
            }
            Ok(Ok(count)) => {
                let bytes = &self.read_buffer[..count];
                if let Some(transcript) = &mut self.transcript {
                    transcript.received(bytes);
                }
                self.client.enqueue_input(bytes);
                Ok(())
            }
            Ok(Err(source)) => {
                self.broken = true;
                Err(ImapError::Io { during, source })
            }
            Err(_) => {
                self.broken = true;
                Err(deadline.timeout_error(during))
            }
        }
    }
}

fn invalid_parameter(what: &'static str) -> ImapError {
    ImapError::InvalidParameter {
        what,
        reason: "it contains a character IMAP does not allow there",
    }
}

fn completion_of(body: StatusBody<'static>) -> Completion {
    let kind = match body.kind {
        StatusKind::Ok => CompletionKind::Ok,
        StatusKind::No => CompletionKind::No,
        StatusKind::Bad => CompletionKind::Bad,
    };
    Completion {
        kind,
        text: server_text(body.text.inner()),
        code: body.code,
    }
}

/// Recognises a rejected line as the completion of the command tagged
/// `tag` (ADR 0001, item 2).
///
/// The line must start with the tag and a space, followed by `OK`, `NO` or
/// `BAD` in any letter case. Anything after the status word is kept as text;
/// no response code is read from a line that did not parse, so for example
/// a broken `[APPENDUID ...` is never mistaken for a valid one.
fn recover_completion(raw: &[u8], tag: &str) -> Option<Completion> {
    let rest = raw.strip_prefix(tag.as_bytes())?.strip_prefix(b" ")?;
    let line_end = rest
        .iter()
        .position(|b| matches!(b, b'\r' | b'\n'))
        .unwrap_or(rest.len());
    let line = &rest[..line_end];
    let word_end = line.iter().position(|&b| b == b' ').unwrap_or(line.len());
    let (word, text) = line.split_at(word_end);
    let kind = if word.eq_ignore_ascii_case(b"OK") {
        CompletionKind::Ok
    } else if word.eq_ignore_ascii_case(b"NO") {
        CompletionKind::No
    } else if word.eq_ignore_ascii_case(b"BAD") {
        CompletionKind::Bad
    } else {
        return None;
    };
    Some(Completion {
        kind,
        code: None,
        text: server_text(String::from_utf8_lossy(text).trim()),
    })
}

/// The bytes of a SASL challenge. A continuation that was not base64 (a
/// plain-text prompt) counts as an empty challenge.
fn challenge_bytes(request: &CommandContinuationRequest<'_>) -> Vec<u8> {
    match request {
        CommandContinuationRequest::Base64(bytes) => bytes.to_vec(),
        CommandContinuationRequest::Basic(_) => Vec::new(),
    }
}

/// True for the `UID` form of a command.
fn is_uid_form(body: &CommandBody<'_>) -> bool {
    match body {
        CommandBody::Fetch { uid, .. }
        | CommandBody::Store { uid, .. }
        | CommandBody::Copy { uid, .. }
        | CommandBody::Search { uid, .. }
        | CommandBody::Move { uid, .. } => *uid,
        CommandBody::ExpungeUid { .. } => true,
        _ => false,
    }
}

/// True for a `STORE` that flag sync never sends (FS-3): one without
/// `UID`, one that replaces the whole flag list instead of adding or
/// removing named flags, and one that names `\Deleted`. The driver
/// refuses these on every session, so no caller can mark a destination
/// message for deletion or wipe flags it did not mean to touch.
fn store_is_forbidden(body: &CommandBody<'_>) -> bool {
    let CommandBody::Store { kind, flags, uid, .. } = body else {
        return false;
    };
    !*uid || matches!(kind, StoreType::Replace) || flags.iter().any(|flag| matches!(flag, Flag::Deleted))
}

/// True if a FETCH asks for an item that makes the server set `\Seen`.
///
/// RFC 3501 section 6.4.5: `BODY[...]` without `.PEEK`, `RFC822` and
/// `RFC822.TEXT` all set the flag. A source session must never send them
/// (IM-2), so the driver refuses them even if a caller builds one.
fn fetch_marks_seen(body: &CommandBody<'_>) -> bool {
    let CommandBody::Fetch {
        macro_or_item_names: MacroOrMessageDataItemNames::MessageDataItemNames(names),
        ..
    } = body
    else {
        return false;
    };
    names.iter().any(|name| {
        matches!(
            name,
            MessageDataItemName::BodyExt { peek: false, .. }
                | MessageDataItemName::Rfc822
                | MessageDataItemName::Rfc822Text
        )
    })
}

#[cfg(test)]
#[path = "driver_tests.rs"]
mod tests;
