//! One failure type for both TLS backends and for STARTTLS, classified into
//! causes a person can act on (AC-3).
//!
//! A [`TlsError`] says what went wrong in plain language, which backend was
//! in use, the library's own text for the diagnostic log, and the server's
//! certificate when one was received, so the pinning dialog can show it
//! (SEC-4).
//!
//! The link to advice is [`TlsError::security_failure`]: it turns the cause
//! into the [`SecurityFailure`] that [`crate::security::suggest_profile`]
//! understands, and [`TlsError::suggestion`] calls it. A suggestion is only
//! ever shown to the user. Nothing in this module or in [`super::connect`]
//! acts on it (SEC-1).

use std::fmt;

use crate::security::{CertificateProblem, ProfileSuggestion, SecurityFailure, SecurityProfile, Sha256Fingerprint};

use super::cert::CertSummary;

/// Which TLS implementation made a connection or reported a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TlsBackendKind {
    /// rustls, for the Strict and Pinned certificate profiles.
    Rustls,
    /// The vendored OpenSSL, for the Legacy TLS profile only.
    OpenSsl,
}

impl fmt::Display for TlsBackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rustls => "rustls",
            Self::OpenSsl => "OpenSSL",
        })
    }
}

/// The cause of a failed secure connection, in the user's terms.
///
/// Each variant's `Display` text says what happened and, where there is one,
/// what the person can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsFailureKind {
    /// The server offers only TLS versions older than the profile allows
    /// (for Strict: only TLS 1.0 or 1.1).
    ProtocolTooOld,
    /// The two sides have no cipher suite or key exchange in common. For a
    /// Strict attempt this is a likely cause, not a certain one: the
    /// server's alert does not say why it gave up.
    NoSharedCipher,
    /// The server's Diffie-Hellman group is too small even for Legacy TLS.
    WeakKeyExchange,
    /// The server lacks secure renegotiation (RFC 5746) and the backend
    /// refused it.
    InsecureRenegotiation,
    /// The certificate failed the trust store check.
    CertificateRejected {
        /// Everything found wrong with it, most important first.
        problems: Vec<CertificateProblem>,
        /// The fingerprint of the certificate the server presented.
        presented: Sha256Fingerprint,
    },
    /// The profile pins a certificate and the server presented another one.
    /// This can be a routine renewal or an attack; only the user can decide.
    PinMismatch {
        /// The fingerprint stored on the account.
        expected: Sha256Fingerprint,
        /// The fingerprint of the certificate presented now.
        presented: Sha256Fingerprint,
    },
    /// A handshake signature did not verify against the certificate's key:
    /// the server shows a certificate whose private key it does not hold.
    /// Possible impersonation. No profile is suggested.
    BadSignature,
    /// The server did not answer with TLS at all on a connection that
    /// expected implicit TLS (for example a plain IMAP greeting on 993).
    NotTls,
    /// STARTTLS is required and the server does not advertise it.
    StartTlsNotOffered,
    /// The server answered `STARTTLS` with something other than `OK`.
    StartTlsRefused,
    /// Data arrived after the server's `OK` to `STARTTLS` and before the TLS
    /// handshake. A careless client would treat it as protected; it is a
    /// known injection attack, so the connection is stopped.
    StartTlsInjection,
    /// The server greeted with `PREAUTH`, so it will never accept
    /// `STARTTLS` on this connection.
    PreauthGreeting,
    /// The server said something that is not IMAP where a greeting or a
    /// response was expected.
    UnexpectedServerResponse,
    /// The account uses Legacy TLS and this build has no legacy backend.
    LegacyBackendMissing,
    /// The host name cannot be used as a TLS server name.
    InvalidHostName,
    /// The operating system's trust store could not be loaded.
    TrustStoreUnavailable,
    /// The TLS library could not be set up for this connection.
    Setup,
    /// The network connection failed or was closed.
    Io(std::io::ErrorKind),
    /// The handshake failed for a reason that could not be classified. The
    /// error's detail has the library's text.
    Other,
}

