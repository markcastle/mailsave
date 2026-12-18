//! One failure type for both backends, classified into what the person can
//! act on (AC-3). The app shows the cause and names the profile that would
//! work. It never switches profile itself (SEC-1).

use crate::cert::{CertProblem, CertSummary};
use crate::profile::Fingerprint;
use std::fmt;

/// Which backend produced a failure or a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// rustls.
    Rustls,
    /// Vendored OpenSSL.
    OpenSsl,
    /// No TLS (Plaintext profile, or a failure before TLS started).
    None,
}

/// The cause, in the user's terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsFailureKind {
    /// The server only speaks a TLS version this profile does not allow.
    ProtocolTooOld,
    /// The two sides have no cipher suite (or key exchange) in common.
    NoSharedCipher,
    /// The server's Diffie-Hellman group is too small for this profile.
    WeakKeyExchange,
    /// The server does not support secure renegotiation (RFC 5746).
    InsecureRenegotiation,
    /// A signature did not verify: either the server's handshake signature
    /// does not match its certificate's key (it does not hold the private
    /// key) or a certificate signature is broken. Possible impersonation;
    /// no profile is suggested.
    BadHandshakeSignature,
    /// The certificate failed the check this profile asks for.
    Certificate(Vec<CertProblem>),
    /// A pinned certificate was expected and a different one was presented.
    PinMismatch {
        /// What the account has stored.
        expected: Fingerprint,
    },
    /// STARTTLS was required and the server does not advertise it.
    StartTlsNotOffered,
    /// The server answered STARTTLS with something other than OK.
    StartTlsRefused,
    /// Bytes arrived between the STARTTLS OK and the handshake (possible
    /// injection; see "Why TLS is better without STARTTLS", USENIX 2021).
    StartTlsInjection,
    /// The server greeted with PREAUTH, so STARTTLS is impossible.
    PreauthBlocksStartTls,
    /// This build has no legacy backend.
    LegacyBackendMissing,
    /// Socket error.
    Io,
    /// Anything we could not classify. Detail carries the library text.
    Other,
}

/// What the connection test tells the person to try (AC-3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suggestion {
    /// Switch this account to Legacy TLS.
    LegacyTls,
    /// Review the certificate and pin it if they trust it.
    PinCertificate,
    /// Pin, and the server also needs Legacy TLS.
    LegacyTlsAndPin,
    /// The server has changed certificate: confirm with the provider before
    /// accepting the new one.
    ReviewNewCertificate,
    /// No profile change helps (for example STARTTLS missing: use port 993,
    /// or Plaintext if the user accepts that).
    NoProfileHelps,
}

/// A failed connection attempt.
#[derive(Clone, Debug)]
pub struct TlsFailure {
    /// The classified cause.
    pub kind: TlsFailureKind,
    /// Backend that failed.
    pub backend: Backend,
    /// Library text, for the diagnostic log only (never contains secrets:
    /// no credentials have been sent at this point).
    pub detail: String,
    /// The leaf certificate, when one was received, for the SEC-4 dialog.
    pub peer: Option<CertSummary>,
}

impl TlsFailure {
    /// Construct with no certificate.
    pub fn new(kind: TlsFailureKind, backend: Backend, detail: impl Into<String>) -> Self {
        Self {
            kind,
            backend,
            detail: detail.into(),
            peer: None,
        }
    }

    /// The profile that would work, if any, given what was tried.
    pub fn suggestion(&self) -> Suggestion {
        use TlsFailureKind as K;
        let legacy_needed = matches!(
            self.kind,
            K::ProtocolTooOld | K::NoSharedCipher | K::WeakKeyExchange | K::InsecureRenegotiation
        );
        match &self.kind {
            _ if legacy_needed && self.backend == Backend::Rustls => Suggestion::LegacyTls,
            K::Certificate(p) if p.contains(&CertProblem::ObsoleteAlgorithm) && self.backend == Backend::OpenSsl => {
                Suggestion::LegacyTlsAndPin
            }
            K::Certificate(_) => Suggestion::PinCertificate,
            K::PinMismatch { .. } => Suggestion::ReviewNewCertificate,
            _ => Suggestion::NoProfileHelps,
        }
    }
}

