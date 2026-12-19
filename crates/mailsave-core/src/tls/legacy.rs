//! The legacy backend: a statically linked (vendored) OpenSSL 3.5, used only
//! for accounts whose profile is Legacy TLS. Compiled only with the
//! `legacy-tls` cargo feature.
//!
//! # Settings, and why each is there
//!
//! Each setting was shown to be needed, one change at a time, in ADR 0002
//! (evidence section 2):
//!
//! - Minimum protocol TLS 1.0, maximum left at the library's best (TLS 1.3),
//!   so an upgraded server is used at its best without the user acting.
//! - Security level 0. OpenSSL 3 needs it for TLS 1.0 and 1.1 (their
//!   handshake signs with MD5 and SHA-1), for Diffie-Hellman groups under
//!   2048 bits and for RSA keys under 2048 bits.
//! - Cipher list [`LEGACY_CIPHERS`]: everything that both authenticates the
//!   server and encrypts, including CBC with SHA-1, DHE, plain RSA key
//!   exchange, and (because the vendored build enables weak ciphers) 3DES and
//!   RC4. Anonymous and NULL suites stay out: they protect nothing, and
//!   Plaintext is the honest name for that.
//! - `SSL_OP_LEGACY_SERVER_CONNECT`, which OpenSSL 3 turned off by default,
//!   so servers from before RFC 5746 still connect, and
//!   `ALLOW_UNSAFE_LEGACY_RENEGOTIATION` so such a server that renegotiates
//!   does not abort mid-session.
//! - The legacy provider, built into libcrypto, loaded once per process the
//!   first time a Legacy TLS account connects. Only RC4 needs it.
//!
//! # Trust
//!
//! OpenSSL's own trust store and host name check are not used. The vendored
//! library cannot find the Windows or macOS roots anyway. Instead the verify
//! callback hands the leaf and the server's chain to the same platform
//! verifier the rustls backend uses, or compares the leaf with the pin. So
//! both backends make the same decision. OpenSSL still checks the handshake
//! signature against the leaf's key, so pinning is never "accept anything".
//!
//! Loading the legacy provider changes OpenSSL's default library context
//! for the whole process. That is harmless while this module is the only
//! user of OpenSSL in the process, and it must stay that way (ADR 0002).

use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use openssl::provider::Provider;
use openssl::ssl::{ErrorCode, Ssl, SslConnector, SslMethod, SslOptions, SslRef, SslVerifyMode, SslVersion};
use openssl::x509::{X509StoreContext, X509StoreContextRef};
use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_openssl::SslStream;

use crate::accounts::Host;
use crate::security::{CertificateCheck, CertificateProblem, Sha256Fingerprint};

use super::cert::CertSummary;
use super::failure::{TlsBackendKind, TlsError, TlsFailureKind};
use super::strict::trust_store_rejection;
use super::{LegacyDiagnosis, TlsSession, TlsVersion};

/// The cipher list for Legacy TLS. See the module documentation.
pub(crate) const LEGACY_CIPHERS: &str = "ALL:!aNULL:!eNULL:@SECLEVEL=0";

const BACKEND: Option<TlsBackendKind> = Some(TlsBackendKind::OpenSsl);

/// The default and legacy providers, loaded once and kept for the life of
/// the process (dropping a `Provider` unloads it).
static PROVIDERS: OnceLock<Result<(Provider, Provider), String>> = OnceLock::new();

/// Loads the providers on first use. Loading any provider explicitly turns
/// off OpenSSL's implicit default provider, so both are loaded.
fn load_providers() -> Result<(), TlsError> {
    PROVIDERS
        .get_or_init(|| {
            let default = Provider::load(None, "default").map_err(|error| error.to_string())?;
            let legacy = Provider::load(None, "legacy").map_err(|error| error.to_string())?;
            Ok((default, legacy))
        })
        .as_ref()
        .map(|_| ())
        .map_err(|error| TlsError::new(TlsFailureKind::Setup, BACKEND, error.clone()))
}

/// How the verify callback treats the leaf certificate.
#[derive(Debug, Clone, Copy)]
enum Policy {
    /// Accept only what the profile's check accepts.
    Enforce(CertificateCheck),
    /// Record what the trust store would say, and let the handshake finish.
    /// Only for [`LegacyBackend::diagnose`], which never returns the stream.
    RecordOnly,
}

/// What the verify callback saw and decided during one handshake.
#[derive(Debug, Default)]
struct Observed {
    /// DER of the leaf certificate.
    leaf: Option<Vec<u8>>,
    /// `None` until decided; then `Ok` or the reason for rejection.
    decision: Option<Result<(), TlsFailureKind>>,
}

