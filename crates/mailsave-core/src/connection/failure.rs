//! Why a connection attempt stopped, in terms a person can act on.
//!
//! A [`ConnectionFailure`] answers the three questions of specification
//! AC-3: at which phase did it stop ([`ConnectionFailure::phase`]), what
//! happened ([`ConnectionFailure::cause`], whose `Display` is the plain
//! sentence), and what can be done about it
//! ([`ConnectionFailure::remedy`]).
//!
//! When the cause is the connection's security, the failure also carries a
//! [`ProfileSuggestion`]: the security profile that would get past it. That
//! is advice to show. Nothing in this crate reads it to try again (SEC-1).

use std::fmt;
use std::io;

use crate::accounts::{AccountServiceError, ConnectionPhase};
use crate::imap::ImapError;
use crate::security::{ProfileSuggestion, SecurityProfile};
use crate::tls::{CertSummary, Negotiated, TlsError, TlsFailureKind};

/// What stopped a connection attempt.
///
/// `Display` says what happened, as one sentence fragment without a final
/// full stop. No variant holds a password or token.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionCause {
    /// The name lookup failed: the name does not exist, or no DNS server
    /// could be asked.
    #[error("the server name \"{host}\" could not be found ({detail})")]
    HostNotFound {
        /// The host that was looked up.
        host: String,
        /// The resolver's own words.
        detail: String,
    },
    /// The name exists but has no address.
    #[error("the server name \"{host}\" has no address")]
    NoAddress {
        /// The host that was looked up.
        host: String,
    },
    /// The name lookup did not finish in time.
    #[error("looking up the server name \"{host}\" took longer than {seconds} seconds")]
    LookupTimedOut {
        /// The host that was looked up.
        host: String,
        /// The limit that was exceeded.
        seconds: u64,
    },
    /// Nothing is listening on the port.
    #[error("{address} refused the connection: nothing is accepting connections on that port")]
    Refused {
        /// The host and port.
        address: String,
    },
    /// No answer arrived in time (specification RL-5).
    #[error("{address} did not answer within {seconds} seconds")]
    ConnectTimedOut {
        /// The host and port.
        address: String,
        /// The limit that was exceeded.
        seconds: u64,
    },
    /// The connection could not be opened for another reason.
    #[error("the connection to {address} could not be opened ({detail})")]
    ConnectFailed {
        /// The host and port.
        address: String,
        /// The operating system's words.
        detail: String,
    },
    /// The connection could not be secured as the account's profile asks.
    #[error("{0}")]
    Tls(#[source] TlsError),
    /// Securing the connection did not finish in time.
    #[error("the server did not finish securing the connection within {seconds} seconds")]
    TlsTimedOut {
        /// The limit that was exceeded.
        seconds: u64,
    },
    /// The IMAP conversation failed.
    #[error("{0}")]
    Imap(#[source] ImapError),
    /// The account's password is not available.
    #[error("{0}")]
    Secret(#[source] AccountServiceError),
    /// The account signs in with Microsoft, which this version cannot do yet.
    #[error(
        "this account signs in with Microsoft, and this version of MailSave cannot do that yet; \
         it arrives in a later version"
    )]
    MicrosoftSignInNotAvailable,
    /// A command that could change the mailbox was recorded on a session
    /// that must only read (specification IM-11). This is a bug in MailSave.
    #[error(
        "MailSave recorded a command that could change the mailbox on a read-only session ({}); \
         this is a bug in MailSave, please report it",
        commands.join(", ")
    )]
    SourceRuleBroken {
        /// The offending commands, by name.
        commands: Vec<String>,
    },
    /// The person stopped the work.
    #[error("stopped at your request")]
    Cancelled,
}