impl fmt::Display for TlsFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProtocolTooOld => f.write_str(
                "the server only offers a TLS version older than this account's security profile allows \
                 (probably TLS 1.0 or 1.1); the Legacy TLS profile can connect to it",
            ),
            Self::NoSharedCipher => f.write_str(
                "the server and MailSave have no encryption method in common (likely an old server that \
                 offers only obsolete cipher suites); the Legacy TLS profile can usually connect to it",
            ),
            Self::WeakKeyExchange => f.write_str(
                "the server's key exchange uses a Diffie-Hellman group too small even for Legacy TLS; \
                 ask the server's administrator to update it, or use a local TLS bridge",
            ),
            Self::InsecureRenegotiation => {
                f.write_str("the server does not support secure renegotiation and the connection was refused")
            }
            Self::CertificateRejected { problems, .. } => {
                f.write_str("the server's certificate was not accepted: ")?;
                for (i, problem) in problems.iter().enumerate() {
                    if i > 0 {
                        f.write_str("; ")?;
                    }
                    f.write_str(describe_problem(*problem))?;
                }
                f.write_str(". Check its details; if you trust it, you can pin this exact certificate")
            }
            Self::PinMismatch { .. } => f.write_str(
                "the server's certificate is not the one you accepted for this account. It may have been \
                 renewed, or someone may be intercepting the connection: confirm with the provider before \
                 accepting the new certificate",
            ),
            Self::BadSignature => f.write_str(
                "the server presented a certificate whose private key it does not hold; this is how an \
                 impersonation looks, so the connection was stopped",
            ),
            Self::NotTls => f.write_str(
                "the server did not answer with TLS; check the port and the connection type \
                 (implicit TLS on 993, STARTTLS on 143)",
            ),
            Self::StartTlsNotOffered => f.write_str(
                "the server does not offer STARTTLS, which this account requires; use implicit TLS \
                 (usually port 993) if the server has it",
            ),
            Self::StartTlsRefused => f.write_str("the server refused to start TLS"),
            Self::StartTlsInjection => f.write_str(
                "the server sent unexpected data right after agreeing to start TLS, which is how a \
                 STARTTLS injection attack looks; the connection was stopped",
            ),
            Self::PreauthGreeting => f.write_str(
                "the server logged in before encryption started (PREAUTH), so STARTTLS is impossible; \
                 use implicit TLS (usually port 993)",
            ),
            Self::UnexpectedServerResponse => {
                f.write_str("the server's reply was not valid IMAP; check the host name and port")
            }
            Self::LegacyBackendMissing => f.write_str(
                "this account uses the Legacy TLS profile, but this build of MailSave was made without \
                 Legacy TLS support; use a standard build",
            ),
            Self::InvalidHostName => f.write_str("the host name cannot be used for a TLS connection"),
            Self::TrustStoreUnavailable => {
                f.write_str("the operating system's list of trusted certificate authorities could not be loaded")
            }
            Self::Setup => f.write_str("the TLS library could not be set up for this connection"),
            Self::Io(kind) => write!(f, "the network connection failed ({kind})"),
            Self::Other => f.write_str("the secure connection could not be established"),
        }
    }
}

/// The phrase for one certificate problem, as the dialog shows it.
fn describe_problem(problem: CertificateProblem) -> &'static str {
    match problem {
        CertificateProblem::SelfSigned => "it is self-signed",
        CertificateProblem::UnknownIssuer => "it was issued by an authority this computer does not trust",
        CertificateProblem::Expired => "it has expired",
        CertificateProblem::NotYetValid => "it is not valid yet",
        CertificateProblem::HostNameMismatch => "it is for a different host name",
        CertificateProblem::ObsoleteAlgorithm => "it uses an obsolete signature algorithm or key size",
        CertificateProblem::ValidityTooLong => {
            "it is valid for longer than this operating system accepts (more than 825 days)"
        }
        CertificateProblem::Other => "it failed the certificate check",
    }
}

/// Importance order of certificate problems: the first one present is the
/// one [`TlsError::security_failure`] reports.
const PROBLEM_ORDER: [CertificateProblem; 8] = [
    CertificateProblem::SelfSigned,
    CertificateProblem::Expired,
    CertificateProblem::NotYetValid,
    CertificateProblem::HostNameMismatch,
    CertificateProblem::UnknownIssuer,
    CertificateProblem::ObsoleteAlgorithm,
    CertificateProblem::ValidityTooLong,
    CertificateProblem::Other,
];