type ObservedSlot = Arc<Mutex<Observed>>;

/// The OpenSSL backend.
#[derive(Clone, Debug)]
pub(crate) struct LegacyBackend {
    platform: Arc<dyn ServerCertVerifier>,
}

impl LegacyBackend {
    /// `platform` is the trust store verifier from the rustls backend.
    pub(crate) fn new(platform: Arc<dyn ServerCertVerifier>) -> Self {
        Self { platform }
    }

    /// A handshake with the Legacy TLS settings and the profile's
    /// certificate check.
    ///
    /// # Errors
    ///
    /// A classified [`TlsError`]. There is no retry.
    pub(crate) async fn connect<S>(
        &self,
        stream: S,
        host: &Host,
        check: CertificateCheck,
    ) -> Result<(SslStream<S>, TlsSession), TlsError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let (tls, observed) = self.handshake(stream, host, Policy::Enforce(check)).await?;
        // Belt and braces: the callback must have run and accepted the leaf.
        // If OpenSSL ever finished a handshake without asking, refuse it.
        if !matches!(observed.decision, Some(Ok(()))) {
            return Err(TlsError::new(
                TlsFailureKind::Setup,
                BACKEND,
                "the server's certificate was not checked during the handshake",
            ));
        }
        let session = session_of(tls.ssl());
        Ok((tls, session))
    }

    /// The opt-in diagnostic handshake: see [`super::diagnose_with_legacy_tls`].
    ///
    /// # Errors
    ///
    /// A classified [`TlsError`] when even the legacy settings cannot
    /// complete a handshake.
    pub(crate) async fn diagnose<S>(&self, stream: S, host: &Host) -> Result<LegacyDiagnosis, TlsError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let (mut tls, observed) = self.handshake(stream, host, Policy::RecordOnly).await?;
        let session = session_of(tls.ssl());
        let certificate_problems = match observed.decision {
            Some(Err(TlsFailureKind::CertificateRejected { problems, .. })) => problems,
            Some(Err(_)) => vec![CertificateProblem::Other],
            Some(Ok(())) | None => Vec::new(),
        };
        // Nothing is sent: close straight away. A failure to close cleanly
        // does not change what was learnt.
        let _ = tls.shutdown().await;
        drop(tls);
        Ok(LegacyDiagnosis {
            version: session.version,
            cipher_suite: session.cipher_suite,
            peer: session.peer,
            certificate_problems,
        })
    }

    async fn handshake<S>(&self, stream: S, host: &Host, policy: Policy) -> Result<(SslStream<S>, Observed), TlsError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        load_providers()?;
        let mut ssl = self.configured_ssl(host)?;
        let slot = ObservedSlot::default();
        let callback_slot = slot.clone();
        let platform = self.platform.clone();
        let host_name = host.as_str().to_string();
        ssl.set_verify_callback(SslVerifyMode::PEER, move |_preverified, context| {
            verify_callback(&*platform, &host_name, policy, &callback_slot, context)
        });
        let mut tls = SslStream::new(ssl, stream).map_err(|error| setup_error(&error))?;
        let result = Pin::new(&mut tls).connect().await;
        let observed = slot
            .lock()
            .map(|mut observed| std::mem::take(&mut *observed))
            .unwrap_or_default();
        match result {
            Ok(()) => Ok((tls, observed)),
            Err(error) => Err(classify_failure(&error, observed)),
        }
    }

    /// An `Ssl` for one connection with every Legacy TLS setting applied.
    fn configured_ssl(&self, host: &Host) -> Result<Ssl, TlsError> {
        let mut builder = SslConnector::builder(SslMethod::tls_client()).map_err(|error| setup_error(&error))?;
        builder
            .set_min_proto_version(Some(SslVersion::TLS1))
            .map_err(|error| setup_error(&error))?;
        builder
            .set_cipher_list(LEGACY_CIPHERS)
            .map_err(|error| setup_error(&error))?;
        builder.set_security_level(0);
        builder.set_options(
            SslOptions::ALLOW_UNSAFE_LEGACY_RENEGOTIATION
                | SslOptions::from_bits_retain(openssl_sys::SSL_OP_LEGACY_SERVER_CONNECT),
        );
        let connector = builder.build();
        let mut configuration = connector.configure().map_err(|error| setup_error(&error))?;
        // The platform verifier checks the name, so both backends agree.
        configuration.set_verify_hostname(false);
        // `into_ssl` sends the name as SNI unless it is an IP address.
        configuration
            .into_ssl(host.as_str())
            .map_err(|error| setup_error(&error))
    }
}

