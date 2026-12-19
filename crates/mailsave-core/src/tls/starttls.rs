//! The IMAP `STARTTLS` upgrade, always in required mode (SEC-9, RFC 9051
//! section 6.2.1).
//!
//! This is deliberately the smallest piece of IMAP that can upgrade a
//! connection: read the greeting, ask for `CAPABILITY`, send `STARTTLS`,
//! wait for `OK`. Everything after the TLS handshake belongs to the IMAP
//! adapter, which must ask for capabilities again: nothing learnt before TLS
//! is trusted, so nothing from before TLS is returned.
//!
//! Three traps from the 2021 study of STARTTLS bugs ("Why TLS is better
//! without STARTTLS", Poddebniak et al.) are handled here:
//!
//! - A `PREAUTH` greeting means the server will never accept `STARTTLS`; a
//!   man in the middle can use it to keep a session unencrypted. It fails.
//! - Bytes that arrive after the tagged `OK` and before the handshake would
//!   be read as if they came over TLS by a careless client. Any such bytes
//!   already received, or waiting on the socket when the `OK` has been read,
//!   fail the connection. Bytes that arrive later go into the TLS handshake,
//!   which rejects them because they are not TLS.
//! - A server that does not advertise `STARTTLS` fails the connection. There
//!   is no fallback to plain text.

use std::future::poll_fn;
use std::pin::Pin;
use std::task::Poll;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use super::failure::{TlsError, TlsFailureKind};

/// Longest line accepted from the server before TLS, in bytes.
const MAX_LINE: usize = 8_192;
/// Most lines accepted in reply to one command before TLS.
const MAX_LINES: usize = 1_000;
/// Longest piece of a server line copied into an error's detail.
const MAX_DETAIL: usize = 200;
/// The first byte of a TLS alert record.
const TLS_ALERT_RECORD: u8 = 0x15;

/// Runs greeting, `CAPABILITY` and `STARTTLS` on a plain stream. On success
/// the stream is positioned exactly where the TLS handshake must start.
///
/// # Errors
///
/// [`TlsFailureKind::PreauthGreeting`], [`TlsFailureKind::StartTlsNotOffered`],
/// [`TlsFailureKind::StartTlsRefused`], [`TlsFailureKind::StartTlsInjection`],
/// [`TlsFailureKind::UnexpectedServerResponse`] or [`TlsFailureKind::Io`].
/// None of them carry a backend: TLS has not started.
pub(crate) async fn upgrade<S>(stream: &mut S) -> Result<(), TlsError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut reader = LineReader::default();
    let greeting = reader.line(stream).await?;
    let greeting_upper = greeting.to_ascii_uppercase();
    if greeting_upper.starts_with("* PREAUTH") {
        return Err(fail(TlsFailureKind::PreauthGreeting, &greeting));
    }
    if !greeting_upper.starts_with("* OK") {
        return Err(fail(TlsFailureKind::UnexpectedServerResponse, &greeting));
    }
    let mut offered = bracketed_capabilities(&greeting_upper).any(|word| word == "STARTTLS");

    // Asked even when the greeting lists capabilities: some old servers
    // show STARTTLS only in the CAPABILITY response.
    send(stream, b"S1 CAPABILITY\r\n").await?;
    let mut answered = false;
    for _ in 0..MAX_LINES {
        let line = reader.line(stream).await?.to_ascii_uppercase();
        if let Some(rest) = line.strip_prefix("* CAPABILITY ") {
            offered |= rest.split_ascii_whitespace().any(|word| word == "STARTTLS");
        } else if line.starts_with("* BYE") {
            return Err(fail(TlsFailureKind::UnexpectedServerResponse, &line));
        } else if line.starts_with("S1 ") {
            answered = true;
            break;
        }
    }
    if !answered {
        return Err(fail(TlsFailureKind::UnexpectedServerResponse, "no reply to CAPABILITY"));
    }
    if !offered {
        return Err(fail(
            TlsFailureKind::StartTlsNotOffered,
            "STARTTLS is not in CAPABILITY",
        ));
    }

    send(stream, b"S2 STARTTLS\r\n").await?;
    for _ in 0..MAX_LINES {
        let line = reader.line(stream).await?;
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("S2 OK") {
            return ensure_nothing_pending(stream, &reader.pending).await;
        }
        if upper.starts_with("S2 ") {
            return Err(fail(TlsFailureKind::StartTlsRefused, &line));
        }
        if upper.starts_with("* BYE") {
            return Err(fail(TlsFailureKind::StartTlsRefused, &line));
        }
    }
    Err(fail(TlsFailureKind::UnexpectedServerResponse, "no reply to STARTTLS"))
}

