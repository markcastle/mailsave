//! Turning a network connection into the secure (or, by the user's explicit
//! choice, plain) stream an account's security profile asks for.
//!
//! MailSave must read from any mail server that still answers, including
//! servers set up fifteen years ago, and it must never weaken a connection
//! behind the user's back. This module is where a
//! [`SecurityProfile`] meets the network.
//!
//! # The four profiles
//!
//! Specification section 5 defines them; the types live in
//! [`crate::security::profile`]. In plain terms:
//!
//! - **Strict** (the default): TLS 1.2 or 1.3, and the certificate must be
//!   valid for the host name and trusted by the operating system, exactly as
//!   for a web browser.
//! - **Pinned certificate**: TLS 1.2 or 1.3, and the server must present the
//!   one certificate the user looked at and accepted, identified by its
//!   SHA-256 fingerprint. For self-signed, expired, wrongly named or
//!   privately issued certificates. Any other certificate stops the
//!   connection.
//! - **Legacy TLS**: also allows TLS 1.0 and 1.1, obsolete cipher suites,
//!   small Diffie-Hellman groups and servers without secure renegotiation.
//!   The certificate is checked as for Strict, or pinned. For old servers
//!   that cannot do better. The user acknowledged the risk to choose it.
//! - **Plaintext**: no encryption at all. The user acknowledged that the
//!   password and all mail cross the network readable.
//!
//! # The two backends, and why there are two
//!
//! - **rustls** serves Strict and Pinned. It is memory safe and uses the
//!   operating system's verifier through `rustls-platform-verifier`. It
//!   deliberately cannot speak TLS 1.0 or 1.1 or the old cipher suites.
//! - **OpenSSL 3.5**, compiled into the program (`legacy-tls` cargo feature,
//!   on by default), serves Legacy TLS and nothing else. It is the only
//!   maintained library that still speaks to those servers on all three
//!   desktop platforms (ADR 0002 compares the alternatives). Strict accounts
//!   never run its code.
//!
//! Both backends make the same certificate decision: the OpenSSL backend
//! hands the certificate to the very verifier instance rustls uses, or
//! compares it with the pin. That is why [`TlsBackends`] builds both from one
//! verifier.
//!
//! # Rules this module keeps
//!
//! - [`connect`] does exactly what the profile says, once. A failure is
//!   returned as a classified [`TlsError`]; there is no code path that tries
//!   again with weaker settings (SEC-1). [`TlsError::suggestion`] names the
//!   profile that would work, as advice for the user only (AC-3).
//! - STARTTLS is always required (SEC-9); see the `starttls` submodule.
//! - Pinning compares the server's leaf certificate with the pin and still
//!   verifies the handshake signature with that certificate's key (SEC-4).
//! - [`Negotiated`] records the profile, protocol version, cipher suite and
//!   certificate for the job plan and report (SEC-5).
//! - No credentials pass through here, and only [`CertSummary`] facts about
//!   a certificate are kept.
//!
//! Timeouts are the caller's business: wrap [`connect`] in one.

mod cert;
mod failure;
#[cfg(feature = "legacy-tls")]
mod legacy;
mod starttls;
mod strict;

use std::fmt;

use rustls::pki_types::CertificateDer;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::accounts::Host;
use crate::security::{
    CertificateCheck, CertificateProblem, SecurityProfile, SecurityProfileKind, TlsWrapping, Transport,
};

pub use cert::{CertParseError, CertSummary};
pub use failure::{TlsBackendKind, TlsError, TlsFailureKind};

use strict::StrictBackend;

/// Any byte stream the IMAP layer can drive after [`connect`]: plain TCP
/// for Plaintext, a TLS stream from either backend otherwise.
pub trait MailStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> MailStream for T {}

/// A TLS protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TlsVersion {
    /// TLS 1.0 (1999). Legacy TLS only.
    Tls10,
    /// TLS 1.1 (2006). Legacy TLS only.
    Tls11,
    /// TLS 1.2 (2008).
    Tls12,
    /// TLS 1.3 (2018).
    Tls13,
    /// A version the library reported that is none of the above.
    Unknown,
}

impl TlsVersion {
    /// True for TLS 1.0 and 1.1, the versions only Legacy TLS allows.
    #[must_use]
    pub fn is_obsolete(self) -> bool {
        matches!(self, Self::Tls10 | Self::Tls11)
    }
}

impl fmt::Display for TlsVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tls10 => "TLS 1.0",
            Self::Tls11 => "TLS 1.1",
            Self::Tls12 => "TLS 1.2",
            Self::Tls13 => "TLS 1.3",
            Self::Unknown => "unknown TLS version",
        })
    }
}

/// What a TLS handshake negotiated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsSession {
    /// The library that made the connection.
    pub backend: TlsBackendKind,
    /// The protocol version in use.
    pub version: TlsVersion,
    /// The cipher suite's IANA name, for example `TLS_AES_128_GCM_SHA256`.
    pub cipher_suite: String,
    /// The server's leaf certificate, when it could be read.
    pub peer: Option<CertSummary>,
}