/// The verify callback's logic. OpenSSL calls it once per chain element and
/// again for each error; only the leaf (depth 0) is decided, once, with the
/// whole chain the server sent.
fn verify_callback(
    platform: &dyn ServerCertVerifier,
    host: &str,
    policy: Policy,
    slot: &ObservedSlot,
    context: &mut X509StoreContextRef,
) -> bool {
    if context.error_depth() != 0 {
        return true;
    }
    let Ok(mut observed) = slot.lock() else {
        return false;
    };
    if let Some(decision) = &observed.decision {
        return decision.is_ok() || matches!(policy, Policy::RecordOnly);
    }
    let Some(leaf) = context.current_cert().and_then(|cert| cert.to_der().ok()) else {
        return false;
    };
    let intermediates = intermediates(context);
    let decision = match policy {
        Policy::Enforce(CertificateCheck::Pinned(pin)) => check_pin(&leaf, pin),
        Policy::Enforce(CertificateCheck::TrustStore) | Policy::RecordOnly => {
            check_trust_store(platform, host, &leaf, &intermediates)
        }
    };
    let accept = decision.is_ok() || matches!(policy, Policy::RecordOnly);
    observed.leaf = Some(leaf);
    observed.decision = Some(decision);
    accept
}

/// The certificates the server sent after its leaf, as DER.
fn intermediates(context: &X509StoreContextRef) -> Vec<CertificateDer<'static>> {
    let ssl: Option<&SslRef> = X509StoreContext::ssl_idx()
        .ok()
        .and_then(|index| context.ex_data(index));
    let chain = ssl.and_then(SslRef::peer_cert_chain).or_else(|| context.chain());
    chain
        .map(|chain| {
            chain
                .iter()
                .skip(1)
                .filter_map(|cert| cert.to_der().ok())
                .map(CertificateDer::from)
                .collect()
        })
        .unwrap_or_default()
}

/// The pinned check: the leaf's SHA-256 must equal the pin.
fn check_pin(leaf: &[u8], pin: Sha256Fingerprint) -> Result<(), TlsFailureKind> {
    let presented = Sha256Fingerprint::of_certificate_der(leaf);
    if presented == pin {
        Ok(())
    } else {
        Err(TlsFailureKind::PinMismatch {
            expected: pin,
            presented,
        })
    }
}

