//! IMAP STARTTLS on a plain TCP stream (RFC 3501 section 6.2.1, RFC 9051).
//!
//! STARTTLS is always required (SEC-9). Three traps from the 2021 study of
//! STARTTLS bugs ("Why TLS is better without STARTTLS", Poddebniak et al.)
//! are handled here:
//!
//! - a `PREAUTH` greeting means the server will never accept STARTTLS, so a
//!   man in the middle can use it to keep the session plain: fail;
//! - bytes that arrive after the tagged `OK` but before the handshake would
//!   be treated as if they came over TLS by a careless client: fail;
//! - capabilities seen before TLS are untrusted: the caller must ask again
//!   after the handshake. This function returns nothing from before TLS.
//!
//! Lines are read one byte at a time so nothing past the `OK` line is ever
//! consumed from the socket; we then check the socket has nothing pending.

use crate::failure::{Backend, TlsFailure, TlsFailureKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const MAX_LINE: usize = 8192;

fn fail(kind: TlsFailureKind, detail: impl Into<String>) -> TlsFailure {
    TlsFailure::new(kind, Backend::None, detail)
}

async fn read_line(tcp: &mut TcpStream) -> Result<String, TlsFailure> {
    let mut line = Vec::new();
    loop {
        let mut b = [0u8; 1];
        let n = tcp
            .read(&mut b)
            .await
            .map_err(|e| fail(TlsFailureKind::Io, e.to_string()))?;
        if n == 0 {
            return Err(fail(TlsFailureKind::Io, "server closed the connection"));
        }
        line.push(b[0]);
        if line.ends_with(b"\r\n") {
            line.truncate(line.len() - 2);
            return Ok(String::from_utf8_lossy(&line).into_owned());
        }
        if line.len() > MAX_LINE {
            return Err(fail(TlsFailureKind::Other, "server line too long"));
        }
    }
}

/// Run greeting, CAPABILITY and STARTTLS. On success the stream is ready for
/// the TLS handshake.
///
/// # Errors
/// `StartTlsNotOffered`, `StartTlsRefused`, `StartTlsInjection`,
/// `PreauthBlocksStartTls`, `Io`.
pub async fn negotiate(tcp: &mut TcpStream) -> Result<(), TlsFailure> {
    let greeting = read_line(tcp).await?;
    let upper = greeting.to_ascii_uppercase();
    if upper.starts_with("* PREAUTH") {
        return Err(fail(TlsFailureKind::PreauthBlocksStartTls, greeting));
    }
    if !upper.starts_with("* OK") {
        return Err(fail(TlsFailureKind::Other, format!("unexpected greeting: {greeting}")));
    }
    // A greeting may carry [CAPABILITY ...]; we ask anyway, it is cheap and
    // some old servers list STARTTLS only in the CAPABILITY response.
    tcp.write_all(b"S1 CAPABILITY\r\n")
        .await
        .map_err(|e| fail(TlsFailureKind::Io, e.to_string()))?;
    let mut offered = upper.contains("STARTTLS");
    loop {
        let line = read_line(tcp).await?;
        let u = line.to_ascii_uppercase();
        if u.starts_with("* CAPABILITY") && u.split_ascii_whitespace().any(|w| w == "STARTTLS") {
            offered = true;
        }
        if u.starts_with("S1 ") {
            break;
        }
    }
    if !offered {
        return Err(fail(TlsFailureKind::StartTlsNotOffered, "STARTTLS not in CAPABILITY"));
    }
    tcp.write_all(b"S2 STARTTLS\r\n")
        .await
        .map_err(|e| fail(TlsFailureKind::Io, e.to_string()))?;
    loop {
        let line = read_line(tcp).await?;
        let u = line.to_ascii_uppercase();
        if u.starts_with("S2 OK") {
            break;
        }
        if u.starts_with("S2 ") {
            return Err(fail(TlsFailureKind::StartTlsRefused, line));
        }
    }
    // Anything already waiting is plaintext pretending to be post-TLS data.
    let mut peek = [0u8; 1];
    match tcp.try_read(&mut peek) {
        Ok(0) => Err(fail(TlsFailureKind::Io, "server closed after STARTTLS OK")),
        // 0x15 is a TLS alert record: the server's TLS stack gave up before
        // our ClientHello (seen with a misconfigured test server). Not an
        // injection, but still fatal.
        Ok(_) if peek[0] == 0x15 => Err(fail(
            TlsFailureKind::StartTlsRefused,
            "server sent a TLS alert before the handshake started",
        )),
        Ok(_) => Err(fail(
            TlsFailureKind::StartTlsInjection,
            "data arrived after STARTTLS OK before the handshake",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
        Err(e) => Err(fail(TlsFailureKind::Io, e.to_string())),
    }
}