/// What a connection actually uses, for the job plan and report (SEC-5).
///
/// Invariant: `tls` is `None` exactly when `transport` is
/// [`Transport::Plaintext`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    /// The profile the connection was made with.
    pub profile: SecurityProfileKind,
    /// Implicit TLS, STARTTLS or plaintext.
    pub transport: Transport,
    /// The TLS session, or `None` on a Plaintext connection.
    pub tls: Option<TlsSession>,
}

/// A connection ready for IMAP.
///
/// After STARTTLS the IMAP layer must ask for `CAPABILITY` again: nothing
/// the server said before TLS is carried over.
pub struct Connected {
    /// The stream, boxed so the IMAP layer has one concrete type.
    pub stream: Box<dyn MailStream>,
    /// What was negotiated.
    pub negotiated: Negotiated,
}

impl fmt::Debug for Connected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connected")
            .field("negotiated", &self.negotiated)
            .finish_non_exhaustive()
    }
}

/// The TLS backends, built once per process and shared by every connection.
///
/// Building it loads the operating system's trust store. The OpenSSL backend
/// (when compiled in) is only a handle until a Legacy TLS account connects;
/// OpenSSL's providers are loaded on that first connection.
#[derive(Clone, Debug)]
pub struct TlsBackends {
    strict: StrictBackend,
    #[cfg(feature = "legacy-tls")]
    legacy: legacy::LegacyBackend,
}

impl TlsBackends {
    /// Backends that trust what the operating system trusts.
    ///
    /// # Errors
    ///
    /// [`TlsFailureKind::TrustStoreUnavailable`] when the trust store cannot
    /// be loaded (on Linux: no CA certificates found).
    pub fn new() -> Result<Self, TlsError> {
        Self::with_additional_trust_anchors(std::iter::empty())
    }

    /// Backends that trust what the operating system trusts plus the given
    /// root certificates (DER). The extra roots are added to the system's,
    /// never instead of them, and apply to both backends.
    ///
    /// This exists for test suites, which cannot add a throwaway CA to the
    /// system store, and for a later organisation setting. It is not a way
    /// to accept one bad server certificate: that is pinning.
    ///
    /// # Errors
    ///
    /// [`TlsFailureKind::TrustStoreUnavailable`] when the trust store cannot
    /// be loaded or a root is not a usable certificate.
    pub fn with_additional_trust_anchors(roots: impl IntoIterator<Item = Vec<u8>>) -> Result<Self, TlsError> {
        let roots: Vec<CertificateDer<'static>> = roots.into_iter().map(CertificateDer::from).collect();
        let strict = StrictBackend::new(roots)?;
        Ok(Self {
            #[cfg(feature = "legacy-tls")]
            legacy: legacy::LegacyBackend::new(strict.platform_verifier()),
            strict,
        })
    }

    /// Whether this build can serve the Legacy TLS profile.
    #[must_use]
    pub fn has_legacy_backend(&self) -> bool {
        cfg!(feature = "legacy-tls")
    }

    /// The version of the OpenSSL linked for Legacy TLS, for diagnostics
    /// and reports, or `None` in a build without it.
    #[must_use]
    pub fn legacy_backend_version(&self) -> Option<&'static str> {
        #[cfg(feature = "legacy-tls")]
        {
            Some(legacy::openssl_version())
        }
        #[cfg(not(feature = "legacy-tls"))]
        {
            None
        }
    }
}

/// Which backend and certificate check a TLS profile uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// rustls.
    Modern(CertificateCheck),
    /// OpenSSL.
    Legacy(CertificateCheck),
}