impl fmt::Display for TlsFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} via {:?}", self.kind, self.backend)
    }
}

/// Classify a rustls error. `peer` is the leaf the verifier saw, if any;
/// `host` and `now_unix` let us explain certificate failures ourselves.
pub fn classify_rustls(err: &rustls::Error, peer: Option<CertSummary>, host: &str, now_unix: i64) -> TlsFailure {
    use rustls::{AlertDescription as A, Error as E, PeerIncompatible as P};
    let kind = match err {
        // A TLS 1.0/1.1-only server answers our TLS 1.2 ClientHello with a
        // protocol_version alert. Observed against s_server -tls1 / -tls1_1.
        E::AlertReceived(A::ProtocolVersion) => TlsFailureKind::ProtocolTooOld,
        E::PeerIncompatible(P::ServerDoesNotSupportTls12Or13)
        | E::PeerIncompatible(P::ServerTlsVersionIsDisabledByOurConfig) => TlsFailureKind::ProtocolTooOld,
        // No common suite: the server sends handshake_failure (or, rarely,
        // insufficient_security). rustls offers no CBC-without-ECDHE, no DHE,
        // no RSA key exchange, no 3DES and no RC4, so this is the usual
        // outcome for an old TLS 1.2 server.
        E::AlertReceived(A::HandshakeFailure) | E::AlertReceived(A::InsufficientSecurity) => {
            TlsFailureKind::NoSharedCipher
        }
        E::PeerIncompatible(P::NoCipherSuitesInCommon) | E::PeerIncompatible(P::NoKxGroupsInCommon) => {
            TlsFailureKind::NoSharedCipher
        }
        // rustls reports a failed handshake signature as a certificate error.
        E::InvalidCertificate(rustls::CertificateError::BadSignature) => TlsFailureKind::BadHandshakeSignature,
        E::InvalidCertificate(ce) => TlsFailureKind::Certificate(cert_problems(peer.as_ref(), host, now_unix, ce)),
        // Pin mismatches are recognised by the caller from what the pinned
        // verifier recorded, not from the error value.
        _ => TlsFailureKind::Other,
    };
    TlsFailure {
        kind,
        backend: Backend::Rustls,
        detail: format!("{err:?}"),
        peer,
    }
}

/// Combine what the certificate shows with what the verifier said.
fn cert_problems(
    peer: Option<&CertSummary>,
    host: &str,
    now_unix: i64,
    ce: &rustls::CertificateError,
) -> Vec<CertProblem> {
    use rustls::CertificateError as C;
    let mut problems = peer.map(|p| p.visible_problems(host, now_unix)).unwrap_or_default();
    let from_verifier = match ce {
        C::Expired | C::ExpiredContext { .. } => Some(CertProblem::Expired),
        C::NotValidYet | C::NotValidYetContext { .. } => Some(CertProblem::NotYetValid),
        C::NotValidForName | C::NotValidForNameContext { .. } => Some(CertProblem::WrongHostName),
        C::UnknownIssuer => Some(CertProblem::UnknownIssuer),
        _ => None,
    };
    if let Some(p) = from_verifier
        && !problems.contains(&p)
    {
        // Self-signed explains "unknown issuer"; do not show both.
        if !(p == CertProblem::UnknownIssuer && problems.contains(&CertProblem::SelfSigned)) {
            problems.push(p);
        }
    }
    if problems.is_empty() {
        problems.push(CertProblem::Other);
    }
    problems
}