impl ConnectionCause {
    /// A stable identifier for this cause, for JSON output and tests.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::HostNotFound { .. } => "host_not_found",
            Self::NoAddress { .. } => "no_address",
            Self::LookupTimedOut { .. } => "lookup_timed_out",
            Self::Refused { .. } => "connection_refused",
            Self::ConnectTimedOut { .. } => "connect_timed_out",
            Self::ConnectFailed { .. } => "connect_failed",
            Self::Tls(error) => tls_code(error.kind()),
            Self::TlsTimedOut { .. } => "tls_timed_out",
            Self::Imap(error) => imap_code(error),
            Self::Secret(_) => "secret_unavailable",
            Self::MicrosoftSignInNotAvailable => "microsoft_sign_in_not_available",
            Self::SourceRuleBroken { .. } => "source_rule_broken",
            Self::Cancelled => "cancelled",
        }
    }
}

fn tls_code(kind: &TlsFailureKind) -> &'static str {
    match kind {
        TlsFailureKind::ProtocolTooOld => "tls_version_too_old",
        TlsFailureKind::NoSharedCipher => "tls_no_shared_cipher",
        TlsFailureKind::WeakKeyExchange => "tls_weak_key_exchange",
        TlsFailureKind::InsecureRenegotiation => "tls_insecure_renegotiation",
        TlsFailureKind::CertificateRejected { .. } => "certificate_rejected",
        TlsFailureKind::PinMismatch { .. } => "certificate_changed",
        TlsFailureKind::BadSignature => "certificate_key_mismatch",
        TlsFailureKind::NotTls => "not_tls",
        TlsFailureKind::StartTlsNotOffered => "starttls_not_offered",
        TlsFailureKind::StartTlsRefused => "starttls_refused",
        TlsFailureKind::StartTlsInjection => "starttls_injection",
        TlsFailureKind::PreauthGreeting => "starttls_preauth",
        TlsFailureKind::UnexpectedServerResponse => "not_imap",
        TlsFailureKind::LegacyBackendMissing => "legacy_tls_not_built",
        TlsFailureKind::InvalidHostName => "tls_invalid_host_name",
        TlsFailureKind::TrustStoreUnavailable => "trust_store_unavailable",
        TlsFailureKind::Setup => "tls_setup",
        TlsFailureKind::Io(_) => "tls_network",
        TlsFailureKind::Other => "tls_failed",
    }
}

fn imap_code(error: &ImapError) -> &'static str {
    match error {
        ImapError::Io { .. } | ImapError::ConnectionClosed { .. } => "connection_lost",
        ImapError::ServerBye { .. } => "server_ended_session",
        ImapError::Timeout { .. } => "server_timed_out",
        ImapError::GreetingUnreadable { .. } => "not_imap",
        ImapError::ServerRefused { .. } => "server_refused",
        ImapError::LoginDisabled => "login_disabled",
        ImapError::NoUsableMechanism { .. } => "no_sign_in_method",
        ImapError::AuthenticationFailed { .. } => "authentication_failed",
        ImapError::InvalidParameter { .. } => "invalid_parameter",
        ImapError::FolderUnavailable { .. } => "folder_unavailable",
        ImapError::CommandRefused { .. } => "command_refused",
        ImapError::Protocol { .. } => "protocol",
        ImapError::SessionUnusable
        | ImapError::NotAuthenticated
        | ImapError::NoFolderExamined
        | ImapError::ForbiddenOnSource { .. }
        | ImapError::ForbiddenOnDestination { .. }
        | ImapError::MessageUnavailable { .. }
        | ImapError::MessageRefused { .. }
        | ImapError::MessageTooLarge { .. } => "imap_failed",
    }
}

/// A stable identifier for a profile suggestion, or `None` when no change
/// of profile would help.
#[must_use]
pub fn suggestion_code(suggestion: &ProfileSuggestion) -> Option<&'static str> {
    match suggestion {
        ProfileSuggestion::LegacyTls => Some("legacy_tls"),
        ProfileSuggestion::PinCertificate { .. } => Some("pin_certificate"),
        ProfileSuggestion::ReviewChangedCertificate { .. } => Some("review_changed_certificate"),
        ProfileSuggestion::Plaintext => Some("plaintext"),
        ProfileSuggestion::LocalTlsBridge => Some("local_tls_bridge"),
        ProfileSuggestion::NoProfileHelps => None,
    }
}

