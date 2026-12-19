//! Connection security profiles (specification section 5).
//!
//! MailSave must be able to read from any server that still answers,
//! including ones that only speak TLS 1.0, present a broken certificate, or
//! have no encryption at all. It must also never weaken a connection behind
//! the user's back. This module is where both of those are made true, with
//! types rather than with checks scattered through the code.
//!
//! # How the rules are enforced by construction
//!
//! - A [`SecurityProfile`] is the only description of how to connect. The
//!   default is [`SecurityProfile::Strict`].
//! - The two weak profiles carry an acknowledgement value
//!   ([`LegacyTlsAcknowledgement`], [`PlaintextAcknowledgement`]). Those types
//!   have private fields and a single constructor that the "I understand"
//!   step of the user interface calls. A weak profile without an
//!   acknowledgement cannot be written down, so it cannot exist (SEC-5).
//! - The two acknowledgements are different types. Agreeing to obsolete TLS
//!   does not let any code build a plaintext profile.
//! - A pinned certificate is a specific fingerprint. There is no value that
//!   means "accept any certificate" (SEC-4).
//! - STARTTLS has one meaning, required. There is no opportunistic variant to
//!   choose (SEC-9).
//! - Nothing in this module turns one profile into a weaker one.
//!   [`suggest_profile`] looks at a connection failure and returns a
//!   [`ProfileSuggestion`], which is advice to show the user and is not a
//!   profile: it cannot be handed to a connection (AC-3, SEC-1).
//!
//! OAuth sign-in is only allowed on Strict. That rule is checked where an
//! account is built (see [`crate::accounts::Account::new`]) using
//! [`SecurityProfile::permits_oauth`].

use std::fmt;

use sha2::{Digest, Sha256};

use crate::clock::Timestamp;

/// Port for IMAP over implicit TLS.
const PORT_IMAPS: u16 = 993;
/// Port for IMAP that starts unencrypted (STARTTLS or plaintext).
const PORT_IMAP: u16 = 143;

/// Why a profile value was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    /// Text that should be a certificate fingerprint is not 32 bytes of hex.
    #[error(
        "\"{0}\" is not a SHA-256 certificate fingerprint (expected 64 hexadecimal digits, optionally separated by colons)"
    )]
    InvalidFingerprint(String),
    /// A certificate was pinned on a profile that has no TLS.
    #[error(
        "a certificate cannot be pinned on the Plaintext profile because it does not use TLS; choose a TLS profile first"
    )]
    NothingToPin,
    /// Text that should name a kind of profile does not.
    #[error("\"{0}\" is not a known security profile")]
    UnknownKind(String),
}

/// The SHA-256 fingerprint of one certificate, used for pinning.
///
/// It is computed over the DER encoding of the server's own (leaf)
/// certificate, which is what `openssl x509 -fingerprint -sha256` prints.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sha256Fingerprint([u8; 32]);

impl Sha256Fingerprint {
    /// Wraps a raw digest.
    #[must_use]
    pub fn from_bytes(digest: [u8; 32]) -> Self {
        Self(digest)
    }

    /// Computes the fingerprint of a certificate from its DER bytes.
    #[must_use]
    pub fn of_certificate_der(der: &[u8]) -> Self {
        Self(Sha256::digest(der).into())
    }

    /// Parses a fingerprint as people paste it: upper or lower case, with or
    /// without colons or spaces between bytes.
    ///
    /// # Errors
    ///
    /// [`ProfileError::InvalidFingerprint`] unless exactly 64 hex digits remain.
    pub fn parse(text: &str) -> Result<Self, ProfileError> {
        let digits: String = text
            .chars()
            .filter(|c| *c != ':' && !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        crate::hex::decode(&digits)
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map(Self)
            .ok_or_else(|| ProfileError::InvalidFingerprint(text.chars().take(100).collect()))
    }

    /// The raw digest.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 64 lowercase hex digits with no separators: the form to store.
    #[must_use]
    pub fn to_hex(&self) -> String {
        crate::hex::encode(&self.0)
    }
}

impl fmt::Display for Sha256Fingerprint {
    /// Upper case pairs separated by colons, the form certificate tools show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(":")?;
            }
            write!(f, "{byte:02X}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Sha256Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Fingerprint({})", self.to_hex())
    }
}