/// Fails if any byte follows the `OK` line, either already read or waiting
/// on the stream right now. Never waits for more data.
async fn ensure_nothing_pending<S>(stream: &mut S, already_read: &[u8]) -> Result<(), TlsError>
where
    S: AsyncRead + Unpin,
{
    let pending = if let Some(first) = already_read.first() {
        Some(*first)
    } else {
        poll_once(stream).await?
    };
    match pending {
        None => Ok(()),
        // The server's TLS stack gave up before our hello: not an
        // injection, but still fatal.
        Some(TLS_ALERT_RECORD) => Err(fail(
            TlsFailureKind::StartTlsRefused,
            "the server sent a TLS alert before the handshake started",
        )),
        Some(_) => Err(fail(
            TlsFailureKind::StartTlsInjection,
            "data arrived after the STARTTLS OK and before the handshake",
        )),
    }
}

/// Reads at most one byte if one is available now. `Ok(None)` when nothing
/// is waiting.
///
/// # Errors
///
/// [`TlsFailureKind::Io`] when the stream fails or is closed.
async fn poll_once<S>(stream: &mut S) -> Result<Option<u8>, TlsError>
where
    S: AsyncRead + Unpin,
{
    let mut byte = [0u8; 1];
    poll_fn(|cx| {
        let mut buffer = ReadBuf::new(&mut byte);
        match Pin::new(&mut *stream).poll_read(cx, &mut buffer) {
            Poll::Pending => Poll::Ready(Ok(None)),
            Poll::Ready(Ok(())) if buffer.filled().is_empty() => Poll::Ready(Err(closed())),
            Poll::Ready(Ok(())) => Poll::Ready(Ok(buffer.filled().first().copied())),
            Poll::Ready(Err(error)) => Poll::Ready(Err(io_error(&error))),
        }
    })
    .await
}

/// Buffered line reading that keeps any bytes past the current line, so the
/// caller can tell whether the server sent more than it should have.
#[derive(Debug, Default)]
struct LineReader {
    pending: Vec<u8>,
}

impl LineReader {
    /// The next line without its line ending. CRLF is the standard; a bare
    /// LF is accepted because some old servers send it.
    async fn line<S>(&mut self, stream: &mut S) -> Result<String, TlsError>
    where
        S: AsyncRead + Unpin,
    {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.pending.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            if self.pending.len() > MAX_LINE {
                return Err(fail(
                    TlsFailureKind::UnexpectedServerResponse,
                    "the server sent a line longer than 8192 bytes before TLS",
                ));
            }
            let mut chunk = [0u8; 1_024];
            let read = stream.read(&mut chunk).await.map_err(|error| io_error(&error))?;
            if read == 0 {
                return Err(closed());
            }
            self.pending.extend_from_slice(chunk.get(..read).unwrap_or_default());
        }
    }
}

/// The words inside `[CAPABILITY ...]` in a greeting, if there is one.
fn bracketed_capabilities(greeting_upper: &str) -> impl Iterator<Item = &str> {
    greeting_upper
        .split_once("[CAPABILITY ")
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(words, _)| words)
        .unwrap_or_default()
        .split_ascii_whitespace()
}

async fn send<S>(stream: &mut S, command: &[u8]) -> Result<(), TlsError>
where
    S: AsyncWrite + Unpin,
{
    stream.write_all(command).await.map_err(|error| io_error(&error))?;
    stream.flush().await.map_err(|error| io_error(&error))
}

/// A failure before TLS: no backend, and the server's text cut short and
/// stripped of control characters so it is safe to log.
fn fail(kind: TlsFailureKind, detail: &str) -> TlsError {
    let detail: String = detail
        .chars()
        .take(MAX_DETAIL)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    TlsError::new(kind, None, detail)
}

fn io_error(error: &std::io::Error) -> TlsError {
    TlsError::new(TlsFailureKind::Io(error.kind()), None, error.to_string())
}