/// What a profile suggestion means for the person, or `None` when no change
/// of profile would help. Every text says that the choice is theirs.
#[must_use]
pub fn suggestion_text(suggestion: &ProfileSuggestion) -> Option<&'static str> {
    match suggestion {
        ProfileSuggestion::LegacyTls => Some(
            "The Legacy TLS security profile can connect to this server. It allows old encryption that is known \
             to be breakable, so it is your decision: MailSave never switches to it by itself.",
        ),
        ProfileSuggestion::PinCertificate { .. } => Some(
            "If you recognise this certificate and trust it, you can pin it: MailSave will then accept exactly \
             this certificate for this account and stop if the server ever presents another one.",
        ),
        ProfileSuggestion::ReviewChangedCertificate { .. } => Some(
            "The certificate is not the one pinned for this account. Ask the provider whether it was renewed. \
             Pin the new certificate only if you are sure; until then MailSave will not connect.",
        ),
        ProfileSuggestion::Plaintext => Some(
            "Only the Plaintext security profile can connect to this server. It sends your password and all \
             mail unencrypted, so it is your decision: MailSave never switches to it by itself.",
        ),
        ProfileSuggestion::LocalTlsBridge => Some(
            "Even Legacy TLS cannot talk to this server. A local stunnel bridge together with the Plaintext \
             profile to localhost is the documented workaround.",
        ),
        ProfileSuggestion::NoProfileHelps => None,
    }
}

/// A connection attempt that stopped.
///
/// The value is one pointer wide, so results that carry it stay small.
#[derive(Debug)]
pub struct ConnectionFailure(Box<Parts>);

#[derive(Debug)]
struct Parts {
    phase: ConnectionPhase,
    cause: ConnectionCause,
    suggestion: ProfileSuggestion,
    negotiated: Option<Negotiated>,
}

impl ConnectionFailure {
    /// A failure at `phase` that no change of security profile would fix.
    pub(crate) fn new(phase: ConnectionPhase, cause: ConnectionCause) -> Self {
        Self(Box::new(Parts {
            phase,
            cause,
            suggestion: ProfileSuggestion::NoProfileHelps,
            negotiated: None,
        }))
    }

    /// A failure to secure the connection, with the profile that would get
    /// past it worked out from the account's current one.
    pub(crate) fn tls(error: TlsError, current: &SecurityProfile) -> Self {
        let suggestion = error.suggestion(current);
        let mut failure = Self::new(ConnectionPhase::Tls, ConnectionCause::Tls(error));
        failure.0.suggestion = suggestion;
        failure
    }

    /// A failure of the IMAP conversation at `phase`.
    pub(crate) fn imap(phase: ConnectionPhase, error: ImapError) -> Self {
        Self::new(phase, ConnectionCause::Imap(error))
    }

    /// Records what the connection had negotiated before it failed.
    pub(crate) fn after(mut self, negotiated: &Negotiated) -> Self {
        self.0.negotiated = Some(negotiated.clone());
        self
    }

    /// The phase that failed. Every earlier phase passed.
    #[must_use]
    pub fn phase(&self) -> ConnectionPhase {
        self.0.phase
    }

    /// What happened.
    #[must_use]
    pub fn cause(&self) -> &ConnectionCause {
        &self.0.cause
    }

    /// The security profile that would get past this failure, as advice
    /// only. [`ProfileSuggestion::NoProfileHelps`] for failures that are
    /// not about transport security.
    #[must_use]
    pub fn suggestion(&self) -> ProfileSuggestion {
        self.0.suggestion
    }

    /// The certificate the server presented, when the failure is about it
    /// (or happened with one in hand). Show it before offering to pin
    /// (SEC-4).
    #[must_use]
    pub fn certificate(&self) -> Option<&CertSummary> {
        match &self.0.cause {
            ConnectionCause::Tls(error) => error.peer(),
            _ => None,
        }
    }