/// A failed attempt to secure a connection.
///
/// Invariant: `detail` holds only library and protocol text from before any
/// credentials are sent; this module never sees a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind}")]
pub struct TlsError {
    kind: TlsFailureKind,
    backend: Option<TlsBackendKind>,
    detail: String,
    // Boxed so that a `Result<_, TlsError>` stays small.
    peer: Option<Box<CertSummary>>,
}

impl TlsError {
    /// A failure with no certificate attached.
    pub(crate) fn new(kind: TlsFailureKind, backend: Option<TlsBackendKind>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            backend,
            detail: detail.into(),
            peer: None,
        }
    }

    /// Attaches the server's certificate.
    pub(crate) fn with_peer(mut self, peer: Option<CertSummary>) -> Self {
        self.peer = peer.map(Box::new);
        self
    }

    /// The classified cause.
    #[must_use]
    pub fn kind(&self) -> &TlsFailureKind {
        &self.kind
    }

    /// The backend in use, or `None` when the failure happened before TLS
    /// started (STARTTLS exchange, set-up checks).
    #[must_use]
    pub fn backend(&self) -> Option<TlsBackendKind> {
        self.backend
    }

    /// The library's own text, for the diagnostic log. Not for display as
    /// the main message: [`fmt::Display`] is.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// The leaf certificate the server presented, when one was received and
    /// could be read. The pinning dialog shows it (SEC-4).
    #[must_use]
    pub fn peer(&self) -> Option<&CertSummary> {
        self.peer.as_deref()
    }

    /// The cause as the profile module's [`SecurityFailure`], or `None` when
    /// the failure is not about transport security settings (network
    /// errors, impersonation, injection, and the like).
    #[must_use]
    pub fn security_failure(&self) -> Option<SecurityFailure> {
        match &self.kind {
            TlsFailureKind::ProtocolTooOld => Some(SecurityFailure::TlsVersionTooOld),
            TlsFailureKind::NoSharedCipher => Some(SecurityFailure::NoSharedCipherSuite),
            TlsFailureKind::CertificateRejected { problems, presented } => Some(SecurityFailure::CertificateInvalid {
                problem: primary_problem(problems),
                presented: *presented,
            }),
            TlsFailureKind::PinMismatch { presented, .. } => {
                Some(SecurityFailure::PinnedCertificateChanged { presented: *presented })
            }
            TlsFailureKind::NotTls | TlsFailureKind::StartTlsNotOffered => Some(SecurityFailure::TlsNotOffered),
            TlsFailureKind::WeakKeyExchange
            | TlsFailureKind::InsecureRenegotiation
            | TlsFailureKind::BadSignature
            | TlsFailureKind::StartTlsRefused
            | TlsFailureKind::StartTlsInjection
            | TlsFailureKind::PreauthGreeting
            | TlsFailureKind::UnexpectedServerResponse
            | TlsFailureKind::LegacyBackendMissing
            | TlsFailureKind::InvalidHostName
            | TlsFailureKind::TrustStoreUnavailable
            | TlsFailureKind::Setup
            | TlsFailureKind::Io(_)
            | TlsFailureKind::Other => None,
        }
    }

    /// The profile that would get past this failure, as advice for the
    /// connection test (AC-3). Never applied automatically (SEC-1).
    #[must_use]
    pub fn suggestion(&self, current: &SecurityProfile) -> ProfileSuggestion {
        self.security_failure()
            .map_or(ProfileSuggestion::NoProfileHelps, |failure| {
                crate::security::suggest_profile(current, &failure)
            })
    }
}

/// The most important problem in a list, by [`PROBLEM_ORDER`].
fn primary_problem(problems: &[CertificateProblem]) -> CertificateProblem {
    PROBLEM_ORDER
        .into_iter()
        .find(|candidate| problems.contains(candidate))
        .unwrap_or(CertificateProblem::Other)
}