/// Secures `stream`, an open connection to `host`, as `profile` says.
///
/// - Plaintext: the stream is returned unchanged.
/// - A TLS profile with [`TlsWrapping::StartTls`]: the IMAP greeting is read
///   and `STARTTLS` is required before the handshake.
/// - Strict and Pinned use rustls; Legacy TLS uses OpenSSL.
///
/// It makes one attempt. It never retries, never falls back to another
/// backend and never relaxes a check (SEC-1).
///
/// # Errors
///
/// A classified [`TlsError`]. Use [`TlsError::suggestion`] to name the
/// profile that would work, and [`TlsError::peer`] to show the certificate.
/// A Legacy TLS profile in a build without the `legacy-tls` feature fails
/// with [`TlsFailureKind::LegacyBackendMissing`] before any byte is sent.
pub async fn connect<S>(
    backends: &TlsBackends,
    mut stream: S,
    host: &Host,
    profile: &SecurityProfile,
) -> Result<Connected, TlsError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let kind = profile.kind();
    let transport = profile.transport();
    let (wrapping, route) = match *profile {
        SecurityProfile::Plaintext { .. } => {
            return Ok(Connected {
                stream: Box::new(stream),
                negotiated: Negotiated {
                    profile: kind,
                    transport,
                    tls: None,
                },
            });
        }
        SecurityProfile::Strict { wrapping } => (wrapping, Route::Modern(CertificateCheck::TrustStore)),
        SecurityProfile::Pinned { wrapping, fingerprint } => {
            (wrapping, Route::Modern(CertificateCheck::Pinned(fingerprint)))
        }
        SecurityProfile::LegacyTls {
            wrapping, certificate, ..
        } => (wrapping, Route::Legacy(certificate)),
    };
    #[cfg(not(feature = "legacy-tls"))]
    if matches!(route, Route::Legacy(_)) {
        return Err(legacy_missing());
    }
    if wrapping == TlsWrapping::StartTls {
        starttls::upgrade(&mut stream).await?;
    }
    let (stream, session): (Box<dyn MailStream>, TlsSession) = match route {
        Route::Modern(check) => {
            let (tls, session) = backends.strict.connect(stream, host, check).await?;
            (Box::new(tls), session)
        }
        #[cfg(feature = "legacy-tls")]
        Route::Legacy(check) => {
            let (tls, session) = backends.legacy.connect(stream, host, check).await?;
            (Box::new(tls), session)
        }
        #[cfg(not(feature = "legacy-tls"))]
        Route::Legacy(_) => return Err(legacy_missing()),
    };
    Ok(Connected {
        stream,
        negotiated: Negotiated {
            profile: kind,
            transport,
            tls: Some(session),
        },
    })
}

/// What a diagnostic Legacy TLS handshake found out about a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyDiagnosis {
    /// The best protocol version the server agreed to.
    pub version: TlsVersion,
    /// The cipher suite it chose, IANA name.
    pub cipher_suite: String,
    /// Its certificate, when it could be read.
    pub peer: Option<CertSummary>,
    /// What the trust store check found wrong with the certificate; empty
    /// when it would pass.
    pub certificate_problems: Vec<CertificateProblem>,
}

/// **Opt-in diagnostic.** Makes one handshake with the Legacy TLS settings
/// to report what the server supports, for a "Diagnose" button next to a
/// failed connection test. [`connect`] never calls it, and nothing calls it
/// automatically.
///
/// It is safe because it learns and sends nothing of value: no credentials,
/// no IMAP command after TLS. The certificate is checked against the trust
/// store and the verdict recorded, but the handshake is allowed to finish so
/// the version and suite can be reported. The stream is then closed and
/// dropped; it is never returned, so it cannot carry anything. The account's
/// profile is not changed (SEC-1). The user should still be told that it
/// contacts the server with the weaker settings.
///
/// With [`TlsWrapping::StartTls`] the `STARTTLS` exchange runs first, as in
/// [`connect`].
///
/// # Errors
///
/// A classified [`TlsError`] when even Legacy TLS cannot complete a
/// handshake, and [`TlsFailureKind::LegacyBackendMissing`] in a build
/// without the `legacy-tls` feature.
pub async fn diagnose_with_legacy_tls<S>(
    backends: &TlsBackends,
    mut stream: S,
    host: &Host,
    wrapping: TlsWrapping,
) -> Result<LegacyDiagnosis, TlsError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    #[cfg(feature = "legacy-tls")]
    {
        if wrapping == TlsWrapping::StartTls {
            starttls::upgrade(&mut stream).await?;
        }
        backends.legacy.diagnose(stream, host).await
    }
    #[cfg(not(feature = "legacy-tls"))]
    {
        let _ = (backends, &mut stream, host, wrapping);
        Err(legacy_missing())
    }
}

#[cfg(not(feature = "legacy-tls"))]
fn legacy_missing() -> TlsError {
    TlsError::new(
        TlsFailureKind::LegacyBackendMissing,
        None,
        "built without the legacy-tls feature",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_read_as_people_write_them() {
        assert_eq!(TlsVersion::Tls10.to_string(), "TLS 1.0");
        assert_eq!(TlsVersion::Tls11.to_string(), "TLS 1.1");
        assert_eq!(TlsVersion::Tls12.to_string(), "TLS 1.2");
        assert_eq!(TlsVersion::Tls13.to_string(), "TLS 1.3");
        assert_eq!(TlsVersion::Unknown.to_string(), "unknown TLS version");
        assert!(TlsVersion::Tls10.is_obsolete());
        assert!(TlsVersion::Tls11.is_obsolete());
        assert!(!TlsVersion::Tls12.is_obsolete());
    }

    #[test]
    fn backends_report_what_this_build_contains() {
        let backends = TlsBackends::new().unwrap();
        assert_eq!(backends.has_legacy_backend(), cfg!(feature = "legacy-tls"));
        assert_eq!(
            backends.legacy_backend_version().is_some(),
            cfg!(feature = "legacy-tls")
        );
        let bad_root = TlsBackends::with_additional_trust_anchors([b"not a certificate".to_vec()]).unwrap_err();
        assert_eq!(bad_root.kind(), &TlsFailureKind::TrustStoreUnavailable);
    }
}