fn closed() -> TlsError {
    TlsError::new(
        TlsFailureKind::Io(std::io::ErrorKind::UnexpectedEof),
        None,
        "the server closed the connection before TLS started",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader, duplex};

    /// Plays a server script against [`upgrade`]: for each command the
    /// client sends, the next reply is written. Returns the client's result.
    async fn run(greeting: &[u8], replies: Vec<&'static [u8]>) -> Result<(), TlsError> {
        let (mut client, server) = duplex(64 * 1024);
        let greeting = greeting.to_vec();
        let server = tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(server);
            let mut read = BufReader::new(read);
            write.write_all(&greeting).await.unwrap();
            for reply in replies {
                let mut line = String::new();
                if read.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                write.write_all(reply).await.unwrap();
            }
            // Keep the stream open until the client is done.
            let mut rest = Vec::new();
            let _ = read.read_to_end(&mut rest).await;
        });
        let result = upgrade(&mut client).await;
        drop(client);
        server.await.unwrap();
        result
    }

    fn kind(result: Result<(), TlsError>) -> TlsFailureKind {
        result.unwrap_err().kind().clone()
    }

    const CAPS: &[u8] = b"* CAPABILITY IMAP4rev1 STARTTLS\r\nS1 OK done\r\n";

    #[tokio::test]
    async fn a_well_behaved_server_is_upgraded() {
        run(b"* OK ready\r\n", vec![CAPS, b"S2 OK begin TLS\r\n"])
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn starttls_in_the_greeting_counts_and_bare_lf_is_tolerated() {
        run(
            b"* OK [CAPABILITY IMAP4rev1 STARTTLS] ready\n",
            vec![b"* CAPABILITY IMAP4rev1\nS1 OK done\n", b"* NOTE\r\nS2 OK go\r\n"],
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn preauth_and_odd_greetings_are_refused() {
        assert_eq!(
            kind(run(b"* PREAUTH welcome\r\n", vec![]).await),
            TlsFailureKind::PreauthGreeting
        );
        assert_eq!(
            kind(run(b"HTTP/1.1 400 Bad\r\n", vec![]).await),
            TlsFailureKind::UnexpectedServerResponse
        );
    }

    #[tokio::test]
    async fn a_server_without_starttls_is_refused() {
        let caps: &[u8] = b"* CAPABILITY IMAP4rev1 LOGINDISABLED\r\nS1 OK done\r\n";
        assert_eq!(
            kind(run(b"* OK ready\r\n", vec![caps]).await),
            TlsFailureKind::StartTlsNotOffered
        );
    }

    #[tokio::test]
    async fn no_and_bye_answers_are_refusals() {
        assert_eq!(
            kind(run(b"* OK ready\r\n", vec![CAPS, b"S2 NO not now\r\n"]).await),
            TlsFailureKind::StartTlsRefused
        );
        assert_eq!(
            kind(run(b"* OK ready\r\n", vec![CAPS, b"* BYE going away\r\n"]).await),
            TlsFailureKind::StartTlsRefused
        );
        assert_eq!(
            kind(run(b"* OK ready\r\n", vec![b"* BYE no\r\n"]).await),
            TlsFailureKind::UnexpectedServerResponse
        );
    }

    #[tokio::test]
    async fn bytes_after_ok_are_an_injection() {
        assert_eq!(
            kind(run(b"* OK ready\r\n", vec![CAPS, b"S2 OK go\r\n* CAPABILITY IMAP4rev1\r\n"]).await),
            TlsFailureKind::StartTlsInjection
        );
        assert_eq!(
            kind(run(b"* OK ready\r\n", vec![CAPS, b"S2 OK go\r\n\x15\x03\x01"]).await),
            TlsFailureKind::StartTlsRefused
        );
    }

    /// A server that sends `script` and then closes its side, while still
    /// accepting whatever the client writes.
    async fn run_then_close(script: &[u8]) -> Result<(), TlsError> {
        let (mut client, server) = duplex(64 * 1024);
        let (_read, mut write) = tokio::io::split(server);
        write.write_all(script).await.unwrap();
        write.shutdown().await.unwrap();
        upgrade(&mut client).await
    }

    #[tokio::test]
    async fn closed_streams_and_huge_lines_fail_cleanly() {
        let eof = TlsFailureKind::Io(std::io::ErrorKind::UnexpectedEof);
        assert_eq!(kind(run_then_close(b"* OK ready\r\n").await), eof);
        assert_eq!(
            kind(run_then_close(b"* OK ready\r\n* CAPABILITY STARTTLS\r\nS1 OK\r\nS2 OK\r\n").await),
            eof
        );
        let huge: &'static [u8] = Box::leak(vec![b'a'; MAX_LINE + 2048].into_boxed_slice());
        assert_eq!(kind(run(huge, vec![]).await), TlsFailureKind::UnexpectedServerResponse);
    }

    #[tokio::test]
    async fn a_failing_write_is_a_network_failure() {
        let (mut client, mut server) = duplex(4096);
        server.write_all(b"* OK ready\r\n").await.unwrap();
        drop(server);
        assert_eq!(
            kind(upgrade(&mut client).await),
            TlsFailureKind::Io(std::io::ErrorKind::BrokenPipe)
        );
    }

    #[tokio::test]
    async fn a_server_that_never_ends_a_reply_is_cut_off() {
        let mut flood = b"* OK ready\r\n".to_vec();
        for _ in 0..=MAX_LINES {
            flood.extend_from_slice(b"* X\r\n");
        }
        let flood: &'static [u8] = Box::leak(flood.into_boxed_slice());
        assert_eq!(kind(run(flood, vec![]).await), TlsFailureKind::UnexpectedServerResponse);
    }

    #[test]
    fn details_are_short_and_printable() {
        let error = fail(TlsFailureKind::Other, &format!("a\r\nb{}", "x".repeat(500)));
        assert_eq!(error.detail().chars().count(), MAX_DETAIL);
        assert!(error.detail().starts_with("a  b"));
    }
}