/// How TLS is started on a connection that uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TlsWrapping {
    /// TLS from the first byte (usually port 993).
    Implicit,
    /// Connect unencrypted, then upgrade with `STARTTLS` (usually port 143).
    /// The upgrade is required: if the server does not offer it or it fails,
    /// the connection fails (SEC-9).
    StartTls,
}

impl TlsWrapping {
    /// The conventional port: 993 for implicit TLS, 143 for STARTTLS (AC-2).
    #[must_use]
    pub fn default_port(self) -> u16 {
        match self {
            Self::Implicit => PORT_IMAPS,
            Self::StartTls => PORT_IMAP,
        }
    }

    /// The wrapping to propose when the user has typed a port: STARTTLS for
    /// 143, implicit TLS for 993 and for any custom port (AC-2). It is a
    /// starting value for a form; the user can change it.
    #[must_use]
    pub fn default_for_port(port: u16) -> Self {
        if port == PORT_IMAP {
            Self::StartTls
        } else {
            Self::Implicit
        }
    }
}

/// How the server's certificate is checked on a TLS connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CertificateCheck {
    /// Chain and host name against the operating system's trust store.
    TrustStore,
    /// The server must present exactly the certificate the user accepted.
    /// Nothing else about it (issuer, dates, name) is checked, and any other
    /// certificate stops the connection (SEC-4).
    Pinned(Sha256Fingerprint),
}

/// Proof that the user agreed to connect with obsolete TLS (SEC-5).
///
/// It cannot be built except through [`LegacyTlsAcknowledgement::given_by_user`],
/// which must only be called from the step where the user has just been shown
/// [`Exposure::ObsoleteEncryption`] and confirmed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LegacyTlsAcknowledgement {
    acknowledged_at: Timestamp,
}

impl LegacyTlsAcknowledgement {
    /// Records that the user confirmed the Legacy TLS warning at this time.
    #[must_use]
    pub fn given_by_user(acknowledged_at: Timestamp) -> Self {
        Self { acknowledged_at }
    }

    /// When the user confirmed.
    #[must_use]
    pub fn acknowledged_at(&self) -> Timestamp {
        self.acknowledged_at
    }
}

/// Proof that the user agreed to connect with no encryption at all (SEC-5).
///
/// It cannot be built except through [`PlaintextAcknowledgement::given_by_user`],
/// which must only be called from the step where the user has just been shown
/// [`Exposure::NoEncryption`] and confirmed it. It is a different type from
/// [`LegacyTlsAcknowledgement`] on purpose: one does not stand in for the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlaintextAcknowledgement {
    acknowledged_at: Timestamp,
}

impl PlaintextAcknowledgement {
    /// Records that the user confirmed the Plaintext warning at this time.
    #[must_use]
    pub fn given_by_user(acknowledged_at: Timestamp) -> Self {
        Self { acknowledged_at }
    }

    /// When the user confirmed.
    #[must_use]
    pub fn acknowledged_at(&self) -> Timestamp {
        self.acknowledged_at
    }
}

// Reading a saved account back from the application database must rebuild
// the acknowledgement the user gave when the account was saved. That is not
// the user agreeing again, so it does not go through `given_by_user`. These
// constructors are crate-private: only the persistence layer, which wrote
// the record with the original time, calls them. Code outside the crate can
// still only obtain an acknowledgement from the "I understand" step.
impl LegacyTlsAcknowledgement {
    /// Rebuilds an acknowledgement that was given earlier and stored with its time.
    pub(crate) fn restored(acknowledged_at: Timestamp) -> Self {
        Self { acknowledged_at }
    }
}

impl PlaintextAcknowledgement {
    /// Rebuilds an acknowledgement that was given earlier and stored with its time.
    pub(crate) fn restored(acknowledged_at: Timestamp) -> Self {
        Self { acknowledged_at }
    }
}

