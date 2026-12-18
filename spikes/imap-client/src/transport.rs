//! Four transports that both libraries are run over, to test transport independence:
//! plain TCP, STARTTLS done by MailSave itself then rustls, implicit TLS with rustls,
//! and implicit TLS with OpenSSL (stand-in for the legacy TLS backend, spec SEC-2).

use std::{fmt::Debug, pin::Pin, sync::Arc};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::rustls::{
    self,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};

/// Anything both libraries can run over.
pub trait Conn: AsyncRead + AsyncWrite + Unpin + Send + Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Debug> Conn for T {}

pub const CERT: &str = "/tmp/mailsave-spike-dovecot/ca.pem";
pub const TLS_ADDR: &str = "127.0.0.1:10993";

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Plain,
    StartTlsRustls,
    TlsRustls,
    TlsOpenssl,
}

impl Kind {
    pub fn all() -> [Kind; 4] {
        [Kind::Plain, Kind::StartTlsRustls, Kind::TlsRustls, Kind::TlsOpenssl]
    }
    /// Whether the server greeting was already consumed (STARTTLS done by us).
    pub fn greeting_consumed(self) -> bool {
        matches!(self, Kind::StartTlsRustls)
    }
}

// ring is used instead of the default aws-lc-rs only to keep this spike's build simple.
#[allow(deprecated)]
fn rustls_connector() -> tokio_rustls::TlsConnector {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = rustls::RootCertStore::empty();
    for c in CertificateDer::pem_file_iter(CERT).unwrap() {
        roots.add(c.unwrap()).unwrap();
    }
    let cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(cfg))
}

/// Do STARTTLS on a raw TCP stream ourselves: read greeting, send STARTTLS, require tagged OK.
/// Reads byte by byte so no byte after the OK line is ever consumed or trusted.
async fn starttls_prefix(tcp: TcpStream) -> anyhow::Result<TcpStream> {
    let mut r = BufReader::with_capacity(1, tcp);
    let mut line = String::new();
    loop {
        line.clear();
        r.read_line(&mut line).await?;
        if line.contains("[CAPABILITY") || line.starts_with("* OK") && !line.contains("Waiting") {
            break;
        }
    }
    r.get_mut().write_all(b"T0 STARTTLS\r\n").await?;
    loop {
        line.clear();
        r.read_line(&mut line).await?;
        if line.starts_with("T0 ") {
            anyhow::ensure!(line.starts_with("T0 OK"), "STARTTLS refused: {line}");
            break;
        }
    }
    anyhow::ensure!(r.buffer().is_empty(), "bytes after STARTTLS OK (injection attempt)");
    Ok(r.into_inner())
}

pub async fn connect(kind: Kind) -> anyhow::Result<Pin<Box<dyn Conn>>> {
    Ok(match kind {
        Kind::Plain => Box::pin(TcpStream::connect(crate::DOVECOT_ADDR).await?),
        Kind::StartTlsRustls => {
            let tcp = starttls_prefix(TcpStream::connect(crate::DOVECOT_ADDR).await?).await?;
            let name = ServerName::try_from("localhost")?;
            Box::pin(rustls_connector().connect(name, tcp).await?)
        }
        Kind::TlsRustls => {
            let tcp = TcpStream::connect(TLS_ADDR).await?;
            let name = ServerName::try_from("localhost")?;
            Box::pin(rustls_connector().connect(name, tcp).await?)
        }
        Kind::TlsOpenssl => {
            use openssl::ssl::{SslConnector, SslMethod};
            let mut b = SslConnector::builder(SslMethod::tls_client())?;
            b.set_ca_file(CERT)?;
            let ssl = b.build().configure()?.into_ssl("localhost")?;
            let tcp = TcpStream::connect(TLS_ADDR).await?;
            let mut s = tokio_openssl::SslStream::new(ssl, tcp)?;
            Pin::new(&mut s).connect().await?;
            Box::pin(s)
        }
    })
}

/// TLS protocol version actually negotiated, for the report.
pub fn describe(kind: Kind) -> &'static str {
    match kind {
        Kind::Plain => "plain TCP",
        Kind::StartTlsRustls => "STARTTLS (by caller) + tokio-rustls",
        Kind::TlsRustls => "implicit TLS, tokio-rustls",
        Kind::TlsOpenssl => "implicit TLS, tokio-openssl",
    }
}