    /// The security that had been negotiated when a later phase failed, or
    /// `None` if the connection never got that far.
    #[must_use]
    pub fn negotiated(&self) -> Option<&Negotiated> {
        self.0.negotiated.as_ref()
    }

    /// What the person can do next, as one or two sentences.
    #[must_use]
    pub fn remedy(&self) -> String {
        if let Some(text) = suggestion_text(&self.0.suggestion) {
            return text.to_owned();
        }
        match &self.0.cause {
            ConnectionCause::HostNotFound { .. } | ConnectionCause::NoAddress { .. } => {
                "Check the spelling of the server name and that this computer is online."
            }
            ConnectionCause::LookupTimedOut { .. } => {
                "Check that this computer is online and that its DNS settings work, then try again."
            }
            ConnectionCause::Refused { .. } => {
                "Check the port (993 is usual for IMAP with TLS, 143 with STARTTLS or without encryption) and \
                 that the server offers IMAP."
            }
            ConnectionCause::ConnectTimedOut { .. } => {
                "Check the server name and port, and whether a firewall blocks the connection, then try again."
            }
            ConnectionCause::ConnectFailed { .. } => "Check the network connection and try again.",
            ConnectionCause::Tls(error) => tls_remedy(error.kind()),
            ConnectionCause::TlsTimedOut { .. } => {
                "Check that the port matches the connection type (implicit TLS on 993, STARTTLS on 143), then \
                 try again."
            }
            ConnectionCause::Imap(error) => imap_remedy(error),
            ConnectionCause::Secret(_) => "Enter the password for this account, then try again.",
            ConnectionCause::MicrosoftSignInNotAvailable => {
                "Use an app password with a password account if the provider offers one, or wait for the \
                 version that adds Microsoft sign-in."
            }
            ConnectionCause::SourceRuleBroken { .. } => {
                "Stop using this version for this account and report the problem with this message."
            }
            ConnectionCause::Cancelled => "Run it again when you are ready.",
        }
        .to_owned()
    }
}

fn tls_remedy(kind: &TlsFailureKind) -> &'static str {
    match kind {
        TlsFailureKind::WeakKeyExchange => {
            "Ask the server's administrator to update it, or use a local stunnel bridge with the Plaintext \
             profile to localhost."
        }
        TlsFailureKind::BadSignature | TlsFailureKind::StartTlsInjection => {
            "Do not use this network for mail until you know why. Try again from a network you trust and tell \
             the server's administrator."
        }
        TlsFailureKind::PreauthGreeting | TlsFailureKind::StartTlsRefused => {
            "Use implicit TLS (usually port 993) for this account if the server offers it."
        }
        TlsFailureKind::UnexpectedServerResponse => "Check that the host and port are those of an IMAP server.",
        TlsFailureKind::LegacyBackendMissing => "Install a standard build of MailSave.",
        TlsFailureKind::InvalidHostName => "Enter the server's host name as the provider gives it.",
        TlsFailureKind::TrustStoreUnavailable => {
            "Check that the operating system's certificate authorities are installed (on Linux, the \
             ca-certificates package)."
        }
        TlsFailureKind::Io(_) => "Check the network connection and try again.",
        // The kinds below normally come with a profile suggestion, which is
        // returned before this function is reached.
        TlsFailureKind::ProtocolTooOld
        | TlsFailureKind::NoSharedCipher
        | TlsFailureKind::InsecureRenegotiation
        | TlsFailureKind::CertificateRejected { .. }
        | TlsFailureKind::PinMismatch { .. }
        | TlsFailureKind::NotTls
        | TlsFailureKind::StartTlsNotOffered
        | TlsFailureKind::Setup
        | TlsFailureKind::Other => {
            "Check the host, the port and the connection type. If it keeps failing, the server may need a \
             different security profile; MailSave never changes it by itself."
        }
    }
}