/// How an account connects: the single source of truth for transport security.
///
/// The variants are the rows of the table in specification section 5. Pinning
/// combined with Legacy TLS is [`SecurityProfile::LegacyTls`] with
/// [`CertificateCheck::Pinned`].
///
/// The fields are public because every combination that can be written is
/// legal: the weak variants cannot be built without their acknowledgement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityProfile {
    /// TLS 1.2 or 1.3, certificate checked against the OS trust store.
    /// The default, and the only profile OAuth may use.
    Strict {
        /// Implicit TLS or required STARTTLS.
        wrapping: TlsWrapping,
    },
    /// TLS 1.2 or 1.3, and the server must present the pinned certificate.
    /// For self-signed, expired, wrongly named or privately issued certificates.
    Pinned {
        /// Implicit TLS or required STARTTLS.
        wrapping: TlsWrapping,
        /// The certificate the user accepted.
        fingerprint: Sha256Fingerprint,
    },
    /// TLS 1.0 or 1.1 and obsolete cipher suites are allowed. For old servers
    /// that cannot do TLS 1.2. Weak: needs an acknowledgement.
    LegacyTls {
        /// Implicit TLS or required STARTTLS.
        wrapping: TlsWrapping,
        /// Trust store check, or a pinned certificate.
        certificate: CertificateCheck,
        /// The user's agreement to the weaker encryption.
        acknowledgement: LegacyTlsAcknowledgement,
    },
    /// No encryption. The password and all mail cross the network readable.
    /// Weak: needs an acknowledgement.
    Plaintext {
        /// The user's agreement to sending everything unencrypted.
        acknowledgement: PlaintextAcknowledgement,
    },
}

impl Default for SecurityProfile {
    /// Strict with implicit TLS: the profile of a new account (AC-2).
    fn default() -> Self {
        Self::Strict {
            wrapping: TlsWrapping::Implicit,
        }
    }
}

impl SecurityProfile {
    /// Which row of the specification's table this is, for badges, reports
    /// and storage.
    #[must_use]
    pub fn kind(&self) -> SecurityProfileKind {
        match self {
            Self::Strict { .. } => SecurityProfileKind::Strict,
            Self::Pinned { .. } => SecurityProfileKind::Pinned,
            Self::LegacyTls {
                certificate: CertificateCheck::TrustStore,
                ..
            } => SecurityProfileKind::LegacyTls,
            Self::LegacyTls {
                certificate: CertificateCheck::Pinned(_),
                ..
            } => SecurityProfileKind::LegacyTlsPinned,
            Self::Plaintext { .. } => SecurityProfileKind::Plaintext,
        }
    }

    /// What kind of transport the connection uses.
    #[must_use]
    pub fn transport(&self) -> Transport {
        match self {
            Self::Strict { wrapping } | Self::Pinned { wrapping, .. } | Self::LegacyTls { wrapping, .. } => {
                match wrapping {
                    TlsWrapping::Implicit => Transport::ImplicitTls,
                    TlsWrapping::StartTls => Transport::StartTls,
                }
            }
            Self::Plaintext { .. } => Transport::Plaintext,
        }
    }

    /// The conventional port for this profile: 993 for implicit TLS, 143 for
    /// STARTTLS and for plaintext (AC-2).
    #[must_use]
    pub fn default_port(&self) -> u16 {
        match self.transport() {
            Transport::ImplicitTls => PORT_IMAPS,
            Transport::StartTls | Transport::Plaintext => PORT_IMAP,
        }
    }

    /// How the certificate is checked, or `None` when there is no TLS.
    #[must_use]
    pub fn certificate_check(&self) -> Option<CertificateCheck> {
        match self {
            Self::Strict { .. } => Some(CertificateCheck::TrustStore),
            Self::Pinned { fingerprint, .. } => Some(CertificateCheck::Pinned(*fingerprint)),
            Self::LegacyTls { certificate, .. } => Some(*certificate),
            Self::Plaintext { .. } => None,
        }
    }

    /// True for Legacy TLS and Plaintext: the profiles that show a permanent
    /// badge, are recorded in reports, trigger the "change this password"
    /// recommendation after a transfer (SEC-5, SEC-6) and need an extra
    /// warning when used for a destination (SEC-7).
    #[must_use]
    pub fn is_weak(&self) -> bool {
        self.exposure().is_some()
    }

