//! The one entry point: TCP stream + profile in, boxed stream + facts out.

use crate::cert::CertSummary;
#[cfg(not(feature = "legacy-tls"))]
use crate::failure::TlsFailureKind;
use crate::failure::{Backend, TlsFailure};
use crate::profile::{SecurityProfile, Transport, Wrapping};
use crate::strict::StrictBackend;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

/// Any byte stream the IMAP layer can use.
pub trait MailStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> MailStream for T {}

/// What was negotiated, for the job report (SEC-5).
#[derive(Clone, Debug)]
pub struct Negotiated {
    /// Backend used.
    pub backend: Backend,
    /// For example `TLSv1` or `TLSv1_3`.
    pub protocol: String,
    /// Cipher suite, IANA name where the library gives one.
    pub cipher: String,
    /// Leaf certificate.
    pub peer: Option<CertSummary>,
}

/// A ready connection.
pub struct Connected {
    /// The stream. Boxed so the IMAP layer has one concrete type.
    pub stream: Box<dyn MailStream>,
    /// What was negotiated.
    pub negotiated: Negotiated,
}

/// Both backends, built once. `legacy` exists only in builds with the
/// `legacy-tls` feature, and is only touched for Legacy TLS accounts.
#[derive(Clone)]
pub struct Backends {
    /// rustls.
    pub strict: StrictBackend,
    /// OpenSSL.
    #[cfg(feature = "legacy-tls")]
    pub legacy: crate::legacy::LegacyBackend,
}

impl Backends {
    /// Build both backends.
    ///
    /// # Errors
    /// When the OS trust store is unusable.
    pub fn new() -> Result<Self, rustls::Error> {
        Ok(Self::from_strict(StrictBackend::new()?))
    }

    /// Build both backends around one strict backend, so they share its
    /// OS-trust verifier.
    pub fn from_strict(strict: StrictBackend) -> Self {
        Self {
            #[cfg(feature = "legacy-tls")]
            legacy: crate::legacy::LegacyBackend::new(strict.platform_verifier()),
            strict,
        }
    }
}

/// Turn a connected TCP stream into the stream the account's profile asks
/// for. Never falls back to a weaker profile (SEC-1).
///
/// # Errors
/// A classified [`TlsFailure`].
pub async fn connect(
    backends: &Backends,
    mut tcp: TcpStream,
    host: &str,
    wrapping: Wrapping,
    profile: SecurityProfile,
) -> Result<Connected, TlsFailure> {
    let (transport, trust) = match profile {
        SecurityProfile::Plaintext => {
            return Ok(Connected {
                stream: Box::new(tcp),
                negotiated: Negotiated {
                    backend: Backend::None,
                    protocol: "none".into(),
                    cipher: "none".into(),
                    peer: None,
                },
            });
        }
        SecurityProfile::Tls { transport, trust } => (transport, trust),
    };
    if wrapping == Wrapping::StartTls {
        crate::starttls::negotiate(&mut tcp).await?;
    }
    match transport {
        Transport::Modern => {
            let (s, n) = backends.strict.connect(tcp, host, trust).await?;
            Ok(Connected {
                stream: Box::new(s),
                negotiated: n,
            })
        }
        #[cfg(feature = "legacy-tls")]
        Transport::Legacy => {
            let (s, n) = backends.legacy.connect(tcp, host, trust).await?;
            Ok(Connected {
                stream: Box::new(s),
                negotiated: n,
            })
        }
        #[cfg(not(feature = "legacy-tls"))]
        Transport::Legacy => Err(TlsFailure::new(
            TlsFailureKind::LegacyBackendMissing,
            Backend::None,
            "this build has no legacy TLS backend",
        )),
    }
}
