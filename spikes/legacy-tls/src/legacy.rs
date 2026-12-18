//! The legacy backend: a statically linked (vendored) OpenSSL 3, used only
//! for accounts whose profile is Legacy TLS.
//!
//! Settings and why:
//!
//! - minimum protocol TLS 1.0, maximum left at the library's best (TLS 1.3),
//!   so an upgraded server is used at its best without the user acting;
//! - security level 0, which OpenSSL 3 needs for TLS 1.0/1.1 (their
//!   handshake signs with MD5+SHA-1), for DH groups under 2048 bits and for
//!   RSA keys under 2048 bits;
//! - cipher list `ALL:!aNULL:!eNULL:@SECLEVEL=0`: everything that both
//!   authenticates the server and encrypts, including CBC-SHA1, DHE, plain
//!   RSA key exchange and (because the vendored build enables weak ciphers)
//!   3DES and RC4. Anonymous and NULL suites stay out: they give no
//!   protection at all, so Plaintext is the honest choice instead;
//! - `SSL_OP_LEGACY_SERVER_CONNECT`, which OpenSSL 3 turned off by default,
//!   so servers without RFC 5746 renegotiation_info still connect;
//!   `ALLOW_UNSAFE_LEGACY_RENEGOTIATION` so a renegotiating old server does
//!   not abort mid-session;
//! - the legacy provider loaded (built into libcrypto because openssl-src
//!   uses `no-module`), needed only for RC4.
//!
//! Trust: OpenSSL's own store is not used at all. The vendored OpenSSL has
//! no idea where Windows or macOS keep their roots. Instead, our callback
//! hands the leaf to the same platform verifier rustls uses, or compares it
//! with the pin. The handshake signature is still verified by OpenSSL
//! against the leaf's key, so pinning is not "accept anything".

use crate::cert::CertSummary;
use crate::failure::{
    Backend, TlsFailure, TlsFailureKind, VerifyOutcome, classify_openssl, problems_from_verifier_error,
};
use crate::profile::{Fingerprint, Trust};
use crate::strict::now_unix;
use openssl::provider::Provider;
use openssl::ssl::{Ssl, SslConnector, SslMethod, SslOptions, SslVerifyMode, SslVersion};
use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::net::TcpStream;
use tokio_openssl::SslStream;

/// The cipher list for Legacy TLS. See module docs.
pub const LEGACY_CIPHERS: &str = "ALL:!aNULL:!eNULL:@SECLEVEL=0";

static PROVIDERS: OnceLock<Result<(Provider, Provider), String>> = OnceLock::new();