    /// What a weak profile exposes, or `None` for Strict and Pinned.
    #[must_use]
    pub fn exposure(&self) -> Option<Exposure> {
        match self {
            Self::Strict { .. } | Self::Pinned { .. } => None,
            Self::LegacyTls { .. } => Some(Exposure::ObsoleteEncryption),
            Self::Plaintext { .. } => Some(Exposure::NoEncryption),
        }
    }

    /// Whether OAuth sign-in may use this profile. Only Strict may: a token
    /// must never travel over a link whose other end is not verified against
    /// the trust store with modern TLS.
    #[must_use]
    pub fn permits_oauth(&self) -> bool {
        matches!(self, Self::Strict { .. })
    }

    /// Returns this profile with the given certificate pinned.
    ///
    /// Call it only after the user has been shown the certificate's details
    /// and accepted it (SEC-4). Strict becomes Pinned; Pinned and Legacy TLS
    /// take the new fingerprint and keep everything else, including the
    /// Legacy TLS acknowledgement. The TLS versions allowed never change.
    ///
    /// # Errors
    ///
    /// [`ProfileError::NothingToPin`] on Plaintext, which has no certificate.
    pub fn with_pinned_certificate(self, fingerprint: Sha256Fingerprint) -> Result<Self, ProfileError> {
        match self {
            Self::Strict { wrapping } | Self::Pinned { wrapping, .. } => Ok(Self::Pinned { wrapping, fingerprint }),
            Self::LegacyTls {
                wrapping,
                acknowledgement,
                ..
            } => Ok(Self::LegacyTls {
                wrapping,
                certificate: CertificateCheck::Pinned(fingerprint),
                acknowledgement,
            }),
            Self::Plaintext { .. } => Err(ProfileError::NothingToPin),
        }
    }
}

/// The kind of transport a profile uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// TLS from the first byte.
    ImplicitTls,
    /// Unencrypted greeting, then a required `STARTTLS` upgrade.
    StartTls,
    /// No encryption at any point.
    Plaintext,
}

/// The name of a profile without its details: what a badge or a report shows
/// and what is stored as text (for example in an archive's `backup_runs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityProfileKind {
    /// Modern TLS, trust store.
    Strict,
    /// Modern TLS, pinned certificate.
    Pinned,
    /// Obsolete TLS allowed, trust store.
    LegacyTls,
    /// Obsolete TLS allowed, pinned certificate.
    LegacyTlsPinned,
    /// No encryption.
    Plaintext,
}

impl SecurityProfileKind {
    /// Every kind, in order from strongest to weakest.
    pub const ALL: [Self; 5] = [
        Self::Strict,
        Self::Pinned,
        Self::LegacyTls,
        Self::LegacyTlsPinned,
        Self::Plaintext,
    ];

    /// The stable identifier used in storage and reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Pinned => "pinned",
            Self::LegacyTls => "legacy_tls",
            Self::LegacyTlsPinned => "legacy_tls_pinned",
            Self::Plaintext => "plaintext",
        }
    }

    /// Parses the identifier produced by [`SecurityProfileKind::as_str`].
    ///
    /// # Errors
    ///
    /// [`ProfileError::UnknownKind`] for any other text.
    pub fn parse(text: &str) -> Result<Self, ProfileError> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == text)
            .ok_or_else(|| ProfileError::UnknownKind(text.chars().take(40).collect()))
    }

    /// True for the kinds that count as weak (Legacy TLS with or without a
    /// pin, and Plaintext).
    #[must_use]
    pub fn is_weak(self) -> bool {
        matches!(self, Self::LegacyTls | Self::LegacyTlsPinned | Self::Plaintext)
    }
}

impl fmt::Display for SecurityProfileKind {
    /// The name as the specification and the user interface spell it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Strict => "Strict",
            Self::Pinned => "Pinned certificate",
            Self::LegacyTls => "Legacy TLS",
            Self::LegacyTlsPinned => "Legacy TLS with pinned certificate",
            Self::Plaintext => "Plaintext",
        })
    }
}

/// What a weak profile exposes. The acknowledgement step must state this (SEC-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Exposure {
    /// Encryption that is known to be breakable.
    ObsoleteEncryption,
    /// No encryption: password and all mail are readable on the network.
    NoEncryption,
}