fn imap_remedy(error: &ImapError) -> &'static str {
    match error {
        ImapError::AuthenticationFailed { .. } => {
            "Check the user name and password. Some providers need an app password made for mail programs."
        }
        ImapError::LoginDisabled => {
            "Use an encrypted connection for this account: the server refuses passwords without one."
        }
        ImapError::NoUsableMechanism { .. } => {
            "Ask the provider which sign-in method its IMAP server accepts for mail programs."
        }
        ImapError::GreetingUnreadable { .. } => {
            "Check that the host and port are those of an IMAP server and that the connection type matches \
             the port."
        }
        ImapError::ServerRefused { .. } | ImapError::ServerBye { .. } => {
            "The server turned the connection away. Wait a little and try again; if it keeps happening, ask \
             the provider."
        }
        ImapError::Timeout { .. } | ImapError::Io { .. } | ImapError::ConnectionClosed { .. } => {
            "Check the network connection and try again."
        }
        _ => "Try again. If it keeps failing, the server's answer above is what to show the provider.",
    }
}

impl fmt::Display for ConnectionFailure {
    /// "Could not get past signing in: the mail server rejected ...".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Stopped while {}: {}", self.0.phase, self.0.cause)
    }
}

impl std::error::Error for ConnectionFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0.cause)
    }
}