/// Load the default and legacy providers once per process. Loading any
/// provider explicitly switches off OpenSSL's implicit default provider, so
/// both are loaded.
fn providers() -> Result<(), String> {
    PROVIDERS
        .get_or_init(|| {
            let default = Provider::load(None, "default").map_err(|e| e.to_string())?;
            let legacy = Provider::load(None, "legacy").map_err(|e| e.to_string())?;
            Ok((default, legacy))
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

/// Options for one connection. All `true` is the Legacy TLS profile; the
/// switches exist so the spike can show which ones are actually needed.
#[derive(Clone, Copy, Debug)]
pub struct LegacyKnobs {
    /// Security level 0 (else OpenSSL's compiled default, 1 for openssl-src).
    pub seclevel0: bool,
    /// Load the legacy provider (RC4).
    pub legacy_provider: bool,
    /// Allow servers without RFC 5746.
    pub legacy_server_connect: bool,
    /// Minimum TLS 1.0 (else TLS 1.2).
    pub min_tls10: bool,
}

impl LegacyKnobs {
    /// What the Legacy TLS profile uses.
    pub const PROFILE: Self = Self {
        seclevel0: true,
        legacy_provider: true,
        legacy_server_connect: true,
        min_tls10: true,
    };
}

/// The OpenSSL backend.
#[derive(Clone)]
pub struct LegacyBackend {
    platform: Arc<dyn ServerCertVerifier>,
}

impl LegacyBackend {
    /// `platform` is the OS-trust verifier from the strict backend.
    pub fn new(platform: Arc<dyn ServerCertVerifier>) -> Self {
        Self { platform }
    }

    /// Handshake with the Legacy TLS profile settings.
    ///
    /// # Errors
    /// A classified [`TlsFailure`].
    pub async fn connect(
        &self,
        tcp: TcpStream,
        host: &str,
        trust: Trust,
    ) -> Result<(SslStream<TcpStream>, crate::Negotiated), TlsFailure> {
        self.connect_with(tcp, host, trust, LegacyKnobs::PROFILE).await
    }

    /// Handshake with explicit knobs (spike experiments only).
    ///
    /// # Errors
    /// A classified [`TlsFailure`].
    pub async fn connect_with(
        &self,
        tcp: TcpStream,
        host: &str,
        trust: Trust,
        knobs: LegacyKnobs,
    ) -> Result<(SslStream<TcpStream>, crate::Negotiated), TlsFailure> {
        let fail = |e: &dyn std::fmt::Display| TlsFailure::new(TlsFailureKind::Other, Backend::OpenSsl, e.to_string());
        if knobs.legacy_provider {
            providers().map_err(|e| fail(&e))?;
        }
        let mut b = SslConnector::builder(SslMethod::tls_client()).map_err(|e| fail(&e))?;
        let min = if knobs.min_tls10 {
            SslVersion::TLS1
        } else {
            SslVersion::TLS1_2
        };
        b.set_min_proto_version(Some(min)).map_err(|e| fail(&e))?;
        let list = if knobs.seclevel0 {
            LEGACY_CIPHERS
        } else {
            "ALL:!aNULL:!eNULL"
        };
        b.set_cipher_list(list).map_err(|e| fail(&e))?;
        if knobs.seclevel0 {
            b.set_security_level(0);
        }
        let legacy_connect = SslOptions::from_bits_retain(openssl_sys::SSL_OP_LEGACY_SERVER_CONNECT);
        if knobs.legacy_server_connect {
            b.set_options(SslOptions::ALLOW_UNSAFE_LEGACY_RENEGOTIATION | legacy_connect);
        } else {
            // OpenSSL 3 already leaves LEGACY_SERVER_CONNECT out of its
            // defaults (and out of SSL_OP_ALL); clearing makes the
            // experiment independent of that.
            b.clear_options(legacy_connect | SslOptions::ALLOW_UNSAFE_LEGACY_RENEGOTIATION);
        }
        let connector = b.build();

        let mut cfg = connector.configure().map_err(|e| fail(&e))?;
        // OpenSSL's own host name check is off: the platform verifier does it,
        // so both backends make the same decision.
        cfg.set_verify_hostname(false);
        let mut ssl: Ssl = cfg.into_ssl(host).map_err(|e| fail(&e))?;

        let outcome: Arc<Mutex<Option<VerifyOutcome>>> = Arc::default();
        let out2 = outcome.clone();
        let platform = self.platform.clone();
        let host_owned = host.to_string();
        ssl.set_verify_callback(SslVerifyMode::PEER, move |_preverified, ctx| {
            // OpenSSL calls this once per chain element (and again per error).
            // Only the leaf decision matters; decide once and remember it.
            if ctx.error_depth() != 0 {
                return true;
            }
            if let Ok(guard) = out2.lock()
                && let Some(done) = guard.as_ref()
            {
                return matches!(done, VerifyOutcome::Accepted(_));
            }
            let Some(leaf) = ctx.current_cert().and_then(|c| c.to_der().ok()) else {
                return false;
            };
            let intermediates: Vec<Vec<u8>> = ctx
                .chain()
                .map(|s| s.iter().skip(1).filter_map(|c| c.to_der().ok()).collect())
                .unwrap_or_default();
            let decision = decide(&*platform, &host_owned, trust, &leaf, &intermediates);
            let ok = matches!(decision, VerifyOutcome::Accepted(_));
            if let Ok(mut g) = out2.lock() {
                *g = Some(decision);
            }
            ok
        });

        let mut stream = SslStream::new(ssl, tcp).map_err(|e| fail(&e))?;
        let now = now_unix();
        match Pin::new(&mut stream).connect().await {
            Ok(()) => {
                let s = stream.ssl();
                let peer = s
                    .peer_certificate()
                    .and_then(|c| c.to_der().ok())
                    .and_then(|d| CertSummary::from_der(&d).ok());
                let cipher = s
                    .current_cipher()
                    .map(|c| c.standard_name().unwrap_or(c.name()).to_string())
                    .unwrap_or_default();
                let neg = crate::Negotiated {
                    backend: Backend::OpenSsl,
                    protocol: s.version_str().to_string(),
                    cipher,
                    peer,
                };
                Ok((stream, neg))
            }
            Err(e) => {
                let verify = outcome.lock().ok().and_then(|g| g.clone());
                Err(classify_openssl(&e, verify, host, now))
            }
        }
    }
}

/// The certificate decision, shared logic for the OpenSSL callback.
fn decide(
    platform: &dyn ServerCertVerifier,
    host: &str,
    trust: Trust,
    leaf: &[u8],
    intermediates: &[Vec<u8>],
) -> VerifyOutcome {
    let Ok(summary) = CertSummary::from_der(leaf) else {
        return VerifyOutcome::Rejected {
            kind: TlsFailureKind::Other,
            peer: empty_summary(leaf),
            why: "certificate could not be parsed".into(),
        };
    };
    match trust {
        Trust::Pinned(pin) => {
            if Fingerprint::of_der(leaf) == pin {
                VerifyOutcome::Accepted(summary)
            } else {
                VerifyOutcome::Rejected {
                    kind: TlsFailureKind::PinMismatch { expected: pin },
                    peer: summary,
                    why: "pin mismatch".into(),
                }
            }
        }
        Trust::System => {
            let ee = CertificateDer::from(leaf.to_vec());
            let inter: Vec<CertificateDer<'_>> =
                intermediates.iter().map(|d| CertificateDer::from(d.clone())).collect();
            let name = match ServerName::try_from(host.to_string()) {
                Ok(n) => n,
                Err(_) => {
                    return VerifyOutcome::Rejected {
                        kind: TlsFailureKind::Other,
                        peer: summary,
                        why: "invalid server name".into(),
                    };
                }
            };
            match platform.verify_server_cert(&ee, &inter, &name, &[], UnixTime::now()) {
                Ok(_) => VerifyOutcome::Accepted(summary),
                Err(e) => VerifyOutcome::Rejected {
                    kind: TlsFailureKind::Certificate(problems_from_verifier_error(&summary, host, now_unix(), &e)),
                    peer: summary,
                    why: format!("{e:?}"),
                },
            }
        }
    }
}

fn empty_summary(der: &[u8]) -> CertSummary {
    CertSummary {
        subject: String::new(),
        issuer: String::new(),
        not_before: String::new(),
        not_after: String::new(),
        not_before_unix: 0,
        not_after_unix: 0,
        names: Vec::new(),
        signature_algorithm: String::new(),
        key_bits: None,
        self_signed: false,
        fingerprint: Fingerprint::of_der(der),
    }
}

/// Version of the linked OpenSSL, for the job report and the ADR.
pub fn openssl_version() -> &'static str {
    openssl::version::version()
}