impl Exposure {
    /// The plain-language statement the user must be shown before agreeing.
    #[must_use]
    pub fn statement(self) -> &'static str {
        match self {
            Self::ObsoleteEncryption => {
                "This connection uses old encryption (TLS 1.0 or 1.1) that is known to be breakable. Someone on the \
                 network between you and the server may be able to read your password and your mail. Use it only \
                 for a server that offers nothing better, and change the account's password afterwards."
            }
            Self::NoEncryption => {
                "This connection is not encrypted. Your password and all of your mail cross the network in a form \
                 that anyone on the path can read. Use it only for a server with no working encryption, and change \
                 the account's password afterwards."
            }
        }
    }
}

/// Why a certificate failed its check, as far as the TLS layer could tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CertificateProblem {
    /// The certificate is signed by itself.
    SelfSigned,
    /// The issuer is not in the trust store (for example a private CA).
    UnknownIssuer,
    /// The validity period has ended.
    Expired,
    /// The validity period has not started.
    NotYetValid,
    /// The certificate is for a different host name.
    HostNameMismatch,
    /// The certificate is signed with SHA-1 or MD5, or has an RSA key shorter
    /// than 2048 bits. Modern verifiers refuse it even when everything else
    /// is right; it is typical of servers set up before about 2015.
    ObsoleteAlgorithm,
    /// The certificate is valid for longer than this operating system
    /// accepts. macOS and iOS refuse a server certificate issued on or after
    /// 1 July 2019 that is valid for more than 825 days, whoever issued it.
    /// Typical of a self-managed server whose certificate was made to last
    /// ten years.
    ValidityTooLong,
    /// Any other failure of the chain or name check.
    Other,
}

/// A connection failure that is about transport security, already classified
/// by the TLS layer. Input to [`suggest_profile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityFailure {
    /// The server offers only TLS versions older than the profile allows.
    TlsVersionTooOld,
    /// Client and server share no cipher suite or key exchange the profile allows.
    NoSharedCipherSuite,
    /// The certificate failed the trust store check.
    CertificateInvalid {
        /// What was wrong with it.
        problem: CertificateProblem,
        /// The fingerprint of the certificate the server presented.
        presented: Sha256Fingerprint,
    },
    /// The profile pins a certificate and the server presented a different one.
    PinnedCertificateChanged {
        /// The fingerprint of the certificate the server presented now.
        presented: Sha256Fingerprint,
    },
    /// The server does not offer TLS at all: no `STARTTLS` capability, or no
    /// TLS handshake on a port expected to speak implicit TLS.
    TlsNotOffered,
}

/// Advice about which profile would get past a [`SecurityFailure`].
///
/// This is deliberately not a [`SecurityProfile`]. Turning advice into a
/// profile needs something only the user can supply: an acknowledgement, or
/// acceptance of a certificate they have been shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileSuggestion {
    /// Legacy TLS would work. Needs the Legacy TLS acknowledgement.
    LegacyTls,
    /// Pinning the presented certificate would work. The user must see its
    /// details and the reason it failed before accepting (SEC-4).
    PinCertificate {
        /// The certificate that was presented.
        presented: Sha256Fingerprint,
        /// Why it failed the normal check.
        problem: CertificateProblem,
    },
    /// The server's certificate is no longer the pinned one. The connection
    /// stays stopped until the user reviews the new certificate and decides
    /// whether to pin it instead. This can be a routine renewal or an attack.
    ReviewChangedCertificate {
        /// The certificate that was presented now.
        presented: Sha256Fingerprint,
    },
    /// Only an unencrypted connection would work. Needs the Plaintext acknowledgement.
    Plaintext,
    /// Even Legacy TLS cannot reach this server (for example it only speaks
    /// SSLv3). The documented workaround is a local `stunnel` bridge and the
    /// Plaintext profile to `localhost` (SEC-3).
    LocalTlsBridge,
    /// No change of profile would help with this failure.
    NoProfileHelps,
}

impl ProfileSuggestion {
    /// True when acting on the suggestion would move the account to a weak
    /// profile and so needs the separate acknowledgement of SEC-5.
    #[must_use]
    pub fn needs_acknowledgement(&self) -> bool {
        matches!(self, Self::LegacyTls | Self::Plaintext | Self::LocalTlsBridge)
    }
}