/// Classify a failure from the OpenSSL backend.
///
/// OpenSSL reports causes as reason strings in its error queue. They are
/// stable within a release series and we vendor an exact version, but the
/// mapping must be re-checked by test whenever `openssl-src` is bumped.
#[cfg(feature = "legacy-tls")]
pub fn classify_openssl(
    err: &openssl::ssl::Error,
    verify: Option<VerifyOutcome>,
    host: &str,
    now_unix: i64,
) -> TlsFailure {
    let reasons: Vec<String> = err
        .ssl_error()
        .map(|s| {
            s.errors()
                .iter()
                .filter_map(|e| e.reason().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let has = |needle: &str| reasons.iter().any(|r| r.contains(needle));
    let mut why = String::new();
    let (kind, peer) = match verify {
        Some(VerifyOutcome::Rejected { kind, peer, why: w }) => {
            why = w;
            (kind, Some(peer))
        }
        _ if has("unsupported protocol") || has("alert protocol version") || has("no protocols available") => {
            (TlsFailureKind::ProtocolTooOld, None)
        }
        _ if has("bad signature") => (TlsFailureKind::BadHandshakeSignature, None),
        _ if has("dh key too small") || has("bad dh value") => (TlsFailureKind::WeakKeyExchange, None),
        _ if has("unsafe legacy renegotiation disabled") => (TlsFailureKind::InsecureRenegotiation, None),
        _ if has("handshake failure") || has("no shared cipher") || has("no ciphers available") => {
            (TlsFailureKind::NoSharedCipher, None)
        }
        _ => (TlsFailureKind::Other, None),
    };
    let _ = (host, now_unix);
    TlsFailure {
        kind,
        backend: Backend::OpenSsl,
        detail: match (reasons.is_empty(), why.is_empty()) {
            (true, _) => err.to_string(),
            (false, true) => reasons.join("; "),
            (false, false) => format!("{}; verifier: {why}", reasons.join("; ")),
        },
        peer,
    }
}

/// What our certificate callback decided, recorded for classification.
#[cfg(feature = "legacy-tls")]
#[derive(Clone, Debug)]
pub enum VerifyOutcome {
    /// Accepted.
    Accepted(CertSummary),
    /// Rejected, with the reason and the certificate for the UI.
    Rejected {
        /// Classified reason.
        kind: TlsFailureKind,
        /// The leaf.
        peer: CertSummary,
        /// What the verifier said, for the diagnostic log.
        why: String,
    },
}

/// Map a certificate check failure from the platform verifier (used by both
/// backends) into problems, using the certificate itself first.
pub fn problems_from_verifier_error(
    peer: &CertSummary,
    host: &str,
    now_unix: i64,
    err: &rustls::Error,
) -> Vec<CertProblem> {
    match err {
        rustls::Error::InvalidCertificate(ce) => cert_problems(Some(peer), host, now_unix, ce),
        _ => {
            let mut p = peer.visible_problems(host, now_unix);
            if p.is_empty() {
                p.push(CertProblem::Other);
            }
            p
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{AlertDescription as A, CertificateError as C, Error as E, PeerIncompatible as P};

    fn kind(e: E) -> TlsFailureKind {
        classify_rustls(&e, None, "localhost", 0).kind
    }

    /// The rustls rows of the ADR 0002 classification table.
    #[test]
    fn rustls_errors_map_to_user_causes() {
        assert_eq!(
            kind(E::AlertReceived(A::ProtocolVersion)),
            TlsFailureKind::ProtocolTooOld
        );
        assert_eq!(
            kind(E::PeerIncompatible(P::ServerDoesNotSupportTls12Or13)),
            TlsFailureKind::ProtocolTooOld
        );
        assert_eq!(
            kind(E::AlertReceived(A::HandshakeFailure)),
            TlsFailureKind::NoSharedCipher
        );
        assert_eq!(
            kind(E::InvalidCertificate(C::BadSignature)),
            TlsFailureKind::BadHandshakeSignature
        );
        assert_eq!(
            kind(E::InvalidCertificate(C::UnknownIssuer)),
            TlsFailureKind::Certificate(vec![CertProblem::UnknownIssuer])
        );
        assert_eq!(kind(E::DecryptError), TlsFailureKind::Other);
    }

    #[test]
    fn suggestions_never_weaken_after_a_signature_failure() {
        let f = TlsFailure::new(TlsFailureKind::BadHandshakeSignature, Backend::Rustls, "");
        assert_eq!(f.suggestion(), Suggestion::NoProfileHelps);
        let f = TlsFailure::new(TlsFailureKind::ProtocolTooOld, Backend::Rustls, "");
        assert_eq!(f.suggestion(), Suggestion::LegacyTls);
        // Already on the legacy backend: nothing weaker to offer.
        let f = TlsFailure::new(TlsFailureKind::ProtocolTooOld, Backend::OpenSsl, "");
        assert_eq!(f.suggestion(), Suggestion::NoProfileHelps);
    }
}