/// The trust store check, by the same platform verifier rustls uses.
fn check_trust_store(
    platform: &dyn ServerCertVerifier,
    host: &str,
    leaf: &[u8],
    intermediates: &[CertificateDer<'static>],
) -> Result<(), TlsFailureKind> {
    let server_name = ServerName::try_from(host.to_string()).map_err(|_| TlsFailureKind::InvalidHostName)?;
    let end_entity = CertificateDer::from(leaf.to_vec());
    platform
        .verify_server_cert(&end_entity, intermediates, &server_name, &[], UnixTime::now())
        .map(|_| ())
        .map_err(|error| trust_store_rejection(leaf, host, &error))
}

/// Builds the [`TlsError`] for a failed handshake. The callback's own
/// rejection is the most precise explanation; otherwise OpenSSL's reasons.
fn classify_failure(error: &openssl::ssl::Error, observed: Observed) -> TlsError {
    let peer = observed.leaf.as_deref().and_then(|der| CertSummary::from_der(der).ok());
    let reasons: Vec<String> = error
        .ssl_error()
        .map(|stack| {
            stack
                .errors()
                .iter()
                .filter_map(|entry| entry.reason().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let kind = match observed.decision {
        Some(Err(rejection)) => rejection,
        _ => classify_reasons(&reasons).unwrap_or_else(|| match error.io_error() {
            Some(io) => TlsFailureKind::Io(io.kind()),
            None if error.code() == ErrorCode::SYSCALL || error.code() == ErrorCode::ZERO_RETURN => {
                TlsFailureKind::Io(std::io::ErrorKind::UnexpectedEof)
            }
            None => TlsFailureKind::Other,
        }),
    };
    let detail = if reasons.is_empty() {
        error.to_string()
    } else {
        reasons.join("; ")
    };
    TlsError::new(kind, BACKEND, detail).with_peer(peer)
}

/// Maps OpenSSL reason strings to a cause (ADR 0002's OpenSSL rows).
///
/// The strings change between OpenSSL releases (3.0 says `sslv3 alert
/// handshake failure`, 3.5 says `ssl/tls alert handshake failure`), so the
/// match is by substring, and the integration tests with real handshakes
/// must be rerun whenever `openssl-src` is bumped.
pub(crate) fn classify_reasons(reasons: &[String]) -> Option<TlsFailureKind> {
    let has = |needle: &str| reasons.iter().any(|reason| reason.contains(needle));
    if has("unsupported protocol") || has("alert protocol version") || has("no protocols available") {
        Some(TlsFailureKind::ProtocolTooOld)
    } else if has("bad signature") {
        Some(TlsFailureKind::BadSignature)
    } else if has("dh key too small") || has("bad dh value") {
        Some(TlsFailureKind::WeakKeyExchange)
    } else if has("unsafe legacy renegotiation disabled") {
        Some(TlsFailureKind::InsecureRenegotiation)
    } else if has("handshake failure") || has("no shared cipher") || has("no ciphers available") {
        Some(TlsFailureKind::NoSharedCipher)
    } else if has("wrong version number") || has("packet length too long") || has("record layer failure") {
        Some(TlsFailureKind::NotTls)
    } else {
        None
    }
}

/// What a finished OpenSSL handshake negotiated.
fn session_of(ssl: &SslRef) -> TlsSession {
    let version = match ssl.version2() {
        Some(SslVersion::TLS1_3) => TlsVersion::Tls13,
        Some(SslVersion::TLS1_2) => TlsVersion::Tls12,
        Some(SslVersion::TLS1_1) => TlsVersion::Tls11,
        Some(SslVersion::TLS1) => TlsVersion::Tls10,
        _ => TlsVersion::Unknown,
    };
    let cipher_suite = ssl
        .current_cipher()
        .map(|cipher| cipher.standard_name().unwrap_or(cipher.name()).to_string())
        .unwrap_or_default();
    let peer = ssl
        .peer_certificate()
        .and_then(|cert| cert.to_der().ok())
        .and_then(|der| CertSummary::from_der(&der).ok());
    TlsSession {
        backend: TlsBackendKind::OpenSsl,
        version,
        cipher_suite,
        peer,
    }
}

fn setup_error(error: &dyn std::fmt::Display) -> TlsError {
    TlsError::new(TlsFailureKind::Setup, BACKEND, error.to_string())
}

/// The version of the linked OpenSSL, for job reports and diagnostics.
pub(crate) fn openssl_version() -> &'static str {
    openssl::version::version()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reasons(text: &[&str]) -> Option<TlsFailureKind> {
        classify_reasons(&text.iter().map(|t| (*t).to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn openssl_reasons_map_to_the_adr_table() {
        assert_eq!(
            reasons(&["tlsv1 alert protocol version"]),
            Some(TlsFailureKind::ProtocolTooOld)
        );
        assert_eq!(reasons(&["unsupported protocol"]), Some(TlsFailureKind::ProtocolTooOld));
        assert_eq!(
            reasons(&["no protocols available"]),
            Some(TlsFailureKind::ProtocolTooOld)
        );
        assert_eq!(reasons(&["bad signature"]), Some(TlsFailureKind::BadSignature));
        assert_eq!(reasons(&["dh key too small"]), Some(TlsFailureKind::WeakKeyExchange));
        assert_eq!(reasons(&["bad dh value"]), Some(TlsFailureKind::WeakKeyExchange));
        assert_eq!(
            reasons(&["unsafe legacy renegotiation disabled"]),
            Some(TlsFailureKind::InsecureRenegotiation)
        );
        assert_eq!(
            reasons(&["ssl/tls alert handshake failure"]),
            Some(TlsFailureKind::NoSharedCipher)
        );
        assert_eq!(
            reasons(&["sslv3 alert handshake failure"]),
            Some(TlsFailureKind::NoSharedCipher)
        );
        assert_eq!(reasons(&["no shared cipher"]), Some(TlsFailureKind::NoSharedCipher));
        assert_eq!(reasons(&["no ciphers available"]), Some(TlsFailureKind::NoSharedCipher));
        assert_eq!(reasons(&["wrong version number"]), Some(TlsFailureKind::NotTls));
        assert_eq!(reasons(&["packet length too long"]), Some(TlsFailureKind::NotTls));
        assert_eq!(reasons(&["something new"]), None);
        assert_eq!(reasons(&[]), None);
    }

    #[test]
    fn the_pin_is_compared_exactly() {
        let pin = Sha256Fingerprint::of_certificate_der(b"leaf");
        assert_eq!(check_pin(b"leaf", pin), Ok(()));
        assert_eq!(
            check_pin(b"other", pin),
            Err(TlsFailureKind::PinMismatch {
                expected: pin,
                presented: Sha256Fingerprint::of_certificate_der(b"other"),
            })
        );
    }

    #[test]
    fn the_linked_openssl_is_the_3_5_lts_line() {
        assert!(openssl_version().starts_with("OpenSSL 3.5."), "{}", openssl_version());
    }
}