/// Names the profile that would get past a connection failure (AC-3).
///
/// The result is a suggestion to show next to the error. This function never
/// changes a profile, and nothing else in the crate does so on its behalf.
///
/// A failure that cannot happen under the given profile (for example a
/// certificate failure on Plaintext) yields [`ProfileSuggestion::NoProfileHelps`].
#[must_use]
pub fn suggest_profile(current: &SecurityProfile, failure: &SecurityFailure) -> ProfileSuggestion {
    use ProfileSuggestion as S;
    use SecurityProfile as P;
    match (failure, current) {
        (_, P::Plaintext { .. }) => S::NoProfileHelps,
        (SecurityFailure::TlsVersionTooOld | SecurityFailure::NoSharedCipherSuite, P::LegacyTls { .. }) => {
            S::LocalTlsBridge
        }
        (SecurityFailure::TlsVersionTooOld | SecurityFailure::NoSharedCipherSuite, _) => S::LegacyTls,
        (SecurityFailure::PinnedCertificateChanged { presented }, _) => {
            S::ReviewChangedCertificate { presented: *presented }
        }
        (SecurityFailure::CertificateInvalid { problem, presented }, _) => match current.certificate_check() {
            // A pinned profile does not run the trust store check, so the TLS
            // layer should report a changed pin instead. If it reports this
            // anyway, the safe reading is still "the certificate is not the
            // one you accepted".
            Some(CertificateCheck::Pinned(_)) => S::ReviewChangedCertificate { presented: *presented },
            _ => S::PinCertificate {
                presented: *presented,
                problem: *problem,
            },
        },
        (SecurityFailure::TlsNotOffered, _) => S::Plaintext,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(byte: u8) -> Sha256Fingerprint {
        Sha256Fingerprint::from_bytes([byte; 32])
    }

    fn legacy_ack() -> LegacyTlsAcknowledgement {
        LegacyTlsAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH)
    }

    fn plaintext() -> SecurityProfile {
        SecurityProfile::Plaintext {
            acknowledgement: PlaintextAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
        }
    }

    fn legacy(certificate: CertificateCheck) -> SecurityProfile {
        SecurityProfile::LegacyTls {
            wrapping: TlsWrapping::StartTls,
            certificate,
            acknowledgement: legacy_ack(),
        }
    }

    #[test]
    fn default_is_strict_implicit_tls_on_993() {
        let profile = SecurityProfile::default();
        assert_eq!(
            profile,
            SecurityProfile::Strict {
                wrapping: TlsWrapping::Implicit
            }
        );
        assert_eq!(profile.kind(), SecurityProfileKind::Strict);
        assert_eq!(profile.transport(), Transport::ImplicitTls);
        assert_eq!(profile.default_port(), 993);
        assert_eq!(profile.certificate_check(), Some(CertificateCheck::TrustStore));
        assert!(!profile.is_weak());
        assert!(profile.permits_oauth());
    }

    #[test]
    fn default_ports_follow_the_transport() {
        assert_eq!(TlsWrapping::Implicit.default_port(), 993);
        assert_eq!(TlsWrapping::StartTls.default_port(), 143);
        assert_eq!(
            SecurityProfile::Strict {
                wrapping: TlsWrapping::StartTls
            }
            .default_port(),
            143
        );
        assert_eq!(plaintext().default_port(), 143);
        assert_eq!(TlsWrapping::default_for_port(143), TlsWrapping::StartTls);
        assert_eq!(TlsWrapping::default_for_port(993), TlsWrapping::Implicit);
        assert_eq!(TlsWrapping::default_for_port(10993), TlsWrapping::Implicit);
    }

    #[test]
    fn kinds_transport_and_weakness_for_every_profile() {
        let pinned = SecurityProfile::Pinned {
            wrapping: TlsWrapping::StartTls,
            fingerprint: fp(1),
        };
        assert_eq!(pinned.kind(), SecurityProfileKind::Pinned);
        assert_eq!(pinned.transport(), Transport::StartTls);
        assert_eq!(pinned.certificate_check(), Some(CertificateCheck::Pinned(fp(1))));
        assert_eq!(pinned.exposure(), None);

        let legacy_trust = legacy(CertificateCheck::TrustStore);
        assert_eq!(legacy_trust.kind(), SecurityProfileKind::LegacyTls);
        assert_eq!(legacy_trust.exposure(), Some(Exposure::ObsoleteEncryption));
        assert!(legacy_trust.is_weak());

        let legacy_pinned = legacy(CertificateCheck::Pinned(fp(2)));
        assert_eq!(legacy_pinned.kind(), SecurityProfileKind::LegacyTlsPinned);
        assert_eq!(legacy_pinned.certificate_check(), Some(CertificateCheck::Pinned(fp(2))));

        let plain = plaintext();
        assert_eq!(plain.kind(), SecurityProfileKind::Plaintext);
        assert_eq!(plain.transport(), Transport::Plaintext);
        assert_eq!(plain.certificate_check(), None);
        assert_eq!(plain.exposure(), Some(Exposure::NoEncryption));
        assert!(plain.is_weak());
    }

    #[test]
    fn only_strict_permits_oauth() {
        assert!(
            SecurityProfile::Strict {
                wrapping: TlsWrapping::StartTls
            }
            .permits_oauth()
        );
        assert!(
            !SecurityProfile::Pinned {
                wrapping: TlsWrapping::Implicit,
                fingerprint: fp(1)
            }
            .permits_oauth()
        );
        assert!(!legacy(CertificateCheck::TrustStore).permits_oauth());
        assert!(!plaintext().permits_oauth());
    }

    #[test]
    fn acknowledgements_remember_when_they_were_given() {
        let at = Timestamp::from_unix_seconds(1_700_000_000).unwrap();
        assert_eq!(LegacyTlsAcknowledgement::given_by_user(at).acknowledged_at(), at);
        assert_eq!(PlaintextAcknowledgement::given_by_user(at).acknowledged_at(), at);
    }

    #[test]
    fn exposure_statements_say_what_is_at_risk() {
        assert!(Exposure::NoEncryption.statement().contains("not encrypted"));
        assert!(Exposure::NoEncryption.statement().contains("password"));
        assert!(Exposure::ObsoleteEncryption.statement().contains("TLS 1.0"));
    }

    #[test]
    fn pinning_keeps_tls_versions_and_refuses_plaintext() {
        let strict = SecurityProfile::Strict {
            wrapping: TlsWrapping::StartTls,
        };
        assert_eq!(
            strict.with_pinned_certificate(fp(7)).unwrap(),
            SecurityProfile::Pinned {
                wrapping: TlsWrapping::StartTls,
                fingerprint: fp(7)
            }
        );
        let repinned = SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: fp(7),
        }
        .with_pinned_certificate(fp(8))
        .unwrap();
        assert_eq!(repinned.certificate_check(), Some(CertificateCheck::Pinned(fp(8))));
        let legacy_pinned = legacy(CertificateCheck::TrustStore)
            .with_pinned_certificate(fp(9))
            .unwrap();
        assert_eq!(legacy_pinned, legacy(CertificateCheck::Pinned(fp(9))));
        assert_eq!(
            plaintext().with_pinned_certificate(fp(1)),
            Err(ProfileError::NothingToPin)
        );
    }

    #[test]
    fn fingerprints_parse_the_ways_people_paste_them() {
        let hex = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let parsed = Sha256Fingerprint::parse(hex).unwrap();
        assert_eq!(parsed.to_hex(), hex);
        let display = parsed.to_string();
        assert!(display.starts_with("00:11:22:33"));
        assert!(display.ends_with("EE:FF"));
        assert_eq!(display.len(), 95);
        assert_eq!(Sha256Fingerprint::parse(&display).unwrap(), parsed);
        assert_eq!(
            Sha256Fingerprint::parse(&format!("  {}  ", hex.to_uppercase())).unwrap(),
            parsed
        );
        assert_eq!(Sha256Fingerprint::from_bytes(*parsed.as_bytes()), parsed);
        assert_eq!(format!("{parsed:?}"), format!("Sha256Fingerprint({hex})"));
        for bad in ["", "00:11", &hex[2..], &format!("{hex}00"), &"zz".repeat(32)] {
            assert!(
                matches!(Sha256Fingerprint::parse(bad), Err(ProfileError::InvalidFingerprint(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn fingerprint_of_der_is_its_sha256() {
        let fingerprint = Sha256Fingerprint::of_certificate_der(b"");
        assert_eq!(
            fingerprint.to_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn kind_identifiers_round_trip() {
        for kind in SecurityProfileKind::ALL {
            assert_eq!(SecurityProfileKind::parse(kind.as_str()).unwrap(), kind);
            assert!(!kind.to_string().is_empty());
        }
        assert_eq!(SecurityProfileKind::LegacyTlsPinned.as_str(), "legacy_tls_pinned");
        assert_eq!(SecurityProfileKind::Pinned.to_string(), "Pinned certificate");
        assert!(matches!(
            SecurityProfileKind::parse("Strict"),
            Err(ProfileError::UnknownKind(_))
        ));
        let weak: Vec<bool> = SecurityProfileKind::ALL.iter().map(|k| k.is_weak()).collect();
        assert_eq!(weak, [false, false, true, true, true]);
    }

    #[test]
    fn old_tls_suggests_legacy_then_a_bridge() {
        let strict = SecurityProfile::default();
        let pinned = SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: fp(1),
        };
        for failure in [SecurityFailure::TlsVersionTooOld, SecurityFailure::NoSharedCipherSuite] {
            assert_eq!(suggest_profile(&strict, &failure), ProfileSuggestion::LegacyTls);
            assert_eq!(suggest_profile(&pinned, &failure), ProfileSuggestion::LegacyTls);
            assert_eq!(
                suggest_profile(&legacy(CertificateCheck::TrustStore), &failure),
                ProfileSuggestion::LocalTlsBridge
            );
        }
    }

    #[test]
    fn a_bad_certificate_suggests_pinning_that_exact_certificate() {
        let failure = SecurityFailure::CertificateInvalid {
            problem: CertificateProblem::Expired,
            presented: fp(5),
        };
        let expected = ProfileSuggestion::PinCertificate {
            presented: fp(5),
            problem: CertificateProblem::Expired,
        };
        assert_eq!(suggest_profile(&SecurityProfile::default(), &failure), expected);
        assert_eq!(
            suggest_profile(&legacy(CertificateCheck::TrustStore), &failure),
            expected
        );
        assert!(!expected.needs_acknowledgement());
    }

    #[test]
    fn a_changed_pinned_certificate_is_only_ever_reviewed() {
        let pinned = SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: fp(1),
        };
        let review = ProfileSuggestion::ReviewChangedCertificate { presented: fp(2) };
        let changed = SecurityFailure::PinnedCertificateChanged { presented: fp(2) };
        assert_eq!(suggest_profile(&pinned, &changed), review);
        assert_eq!(
            suggest_profile(&legacy(CertificateCheck::Pinned(fp(1))), &changed),
            review
        );
        let invalid = SecurityFailure::CertificateInvalid {
            problem: CertificateProblem::SelfSigned,
            presented: fp(2),
        };
        assert_eq!(suggest_profile(&pinned, &invalid), review);
        assert!(!review.needs_acknowledgement());
    }

    #[test]
    fn no_tls_suggests_plaintext_and_plaintext_has_nowhere_to_go() {
        assert_eq!(
            suggest_profile(&SecurityProfile::default(), &SecurityFailure::TlsNotOffered),
            ProfileSuggestion::Plaintext
        );
        assert_eq!(
            suggest_profile(&legacy(CertificateCheck::TrustStore), &SecurityFailure::TlsNotOffered),
            ProfileSuggestion::Plaintext
        );
        for failure in [
            SecurityFailure::TlsNotOffered,
            SecurityFailure::TlsVersionTooOld,
            SecurityFailure::PinnedCertificateChanged { presented: fp(3) },
        ] {
            assert_eq!(
                suggest_profile(&plaintext(), &failure),
                ProfileSuggestion::NoProfileHelps
            );
        }
        assert!(ProfileSuggestion::Plaintext.needs_acknowledgement());
        assert!(ProfileSuggestion::LegacyTls.needs_acknowledgement());
        assert!(ProfileSuggestion::LocalTlsBridge.needs_acknowledgement());
        assert!(!ProfileSuggestion::NoProfileHelps.needs_acknowledgement());
    }
}