/// Combines what the certificate shows with what a verifier said.
///
/// The certificate's own problems come first. The verifier adds a problem
/// only if it is not already listed; an untrusted issuer is not added when
/// the certificate is self-signed, which already explains it, and "expired"
/// is not added when the dates show the certificate is not valid yet. The
/// result is never empty.
pub(crate) fn certificate_problems(
    visible: Vec<CertificateProblem>,
    from_verifier: Option<CertificateProblem>,
) -> Vec<CertificateProblem> {
    let mut problems = visible;
    if let Some(problem) = from_verifier {
        // Windows has one verdict for "outside its validity period" and
        // reports it as expired, even when the certificate's dates show it
        // is not valid yet. The dates are the better evidence.
        let explained = (problem == CertificateProblem::UnknownIssuer
            && problems.contains(&CertificateProblem::SelfSigned))
            || (problem == CertificateProblem::Expired && problems.contains(&CertificateProblem::NotYetValid));
        if !explained && !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    if problems.is_empty() {
        problems.push(CertificateProblem::Other);
    }
    problems
}

/// What a rustls certificate error says, as a problem, when it says
/// something the certificate itself cannot show.
pub(crate) fn problem_from_rustls(error: &rustls::CertificateError) -> Option<CertificateProblem> {
    use rustls::CertificateError as C;
    // The unit variants are deprecated in favour of the `Context` ones, but
    // verifiers outside rustls (the platform verifier on Windows and macOS)
    // may still return them, so both are matched.
    #[allow(deprecated)]
    match error {
        C::Expired | C::ExpiredContext { .. } => Some(CertificateProblem::Expired),
        C::NotValidYet | C::NotValidYetContext { .. } => Some(CertificateProblem::NotYetValid),
        C::NotValidForName | C::NotValidForNameContext { .. } => Some(CertificateProblem::HostNameMismatch),
        C::UnknownIssuer => Some(CertificateProblem::UnknownIssuer),
        // Only "this algorithm is not supported" means obsolete. The
        // `ForPublicKey` variant means the signature does not fit the key it
        // was checked with (for example a candidate issuer of the wrong key
        // type), which says nothing about the certificate's age.
        C::UnsupportedSignatureAlgorithm | C::UnsupportedSignatureAlgorithmContext { .. } => {
            Some(CertificateProblem::ObsoleteAlgorithm)
        }
        _ => None,
    }
}

/// Classifies a rustls handshake error that is not a certificate decision.
///
/// Certificate decisions are classified by the caller from what its
/// verifier recorded, because only it knows the certificate and the pin.
/// This covers the protocol rows of ADR 0002's table.
pub(crate) fn classify_rustls(error: &rustls::Error) -> TlsFailureKind {
    use rustls::{
        AlertDescription as A, CertificateError as C, Error as E, InvalidMessage as M, PeerIncompatible as P,
    };
    match error {
        // A TLS 1.0 or 1.1 only server answers our TLS 1.2 hello with a
        // protocol_version alert (observed, ADR 0002 S2, S3, S6, T4).
        E::AlertReceived(A::ProtocolVersion)
        | E::PeerIncompatible(P::ServerDoesNotSupportTls12Or13 | P::ServerTlsVersionIsDisabledByOurConfig) => {
            TlsFailureKind::ProtocolTooOld
        }
        // No common suite: the server sends handshake_failure (observed,
        // S4, S5) or, rarely, insufficient_security.
        E::AlertReceived(A::HandshakeFailure | A::InsufficientSecurity)
        | E::PeerIncompatible(P::NoCipherSuitesInCommon | P::NoKxGroupsInCommon) => TlsFailureKind::NoSharedCipher,
        // rustls reports a handshake signature that does not verify as a
        // certificate error (observed, P11).
        E::InvalidCertificate(C::BadSignature) => TlsFailureKind::BadSignature,
        // A plain-text reply such as "* OK" read as a TLS record.
        E::InvalidMessage(M::InvalidContentType | M::UnknownProtocolVersion) => TlsFailureKind::NotTls,
        _ => TlsFailureKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Timestamp;
    use crate::security::{LegacyTlsAcknowledgement, TlsWrapping};

    fn fp(byte: u8) -> Sha256Fingerprint {
        Sha256Fingerprint::from_bytes([byte; 32])
    }

    fn error(kind: TlsFailureKind) -> TlsError {
        TlsError::new(kind, Some(TlsBackendKind::Rustls), "detail")
    }

    #[test]
    fn rustls_protocol_errors_map_to_the_adr_table() {
        use rustls::{
            AlertDescription as A, CertificateError as C, Error as E, InvalidMessage as M, PeerIncompatible as P,
        };
        let cases = [
            (E::AlertReceived(A::ProtocolVersion), TlsFailureKind::ProtocolTooOld),
            (
                E::PeerIncompatible(P::ServerDoesNotSupportTls12Or13),
                TlsFailureKind::ProtocolTooOld,
            ),
            (
                E::PeerIncompatible(P::ServerTlsVersionIsDisabledByOurConfig),
                TlsFailureKind::ProtocolTooOld,
            ),
            (E::AlertReceived(A::HandshakeFailure), TlsFailureKind::NoSharedCipher),
            (
                E::AlertReceived(A::InsufficientSecurity),
                TlsFailureKind::NoSharedCipher,
            ),
            (
                E::PeerIncompatible(P::NoCipherSuitesInCommon),
                TlsFailureKind::NoSharedCipher,
            ),
            (
                E::PeerIncompatible(P::NoKxGroupsInCommon),
                TlsFailureKind::NoSharedCipher,
            ),
            (E::InvalidCertificate(C::BadSignature), TlsFailureKind::BadSignature),
            (E::DecryptError, TlsFailureKind::Other),
            (E::InvalidMessage(M::InvalidContentType), TlsFailureKind::NotTls),
            (E::InvalidMessage(M::UnknownProtocolVersion), TlsFailureKind::NotTls),
            (E::HandshakeNotComplete, TlsFailureKind::Other),
        ];
        for (input, expected) in cases {
            assert_eq!(classify_rustls(&input), expected, "{input:?}");
        }
    }

    #[test]
    fn rustls_certificate_errors_add_what_the_certificate_cannot_show() {
        use rustls::CertificateError as C;
        assert_eq!(problem_from_rustls(&C::Expired), Some(CertificateProblem::Expired));
        assert_eq!(
            problem_from_rustls(&C::NotValidYet),
            Some(CertificateProblem::NotYetValid)
        );
        assert_eq!(
            problem_from_rustls(&C::NotValidForName),
            Some(CertificateProblem::HostNameMismatch)
        );
        assert_eq!(
            problem_from_rustls(&C::UnknownIssuer),
            Some(CertificateProblem::UnknownIssuer)
        );
        #[allow(deprecated)]
        let unsupported = C::UnsupportedSignatureAlgorithm;
        assert_eq!(
            problem_from_rustls(&unsupported),
            Some(CertificateProblem::ObsoleteAlgorithm)
        );
        assert_eq!(problem_from_rustls(&C::Revoked), None);
        let mismatch = C::UnsupportedSignatureAlgorithmForPublicKeyContext {
            signature_algorithm_id: Vec::new(),
            public_key_algorithm_id: Vec::new(),
        };
        assert_eq!(problem_from_rustls(&mismatch), None);
    }

    #[test]
    fn certificate_problems_merge_without_repeats_and_are_never_empty() {
        use CertificateProblem as P;
        assert_eq!(certificate_problems(vec![], None), [P::Other]);
        assert_eq!(certificate_problems(vec![], Some(P::UnknownIssuer)), [P::UnknownIssuer]);
        assert_eq!(
            certificate_problems(vec![P::SelfSigned], Some(P::UnknownIssuer)),
            [P::SelfSigned]
        );
        assert_eq!(certificate_problems(vec![P::Expired], Some(P::Expired)), [P::Expired]);
        assert_eq!(
            certificate_problems(vec![P::NotYetValid], Some(P::Expired)),
            [P::NotYetValid]
        );
        assert_eq!(
            certificate_problems(vec![P::HostNameMismatch], Some(P::UnknownIssuer)),
            [P::HostNameMismatch, P::UnknownIssuer]
        );
    }

    #[test]
    fn the_most_important_problem_is_reported_to_the_suggestion_logic() {
        use CertificateProblem as P;
        assert_eq!(primary_problem(&[P::ObsoleteAlgorithm, P::Expired]), P::Expired);
        assert_eq!(primary_problem(&[P::HostNameMismatch, P::SelfSigned]), P::SelfSigned);
        assert_eq!(primary_problem(&[]), P::Other);
    }

    #[test]
    fn failures_map_to_suggestions_and_never_to_a_profile() {
        let strict = SecurityProfile::default();
        assert_eq!(
            error(TlsFailureKind::ProtocolTooOld).suggestion(&strict),
            ProfileSuggestion::LegacyTls
        );
        assert_eq!(
            error(TlsFailureKind::NoSharedCipher).suggestion(&strict),
            ProfileSuggestion::LegacyTls
        );
        let rejected = error(TlsFailureKind::CertificateRejected {
            problems: vec![CertificateProblem::Expired],
            presented: fp(1),
        });
        assert_eq!(
            rejected.suggestion(&strict),
            ProfileSuggestion::PinCertificate {
                presented: fp(1),
                problem: CertificateProblem::Expired
            }
        );
        let changed = error(TlsFailureKind::PinMismatch {
            expected: fp(1),
            presented: fp(2),
        });
        assert_eq!(
            changed.suggestion(&strict),
            ProfileSuggestion::ReviewChangedCertificate { presented: fp(2) }
        );
        assert_eq!(
            error(TlsFailureKind::NotTls).suggestion(&strict),
            ProfileSuggestion::Plaintext
        );
        assert_eq!(
            error(TlsFailureKind::StartTlsNotOffered).suggestion(&strict),
            ProfileSuggestion::Plaintext
        );
        let legacy = SecurityProfile::LegacyTls {
            wrapping: TlsWrapping::Implicit,
            certificate: crate::security::CertificateCheck::TrustStore,
            acknowledgement: LegacyTlsAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
        };
        assert_eq!(
            error(TlsFailureKind::ProtocolTooOld).suggestion(&legacy),
            ProfileSuggestion::LocalTlsBridge
        );
        for kind in [
            TlsFailureKind::WeakKeyExchange,
            TlsFailureKind::InsecureRenegotiation,
            TlsFailureKind::BadSignature,
            TlsFailureKind::StartTlsRefused,
            TlsFailureKind::StartTlsInjection,
            TlsFailureKind::PreauthGreeting,
            TlsFailureKind::UnexpectedServerResponse,
            TlsFailureKind::LegacyBackendMissing,
            TlsFailureKind::InvalidHostName,
            TlsFailureKind::TrustStoreUnavailable,
            TlsFailureKind::Setup,
            TlsFailureKind::Io(std::io::ErrorKind::ConnectionReset),
            TlsFailureKind::Other,
        ] {
            let failure = error(kind.clone());
            assert_eq!(failure.security_failure(), None, "{kind:?}");
            assert_eq!(failure.suggestion(&strict), ProfileSuggestion::NoProfileHelps);
            assert!(!failure.to_string().is_empty());
        }
    }

    #[test]
    fn messages_say_what_happened_and_what_to_do() {
        let rejected = error(TlsFailureKind::CertificateRejected {
            problems: vec![CertificateProblem::SelfSigned, CertificateProblem::HostNameMismatch],
            presented: fp(1),
        });
        let text = rejected.to_string();
        assert!(text.contains("self-signed"), "{text}");
        assert!(text.contains("different host name"), "{text}");
        assert!(text.contains("pin"), "{text}");
        for problem in PROBLEM_ORDER {
            assert!(!describe_problem(problem).is_empty());
        }
        assert!(error(TlsFailureKind::ProtocolTooOld).to_string().contains("Legacy TLS"));
        assert!(
            error(TlsFailureKind::Io(std::io::ErrorKind::ConnectionReset))
                .to_string()
                .contains("network")
        );
        assert_eq!(TlsBackendKind::Rustls.to_string(), "rustls");
        assert_eq!(TlsBackendKind::OpenSsl.to_string(), "OpenSSL");
        let plain = TlsError::new(TlsFailureKind::Other, None, "library text");
        assert_eq!(plain.detail(), "library text");
        assert_eq!(plain.backend(), None);
        assert!(plain.peer().is_none());
        assert_eq!(plain.kind(), &TlsFailureKind::Other);
    }
}
