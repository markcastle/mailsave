//! The modern backend: rustls with the ring crypto provider, TLS 1.2 and 1.3
//! only. It serves the Strict and Pinned certificate profiles.
//!
//! Trust comes from `rustls-platform-verifier`, which asks the operating
//! system to verify the chain (CryptoAPI on Windows, Security.framework on
//! macOS) and on Linux uses webpki with the system's CA files. That is the
//! decision the user's other mail and web software makes, including
//! enterprise roots installed by policy. The same verifier instance is
//! handed to the legacy backend, so both backends trust exactly the same
//! certificates (ADR 0002, decision 1).
//!
//! Each handshake gets its own small verifier wrapper that records the leaf
//! certificate it was shown. A failure can then be explained from the
//! certificate itself, and a pin mismatch can be told apart from any other
//! rejection.

use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::accounts::Host;
use crate::clock::{Clock, SystemClock};
use crate::security::{CertificateCheck, Sha256Fingerprint};

use super::cert::CertSummary;
use super::failure::{
    TlsBackendKind, TlsError, TlsFailureKind, certificate_problems, classify_rustls, problem_from_rustls,
};
use super::{TlsSession, TlsVersion};

const BACKEND: Option<TlsBackendKind> = Some(TlsBackendKind::Rustls);

/// What a verifier saw during one handshake.
#[derive(Debug, Default)]
struct Observed {
    /// DER of the leaf certificate.
    leaf: Option<Vec<u8>>,
    /// The verifier rejected the leaf, and why.
    rejection: Option<TlsFailureKind>,
}

/// Slot a per-handshake verifier writes and [`StrictBackend::connect`] reads.
type ObservedSlot = Arc<Mutex<Observed>>;

/// Wraps the platform verifier and records the leaf and its verdict.
#[derive(Debug)]
struct Recording {
    inner: Arc<dyn ServerCertVerifier>,
    host: String,
    slot: ObservedSlot,
}

