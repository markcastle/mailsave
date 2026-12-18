//! The account's connection security profile (spec section 5).
//!
//! The four named profiles in the spec are combinations of two independent
//! choices: which TLS stack (modern or legacy) and what to trust (the OS
//! store or one pinned certificate). Modelling them as two fields keeps
//! "Pinned certificate on a Legacy TLS server" expressible without a fifth
//! variant, and makes illegal states (Plaintext with a pin) unrepresentable.

use std::fmt;
use std::str::FromStr;

/// SHA-256 of a certificate's DER encoding. The value stored against an
/// account when the user accepts a certificate (SEC-4).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    /// Fingerprint of a DER-encoded certificate.
    pub fn of_der(der: &[u8]) -> Self {
        use sha2::{Digest, Sha256};
        Self(Sha256::digest(der).into())
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(":")?;
            }
            write!(f, "{b:02X}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

/// Error parsing a fingerprint the user or a config file supplied.
#[derive(Debug, thiserror::Error)]
#[error("a SHA-256 fingerprint is 64 hexadecimal digits (colons allowed)")]
pub struct BadFingerprint;

impl FromStr for Fingerprint {
    type Err = BadFingerprint;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex: String = s.chars().filter(|c| *c != ':' && !c.is_whitespace()).collect();
        if hex.len() != 64 {
            return Err(BadFingerprint);
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte =
                u8::from_str_radix(hex.get(i * 2..i * 2 + 2).ok_or(BadFingerprint)?, 16).map_err(|_| BadFingerprint)?;
        }
        Ok(Self(out))
    }
}

/// Which TLS implementation and protocol range to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// TLS 1.2 or 1.3 through rustls.
    Modern,
    /// TLS 1.0 and up, obsolete suites, small DH groups, legacy renegotiation,
    /// through the vendored OpenSSL backend.
    Legacy,
}

/// What the certificate is checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Chain and host name against the operating system's trust store.
    System,
    /// Exactly this leaf certificate, nothing else. Handshake signatures are
    /// still verified against its key, so this is not "accept anything".
    Pinned(Fingerprint),
}

/// The per-account choice (SEC-1). Never changed by the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityProfile {
    /// Encrypted connection.
    Tls {
        /// TLS stack.
        transport: Transport,
        /// Certificate policy.
        trust: Trust,
    },
    /// No encryption at all. Password and mail cross the network readable.
    Plaintext,
}

impl SecurityProfile {
    /// The default profile.
    pub const STRICT: Self = Self::Tls {
        transport: Transport::Modern,
        trust: Trust::System,
    };

    /// The label the UI and job reports show (SEC-5).
    pub fn label(&self) -> &'static str {
        match self {
            Self::Tls {
                transport: Transport::Modern,
                trust: Trust::System,
            } => "Strict",
            Self::Tls {
                transport: Transport::Modern,
                trust: Trust::Pinned(_),
            } => "Pinned certificate",
            Self::Tls {
                transport: Transport::Legacy,
                trust: Trust::System,
            } => "Legacy TLS",
            Self::Tls {
                transport: Transport::Legacy,
                trust: Trust::Pinned(_),
            } => "Legacy TLS + pinned certificate",
            Self::Plaintext => "Plaintext",
        }
    }
}

/// How TLS is started on the connection. Part of the account's endpoint,
/// not of the profile, because both are valid with any TLS profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrapping {
    /// TLS from the first byte (port 993).
    Implicit,
    /// Plain greeting, then `STARTTLS`, which is required (SEC-9).
    StartTls,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_round_trips_with_or_without_colons() {
        let fp = Fingerprint::of_der(b"x");
        let shown = fp.to_string();
        assert_eq!(shown.parse::<Fingerprint>().unwrap(), fp);
        assert_eq!(shown.replace(':', "").parse::<Fingerprint>().unwrap(), fp);
        assert!("abcd".parse::<Fingerprint>().is_err());
    }
}