/// Turns a failed TCP connection into its cause.
pub(crate) fn connect_cause(address: String, error: &io::Error) -> ConnectionCause {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => ConnectionCause::Refused { address },
        _ => ConnectionCause::ConnectFailed {
            address,
            detail: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{CertificateProblem, Sha256Fingerprint, TlsWrapping};

    fn strict() -> SecurityProfile {
        SecurityProfile::Strict {
            wrapping: TlsWrapping::Implicit,
        }
    }

    fn fp() -> Sha256Fingerprint {
        Sha256Fingerprint::from_bytes([7; 32])
    }

    #[test]
    fn a_tls_failure_carries_its_suggestion_and_the_remedy_explains_it() {
        let too_old = ConnectionFailure::tls(TlsError::new(TlsFailureKind::ProtocolTooOld, None, "alert"), &strict());
        assert_eq!(too_old.phase(), ConnectionPhase::Tls);
        assert_eq!(too_old.suggestion(), ProfileSuggestion::LegacyTls);
        assert_eq!(too_old.cause().code(), "tls_version_too_old");
        assert!(too_old.remedy().contains("Legacy TLS"));
        assert!(too_old.remedy().contains("never switches"));
        assert!(
            too_old
                .to_string()
                .starts_with("Stopped while securing the connection: ")
        );
        assert!(too_old.certificate().is_none());
        assert!(too_old.negotiated().is_none());
        assert!(std::error::Error::source(&too_old).is_some());

        let rejected = ConnectionFailure::tls(
            TlsError::new(
                TlsFailureKind::CertificateRejected {
                    problems: vec![CertificateProblem::SelfSigned],
                    presented: fp(),
                },
                None,
                "",
            ),
            &strict(),
        );
        assert!(matches!(
            rejected.suggestion(),
            ProfileSuggestion::PinCertificate { .. }
        ));
        assert!(rejected.remedy().contains("pin it"));
    }

    #[test]
    fn every_suggestion_has_a_code_and_a_text_except_none() {
        let all = [
            ProfileSuggestion::LegacyTls,
            ProfileSuggestion::PinCertificate {
                presented: fp(),
                problem: CertificateProblem::Expired,
            },
            ProfileSuggestion::ReviewChangedCertificate { presented: fp() },
            ProfileSuggestion::Plaintext,
            ProfileSuggestion::LocalTlsBridge,
        ];
        let codes: std::collections::BTreeSet<_> = all.iter().filter_map(suggestion_code).collect();
        assert_eq!(codes.len(), all.len());
        assert!(all.iter().all(|suggestion| suggestion_text(suggestion).is_some()));
        assert_eq!(suggestion_code(&ProfileSuggestion::NoProfileHelps), None);
        assert_eq!(suggestion_text(&ProfileSuggestion::NoProfileHelps), None);
    }

    #[test]
    fn every_tls_kind_has_a_code_and_a_remedy() {
        let kinds = [
            TlsFailureKind::ProtocolTooOld,
            TlsFailureKind::NoSharedCipher,
            TlsFailureKind::WeakKeyExchange,
            TlsFailureKind::InsecureRenegotiation,
            TlsFailureKind::CertificateRejected {
                problems: vec![CertificateProblem::Expired],
                presented: fp(),
            },
            TlsFailureKind::PinMismatch {
                expected: fp(),
                presented: fp(),
            },
            TlsFailureKind::BadSignature,
            TlsFailureKind::NotTls,
            TlsFailureKind::StartTlsNotOffered,
            TlsFailureKind::StartTlsRefused,
            TlsFailureKind::StartTlsInjection,
            TlsFailureKind::PreauthGreeting,
            TlsFailureKind::UnexpectedServerResponse,
            TlsFailureKind::LegacyBackendMissing,
            TlsFailureKind::InvalidHostName,
            TlsFailureKind::TrustStoreUnavailable,
            TlsFailureKind::Setup,
            TlsFailureKind::Io(io::ErrorKind::ConnectionReset),
            TlsFailureKind::Other,
        ];
        let mut codes = std::collections::BTreeSet::new();
        for kind in kinds {
            // Under Plaintext no profile is ever suggested, so the remedy
            // comes from the kind itself.
            let plain = SecurityProfile::Plaintext {
                acknowledgement: crate::security::PlaintextAcknowledgement::given_by_user(
                    crate::clock::Timestamp::UNIX_EPOCH,
                ),
            };
            let failure = ConnectionFailure::tls(TlsError::new(kind.clone(), None, ""), &plain);
            assert_eq!(failure.suggestion(), ProfileSuggestion::NoProfileHelps);
            assert!(!failure.remedy().is_empty(), "{kind:?}");
            assert!(codes.insert(failure.cause().code()), "{kind:?}");
        }
    }

    #[test]
    fn network_causes_read_as_sentences_with_a_next_step() {
        let refused = connect_cause(
            "mail.example.com:993".into(),
            &io::Error::from(io::ErrorKind::ConnectionRefused),
        );
        assert_eq!(refused.code(), "connection_refused");
        assert!(refused.to_string().contains("mail.example.com:993 refused"));
        let other = connect_cause("h:1".into(), &io::Error::other("network is down"));
        assert_eq!(other.code(), "connect_failed");
        assert!(other.to_string().contains("network is down"));

        let cases = [
            (
                ConnectionCause::HostNotFound {
                    host: "nope.example".into(),
                    detail: "no such host".into(),
                },
                "host_not_found",
                "spelling",
            ),
            (
                ConnectionCause::NoAddress { host: "h".into() },
                "no_address",
                "spelling",
            ),
            (
                ConnectionCause::LookupTimedOut {
                    host: "h".into(),
                    seconds: 15,
                },
                "lookup_timed_out",
                "DNS",
            ),
            (refused, "connection_refused", "993"),
            (
                ConnectionCause::ConnectTimedOut {
                    address: "h:993".into(),
                    seconds: 15,
                },
                "connect_timed_out",
                "firewall",
            ),
            (other, "connect_failed", "network"),
            (ConnectionCause::TlsTimedOut { seconds: 30 }, "tls_timed_out", "993"),
            (
                ConnectionCause::MicrosoftSignInNotAvailable,
                "microsoft_sign_in_not_available",
                "app password",
            ),
            (
                ConnectionCause::SourceRuleBroken {
                    commands: vec!["STORE".into()],
                },
                "source_rule_broken",
                "report",
            ),
            (ConnectionCause::Cancelled, "cancelled", "again"),
            (
                ConnectionCause::Secret(AccountServiceError::SecretMissing {
                    name: "Work".into(),
                    kind: "password",
                    session_only: false,
                }),
                "secret_unavailable",
                "Enter the password",
            ),
        ];
        for (cause, code, remedy) in cases {
            assert_eq!(cause.code(), code);
            assert!(!cause.to_string().is_empty());
            let failure = ConnectionFailure::new(ConnectionPhase::Tcp, cause);
            assert!(failure.remedy().contains(remedy), "{code}: {}", failure.remedy());
        }
        let broken = ConnectionCause::SourceRuleBroken {
            commands: vec!["STORE".into(), "EXPUNGE".into()],
        };
        assert!(broken.to_string().contains("STORE, EXPUNGE"));
    }

    #[test]
    fn imap_causes_have_codes_and_remedies() {
        use crate::ids::SourceUid;
        use crate::imap::{MessageProblem, TimeoutKind};
        let cases: Vec<(ImapError, &str, &str)> = vec![
            (
                ImapError::AuthenticationFailed {
                    mechanism: "PLAIN",
                    response: "no".into(),
                },
                "authentication_failed",
                "app password",
            ),
            (ImapError::LoginDisabled, "login_disabled", "encrypted"),
            (
                ImapError::NoUsableMechanism { offered: "X".into() },
                "no_sign_in_method",
                "provider",
            ),
            (
                ImapError::GreetingUnreadable { excerpt: "220".into() },
                "not_imap",
                "IMAP server",
            ),
            (
                ImapError::ServerRefused { text: "busy".into() },
                "server_refused",
                "Wait",
            ),
            (
                ImapError::ServerBye {
                    during: "LIST",
                    text: "bye".into(),
                },
                "server_ended_session",
                "Wait",
            ),
            (
                ImapError::Timeout {
                    during: "LIST",
                    seconds: 30,
                    kind: TimeoutKind::Total,
                },
                "server_timed_out",
                "network",
            ),
            (
                ImapError::ConnectionClosed { during: "LIST" },
                "connection_lost",
                "network",
            ),
            (
                ImapError::Io {
                    during: "LIST",
                    source: io::Error::other("x"),
                },
                "connection_lost",
                "network",
            ),
            (
                ImapError::CommandRefused {
                    verb: "LIST",
                    text: "no".into(),
                },
                "command_refused",
                "Try again",
            ),
            (
                ImapError::Protocol {
                    verb: "LIST",
                    detail: "x".into(),
                },
                "protocol",
                "Try again",
            ),
            (
                ImapError::FolderUnavailable {
                    folder: "A".into(),
                    text: "no".into(),
                },
                "folder_unavailable",
                "Try again",
            ),
            (
                ImapError::InvalidParameter {
                    what: "user name",
                    reason: "bad",
                },
                "invalid_parameter",
                "Try again",
            ),
            (ImapError::SessionUnusable, "imap_failed", "Try again"),
            (ImapError::NotAuthenticated, "imap_failed", "Try again"),
            (ImapError::NoFolderExamined, "imap_failed", "Try again"),
            (
                ImapError::ForbiddenOnSource { verb: "STORE" },
                "imap_failed",
                "Try again",
            ),
            (
                ImapError::MessageUnavailable {
                    uid: SourceUid::new(1).unwrap(),
                    problem: MessageProblem::BodyNil,
                },
                "imap_failed",
                "Try again",
            ),
            (
                ImapError::MessageRefused {
                    uid: SourceUid::new(1).unwrap(),
                    text: "no".into(),
                },
                "imap_failed",
                "Try again",
            ),
            (
                ImapError::MessageTooLarge {
                    uid: SourceUid::new(1).unwrap(),
                    limit_bytes: 1,
                },
                "imap_failed",
                "Try again",
            ),
        ];
        for (error, code, remedy) in cases {
            let failure = ConnectionFailure::imap(ConnectionPhase::Authentication, error);
            assert_eq!(failure.cause().code(), code);
            assert!(failure.remedy().contains(remedy), "{code}: {}", failure.remedy());
            assert_eq!(failure.suggestion(), ProfileSuggestion::NoProfileHelps);
        }
    }
}