impl ServerCertVerifier for Recording {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let verdict = self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now);
        if let Ok(mut observed) = self.slot.lock() {
            observed.leaf = Some(end_entity.to_vec());
            if let Err(error) = &verdict {
                observed.rejection = Some(trust_store_rejection(end_entity, &self.host, error));
            }
        }
        verdict
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Accepts exactly one leaf certificate, by SHA-256 of its DER.
///
/// Chain, dates and host name are deliberately not checked: that is what
/// pinning means (SEC-4). The handshake signature IS checked against the
/// pinned certificate's key with the provider's algorithms, so a server that
/// only copied the public certificate cannot complete the handshake.
#[derive(Debug)]
struct Pinned {
    pin: Sha256Fingerprint,
    algorithms: WebPkiSupportedAlgorithms,
    slot: ObservedSlot,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let presented = Sha256Fingerprint::of_certificate_der(end_entity);
        let matches = presented == self.pin;
        if let Ok(mut observed) = self.slot.lock() {
            observed.leaf = Some(end_entity.to_vec());
            if !matches {
                observed.rejection = Some(TlsFailureKind::PinMismatch {
                    expected: self.pin,
                    presented,
                });
            }
        }
        if matches {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Explains a trust store rejection of `leaf` from the certificate itself
/// first, then from the verifier's error. Shared with the legacy backend so
/// both describe the same certificate the same way.
pub(crate) fn trust_store_rejection(leaf: &[u8], host: &str, error: &rustls::Error) -> TlsFailureKind {
    let from_verifier = match error {
        rustls::Error::InvalidCertificate(certificate_error) => problem_from_rustls(certificate_error),
        _ => None,
    };
    let visible = CertSummary::from_der(leaf)
        .map(|summary| summary.visible_problems(host, SystemClock.now()))
        .unwrap_or_default();
    TlsFailureKind::CertificateRejected {
        problems: certificate_problems(visible, from_verifier),
        presented: Sha256Fingerprint::of_certificate_der(leaf),
    }
}

/// The rustls backend. Built once per process and cheap to clone.
#[derive(Clone, Debug)]
pub(crate) struct StrictBackend {
    provider: Arc<CryptoProvider>,
    platform: Arc<dyn ServerCertVerifier>,
}

impl StrictBackend {
    /// Uses the ring provider and the OS trust store, plus any `extra_roots`.
    ///
    /// # Errors
    ///
    /// [`TlsFailureKind::TrustStoreUnavailable`] when the platform verifier
    /// cannot be built, for example when no CA certificates can be found
    /// on Linux or an extra root is not a valid certificate.
    pub(crate) fn new(extra_roots: Vec<CertificateDer<'static>>) -> Result<Self, TlsError> {
        // One provider for the workspace, ring, chosen here and never taken
        // from the process default (ADR 0002 consequences). rustls 0.23.48
        // deprecated this constructor because ring has no post-quantum key
        // exchange; that trade-off is the workspace's recorded decision and
        // is tracked for review, so the warning is silenced only here.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let platform = rustls_platform_verifier::Verifier::new_with_extra_roots(extra_roots, provider.clone())
            .map_err(|error| TlsError::new(TlsFailureKind::TrustStoreUnavailable, BACKEND, error.to_string()))?;
        Ok(Self {
            provider,
            platform: Arc::new(platform),
        })
    }

    /// The OS trust verifier, shared with the legacy backend.
    #[cfg(feature = "legacy-tls")]
    pub(crate) fn platform_verifier(&self) -> Arc<dyn ServerCertVerifier> {
        self.platform.clone()
    }

    /// The TLS handshake on an already connected stream.
    ///
    /// # Errors
    ///
    /// A classified [`TlsError`] carrying the server's certificate when one
    /// was received. There is no retry: a failure is returned as it is.
    pub(crate) async fn connect<S>(
        &self,
        stream: S,
        host: &Host,
        check: CertificateCheck,
    ) -> Result<(TlsStream<S>, TlsSession), TlsError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let server_name = ServerName::try_from(host.as_str().to_string())
            .map_err(|error| TlsError::new(TlsFailureKind::InvalidHostName, BACKEND, error.to_string()))?;
        let slot = ObservedSlot::default();
        let verifier: Arc<dyn ServerCertVerifier> = match check {
            CertificateCheck::TrustStore => Arc::new(Recording {
                inner: self.platform.clone(),
                host: host.as_str().to_string(),
                slot: slot.clone(),
            }),
            CertificateCheck::Pinned(pin) => Arc::new(Pinned {
                pin,
                algorithms: self.provider.signature_verification_algorithms,
                slot: slot.clone(),
            }),
        };
        let config = rustls::ClientConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|error| TlsError::new(TlsFailureKind::Setup, BACKEND, error.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        match TlsConnector::from(Arc::new(config)).connect(server_name, stream).await {
            Ok(tls) => {
                let session = session_of(tls.get_ref().1);
                Ok((tls, session))
            }
            Err(io) => Err(classify_failure(&io, &slot)),
        }
    }
}

/// Builds the [`TlsError`] for a failed handshake from the I/O error and
/// what the verifier recorded.
fn classify_failure(io: &std::io::Error, slot: &ObservedSlot) -> TlsError {
    let observed = slot
        .lock()
        .map(|mut observed| std::mem::take(&mut *observed))
        .unwrap_or_default();
    let peer = observed.leaf.as_deref().and_then(|der| CertSummary::from_der(der).ok());
    let rustls_error = io.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>());
    let kind = match (observed.rejection, rustls_error) {
        // The verifier's own decision is the most precise explanation.
        (Some(rejection), _) => rejection,
        (None, Some(error)) => classify_rustls(error),
        (None, None) => TlsFailureKind::Io(io.kind()),
    };
    let detail = rustls_error.map_or_else(|| io.to_string(), |error| format!("{error:?}"));
    TlsError::new(kind, BACKEND, detail).with_peer(peer)
}

/// What a finished rustls handshake negotiated.
fn session_of(connection: &rustls::ClientConnection) -> TlsSession {
    let version = match connection.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => TlsVersion::Tls13,
        Some(rustls::ProtocolVersion::TLSv1_2) => TlsVersion::Tls12,
        _ => TlsVersion::Unknown,
    };
    let cipher_suite = connection
        .negotiated_cipher_suite()
        .map(|suite| iana_name(suite.suite()))
        .unwrap_or_default();
    let peer = connection
        .peer_certificates()
        .and_then(|chain| chain.first())
        .and_then(|leaf| CertSummary::from_der(leaf).ok());
    TlsSession {
        backend: TlsBackendKind::Rustls,
        version,
        cipher_suite,
        peer,
    }
}

/// The IANA name of a suite. rustls spells TLS 1.3 suites with a `TLS13_`
/// prefix; the registry (and OpenSSL) write `TLS_`.
fn iana_name(suite: rustls::CipherSuite) -> String {
    let name = suite.as_str().map_or_else(|| format!("{suite:?}"), str::to_string);
    match name.strip_prefix("TLS13_") {
        Some(rest) => format!("TLS_{rest}"),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suite_names_follow_the_iana_registry() {
        assert_eq!(
            iana_name(rustls::CipherSuite::TLS13_AES_128_GCM_SHA256),
            "TLS_AES_128_GCM_SHA256"
        );
        assert_eq!(
            iana_name(rustls::CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256),
            "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256"
        );
    }

    #[test]
    fn a_failure_without_a_tls_error_is_a_network_failure() {
        let io = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset");
        let error = classify_failure(&io, &ObservedSlot::default());
        assert_eq!(error.kind(), &TlsFailureKind::Io(std::io::ErrorKind::ConnectionReset));
        assert_eq!(error.backend(), BACKEND);
    }

    #[test]
    fn a_trust_store_rejection_of_unreadable_bytes_still_names_the_fingerprint() {
        let kind = trust_store_rejection(
            b"junk",
            "localhost",
            &rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding),
        );
        assert_eq!(
            kind,
            TlsFailureKind::CertificateRejected {
                problems: vec![crate::security::CertificateProblem::Other],
                presented: Sha256Fingerprint::of_certificate_der(b"junk"),
            }
        );
        let general = trust_store_rejection(b"junk", "localhost", &rustls::Error::General("x".into()));
        assert!(matches!(general, TlsFailureKind::CertificateRejected { .. }));
    }
}
