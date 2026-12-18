//! The modern backend: rustls, TLS 1.2 and 1.3 only.
//!
//! Trust comes from `rustls-platform-verifier`, which asks the operating
//! system to verify the chain (Windows CryptoAPI, macOS Security.framework)
//! and on Linux uses webpki with the system's CA files. That is the same
//! trust decision the user's mail client and browser make, including
//! enterprise roots installed by policy, which a bundled root list
//! (`webpki-roots`) would miss.
//!
//! Every connection gets a verifier wrapper that records the leaf it was
//! shown, so a failure can be explained from the certificate itself.

use crate::cert::CertSummary;
use crate::failure::{Backend, TlsFailure, TlsFailureKind, classify_rustls};
use crate::profile::{Fingerprint, Trust};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::sync::{Arc, Mutex};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// What a verifier saw during one handshake.
#[derive(Debug, Default)]
pub struct Observed {
    /// DER of the leaf certificate.
    pub leaf: Option<Vec<u8>>,
    /// Set when a pinned verifier saw a different certificate.
    pub pin_mismatch: Option<Fingerprint>,
}

/// Shared slot a verifier writes and the connect function reads.
pub type ObservedSlot = Arc<Mutex<Observed>>;

fn record(slot: &ObservedSlot, der: &[u8]) {
    if let Ok(mut o) = slot.lock() {
        o.leaf = Some(der.to_vec());
    }
}

/// Wraps any verifier and records the leaf it was asked about.
#[derive(Debug)]
pub struct Recording {
    inner: Arc<dyn ServerCertVerifier>,
    slot: ObservedSlot,
}

impl ServerCertVerifier for Recording {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        record(&self.slot, end_entity);
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(m, c, d)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
    fn requires_raw_public_keys(&self) -> bool {
        self.inner.requires_raw_public_keys()
    }
}

/// Accepts exactly one leaf certificate, by SHA-256 of its DER.
///
/// Chain, dates and host name are deliberately not checked: that is what
/// pinning means (SEC-4). The handshake signature IS checked against the
/// pinned certificate's key, using the provider's algorithms, so a party
/// that only copied the public certificate cannot complete the handshake.
#[derive(Debug)]
pub struct Pinned {
    pin: Fingerprint,
    algs: WebPkiSupportedAlgorithms,
    slot: ObservedSlot,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        record(&self.slot, end_entity);
        if Fingerprint::of_der(end_entity) == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            if let Ok(mut o) = self.slot.lock() {
                o.pin_mismatch = Some(self.pin);
            }
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.algs)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.algs)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// The rustls backend. Build once per process; it is cheap to share.
#[derive(Clone, Debug)]
pub struct StrictBackend {
    provider: Arc<CryptoProvider>,
    platform: Arc<dyn ServerCertVerifier>,
}

impl StrictBackend {
    /// Uses the aws-lc-rs provider and the OS trust store.
    ///
    /// # Errors
    /// When the platform verifier cannot be created (no usable trust store).
    pub fn new() -> Result<Self, rustls::Error> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let platform = Arc::new(rustls_platform_verifier::Verifier::new(provider.clone())?);
        Ok(Self { provider, platform })
    }

    /// Like [`StrictBackend::new`] but also trusting `extra` roots, passed to
    /// the OS verifier as additional anchors. Used for a private CA, and by
    /// the spike's CI job on Windows and macOS, where adding a root to the
    /// system store non-interactively is not reliable.
    ///
    /// # Errors
    /// As [`StrictBackend::new`].
    pub fn with_extra_roots(extra: Vec<CertificateDer<'static>>) -> Result<Self, rustls::Error> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let platform = Arc::new(rustls_platform_verifier::Verifier::new_with_extra_roots(
            extra,
            provider.clone(),
        )?);
        Ok(Self { provider, platform })
    }

    /// The OS-trust verifier, shared with the legacy backend so both make
    /// the same chain decision.
    pub fn platform_verifier(&self) -> Arc<dyn ServerCertVerifier> {
        self.platform.clone()
    }

    /// TLS handshake on an already connected stream.
    ///
    /// # Errors
    /// A classified [`TlsFailure`]; the peer certificate is attached when one
    /// was received.
    pub async fn connect(
        &self,
        tcp: TcpStream,
        host: &str,
        trust: Trust,
    ) -> Result<(TlsStream<TcpStream>, crate::Negotiated), TlsFailure> {
        let slot: ObservedSlot = Arc::default();
        let verifier: Arc<dyn ServerCertVerifier> = match trust {
            Trust::System => Arc::new(Recording {
                inner: self.platform.clone(),
                slot: slot.clone(),
            }),
            Trust::Pinned(pin) => Arc::new(Pinned {
                pin,
                algs: self.provider.signature_verification_algorithms,
                slot: slot.clone(),
            }),
        };
        let config = rustls::ClientConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|e| TlsFailure::new(TlsFailureKind::Other, Backend::Rustls, e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        let name = ServerName::try_from(host.to_string())
            .map_err(|e| TlsFailure::new(TlsFailureKind::Other, Backend::Rustls, e.to_string()))?;
        let now = now_unix();
        match TlsConnector::from(Arc::new(config)).connect(name, tcp).await {
            Ok(stream) => {
                let (_, conn) = stream.get_ref();
                let leaf = conn.peer_certificates().and_then(|c| c.first());
                let neg = crate::Negotiated {
                    backend: Backend::Rustls,
                    protocol: conn.protocol_version().map(|v| format!("{v:?}")).unwrap_or_default(),
                    cipher: conn
                        .negotiated_cipher_suite()
                        .map(|s| format!("{:?}", s.suite()))
                        .unwrap_or_default(),
                    peer: leaf.and_then(|c| CertSummary::from_der(c).ok()),
                };
                Ok((stream, neg))
            }
            Err(io) => {
                let observed = slot.lock().map(|mut o| std::mem::take(&mut *o)).unwrap_or_default();
                let peer = observed.leaf.as_deref().and_then(|d| CertSummary::from_der(d).ok());
                let failure = match (observed.pin_mismatch, io.get_ref()) {
                    (Some(expected), _) => TlsFailure {
                        kind: TlsFailureKind::PinMismatch { expected },
                        backend: Backend::Rustls,
                        detail: io.to_string(),
                        peer,
                    },
                    (None, Some(inner)) => match inner.downcast_ref::<rustls::Error>() {
                        Some(e) => classify_rustls(e, peer, host, now),
                        None => TlsFailure::new(TlsFailureKind::Io, Backend::Rustls, io.to_string()),
                    },
                    (None, None) => TlsFailure::new(TlsFailureKind::Io, Backend::Rustls, io.to_string()),
                };
                Err(failure)
            }
        }
    }
}

/// Seconds since the Unix epoch.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
