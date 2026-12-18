//! A minimal driver for the sans-I/O `imap_next::client::Client` over ANY
//! `AsyncRead + AsyncWrite` stream.
//!
//! imap-next's own `stream::Stream` only accepts a `TcpStream` with an optional rustls
//! connection. This driver shows that the state machine itself is transport independent:
//! the same 60 lines work over plain TCP, a rustls stream, an OpenSSL stream or a test pipe.

use imap_next::{
    Interrupt, Io, State,
    client::{Client, Error as NextError, Event, Options},
    imap_types::{
        IntoStatic,
        command::{Command, CommandBody},
        response::{Data, Greeting, Status, StatusBody, Tagged},
    },
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// What one command produced.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Untagged data responses received while the command ran.
    pub data: Vec<Data<'static>>,
    /// Untagged status responses (`* OK`, `* NO`, ...).
    pub untagged: Vec<StatusBody<'static>>,
    /// The tagged completion, if one arrived.
    pub tagged: Option<Tagged<'static>>,
    /// Responses the codec could not decode. The driver records them and carries on.
    pub malformed: Vec<String>,
    /// Bye received.
    pub bye: bool,
    /// The completion line was unparsable but began with our tag; its raw bytes. Recognising
    /// this is the adapter's job: imap-next only reports it as a malformed message.
    pub tagged_unparsed: Option<Vec<u8>>,
}

pub struct NextConn<S> {
    pub stream: S,
    pub client: Client,
    buf: Vec<u8>,
    tag_no: u32,
    last_malformed: Vec<u8>,
}

#[derive(Debug)]
pub enum DriverError {
    Io(std::io::Error),
    Closed,
    Malformed(String),
    Command(String),
}

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DriverError {}

fn describe(e: &NextError) -> String {
    // `discarded_bytes` is wrapped in `Secret`; declassify only for this spike's report.
    match e {
        NextError::MalformedMessage { discarded_bytes } => format!(
            "MalformedMessage: {:?}",
            String::from_utf8_lossy(&discarded_bytes.declassify()[..])
        ),
        NextError::ExpectedCrlfGotLf { discarded_bytes } => format!(
            "ExpectedCrlfGotLf: {:?}",
            String::from_utf8_lossy(&discarded_bytes.declassify()[..])
        ),
        NextError::ResponseTooLong { discarded_bytes } => format!(
            "ResponseTooLong: {} bytes kept of the oversized response",
            discarded_bytes.declassify().len()
        ),
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> NextConn<S> {
    /// Wrap a connected stream and read the greeting.
    pub async fn connect(stream: S, options: Options) -> Result<(Self, Greeting<'static>), DriverError> {
        let mut c = Self {
            stream,
            client: Client::new(options),
            buf: vec![0; 64 * 1024],
            tag_no: 0,
            last_malformed: Vec::new(),
        };
        loop {
            match c.next_event().await? {
                Ok(Event::GreetingReceived { greeting }) => return Ok((c, greeting)),
                Ok(_) => {}
                Err(e) => return Err(DriverError::Malformed(e)),
            }
        }
    }

    /// Wrap a stream whose greeting was already consumed (STARTTLS done by the caller).
    /// `options.discard_greeting` must be true.
    pub fn without_greeting(stream: S, options: Options) -> Self {
        Self {
            stream,
            client: Client::new(options),
            buf: vec![0; 64 * 1024],
            tag_no: 0,
            last_malformed: Vec::new(),
        }
    }

    /// Progress the state machine until it yields an event. A decoding failure is returned as
    /// `Ok(Err(description))` so the caller can decide to continue.
    pub async fn next_event(&mut self) -> Result<Result<Event, String>, DriverError> {
        loop {
            match self.client.next() {
                Ok(ev) => return Ok(Ok(ev)),
                Err(Interrupt::Io(Io::Output(bytes))) => {
                    self.stream.write_all(&bytes).await.map_err(DriverError::Io)?;
                    self.stream.flush().await.map_err(DriverError::Io)?;
                }
                Err(Interrupt::Io(Io::NeedMoreInput)) => {
                    let n = self.stream.read(&mut self.buf).await.map_err(DriverError::Io)?;
                    if n == 0 {
                        return Err(DriverError::Closed);
                    }
                    self.client.enqueue_input(&self.buf[..n]);
                }
                Err(Interrupt::Error(e)) => {
                    self.last_malformed = match &e {
                        NextError::MalformedMessage { discarded_bytes }
                        | NextError::ExpectedCrlfGotLf { discarded_bytes }
                        | NextError::ResponseTooLong { discarded_bytes } => discarded_bytes.declassify().to_vec(),
                    };
                    return Ok(Err(describe(&e)));
                }
            }
        }
    }

    /// Send one command and collect everything until its tagged completion.
    pub async fn run(&mut self, body: CommandBody<'_>) -> Result<Outcome, DriverError> {
        self.tag_no += 1;
        let tag = format!("S{}", self.tag_no);
        let cmd = Command::new(tag.as_str(), body)
            .map_err(|e| DriverError::Command(format!("{e:?}")))?
            .into_static();
        self.client.enqueue_command(cmd);
        let mut out = Outcome::default();
        loop {
            match self.next_event().await? {
                Err(m) => {
                    out.malformed.push(m);
                    if self.last_malformed.starts_with(format!("{tag} ").as_bytes()) {
                        out.tagged_unparsed = Some(std::mem::take(&mut self.last_malformed));
                        return Ok(out);
                    }
                }
                Ok(Event::DataReceived { data }) => out.data.push(data),
                Ok(Event::StatusReceived { status }) => match status {
                    Status::Tagged(t) if t.tag.inner() == tag => {
                        out.tagged = Some(t);
                        return Ok(out);
                    }
                    Status::Tagged(t) => out.malformed.push(format!("unexpected tag {:?}", t.tag)),
                    Status::Untagged(b) => out.untagged.push(b),
                    Status::Bye(_) => {
                        out.bye = true;
                    }
                },
                Ok(Event::CommandRejected { status, .. }) => {
                    if let Status::Tagged(t) = status {
                        out.tagged = Some(t);
                    }
                    return Ok(out);
                }
                Ok(_) => {}
            }
        }
    }
}
