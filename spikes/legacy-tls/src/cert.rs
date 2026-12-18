//! What we can tell a person about a server certificate (SEC-4).
//!
//! Classification is done here, from the certificate itself, rather than
//! from the verifier's error code. Reason: the OS verifiers report causes
//! inconsistently. `rustls-platform-verifier` 0.7.1 on macOS maps only host
//! name, chain, EKU and revocation errors to typed variants; an expired
//! certificate comes back as an opaque string. Looking at the leaf ourselves
//! gives the same answer on every platform and with both TLS backends.

use crate::profile::Fingerprint;
use x509_parser::prelude::*;

/// Facts about a leaf certificate, ready to show in the UI.
#[derive(Clone, Debug)]
pub struct CertSummary {
    /// Subject distinguished name.
    pub subject: String,
    /// Issuer distinguished name.
    pub issuer: String,
    /// Start of validity, RFC 2822.
    pub not_before: String,
    /// End of validity, RFC 2822.
    pub not_after: String,
    /// Unix seconds, for comparisons.
    pub not_before_unix: i64,
    /// Unix seconds, for comparisons.
    pub not_after_unix: i64,
    /// DNS names and IP addresses in subjectAltName.
    pub names: Vec<String>,
    /// Signature algorithm short name, for example `sha1WithRSAEncryption`.
    pub signature_algorithm: String,
    /// Public key size in bits, when known.
    pub key_bits: Option<usize>,
    /// Issuer equals subject and the certificate's signature verifies with
    /// its own key.
    pub self_signed: bool,
    /// SHA-256 of the DER bytes.
    pub fingerprint: Fingerprint,
}

/// One thing wrong with a certificate, as the UI would phrase it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertProblem {
    /// Past its end date.
    Expired,
    /// Before its start date.
    NotYetValid,
    /// Signed by itself, so no CA vouches for it.
    SelfSigned,
    /// The host name we connected to is not in the certificate.
    WrongHostName,
    /// Signed by a CA the operating system does not trust (or the server did
    /// not send the intermediate).
    UnknownIssuer,
    /// Uses SHA-1 or MD5 signatures or a key under 2048 bits, which modern
    /// verifiers refuse even when everything else is right.
    ObsoleteAlgorithm,
    /// The verifier refused for a reason not listed above.
    Other,
}

/// Error parsing a certificate the server sent.
#[derive(Debug, thiserror::Error)]
#[error("the server sent a certificate that could not be read")]
pub struct CertParseError;

impl CertSummary {
    /// Read a DER-encoded certificate.
    ///
    /// # Errors
    /// [`CertParseError`] when the bytes are not an X.509 certificate.
    pub fn from_der(der: &[u8]) -> Result<Self, CertParseError> {
        let (_, cert) = X509Certificate::from_der(der).map_err(|_| CertParseError)?;
        let validity = cert.validity();
        let names = cert
            .subject_alternative_name()
            .ok()
            .flatten()
            .map(|san| {
                san.value
                    .general_names
                    .iter()
                    .filter_map(|n| match n {
                        GeneralName::DNSName(d) => Some((*d).to_string()),
                        GeneralName::IPAddress(ip) => match ip.len() {
                            4 => Some(format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])),
                            _ => Some(format!("{ip:02x?}")),
                        },
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let signature_algorithm = x509_parser::objects::oid2sn(
            &cert.signature_algorithm.algorithm,
            x509_parser::objects::oid_registry(),
        )
        .map(str::to_string)
        .unwrap_or_else(|_| cert.signature_algorithm.algorithm.to_id_string());
        let key_bits = cert.public_key().parsed().ok().map(|k| k.key_size());
        let self_signed = cert.subject() == cert.issuer() && cert.verify_signature(None).is_ok();
        Ok(Self {
            subject: cert.subject().to_string(),
            issuer: cert.issuer().to_string(),
            not_before: validity.not_before.to_rfc2822().unwrap_or_default(),
            not_after: validity.not_after.to_rfc2822().unwrap_or_default(),
            not_before_unix: validity.not_before.timestamp(),
            not_after_unix: validity.not_after.timestamp(),
            names,
            signature_algorithm,
            key_bits,
            self_signed,
            fingerprint: Fingerprint::of_der(der),
        })
    }

    /// Problems visible from the certificate alone. Chain trust cannot be
    /// judged here; the caller adds [`CertProblem::UnknownIssuer`] when the
    /// verifier said so and nothing more specific explains it.
    pub fn visible_problems(&self, host: &str, now_unix: i64) -> Vec<CertProblem> {
        let mut out = Vec::new();
        if now_unix > self.not_after_unix {
            out.push(CertProblem::Expired);
        }
        if now_unix < self.not_before_unix {
            out.push(CertProblem::NotYetValid);
        }
        if self.self_signed {
            out.push(CertProblem::SelfSigned);
        }
        if !self.matches_host(host) {
            out.push(CertProblem::WrongHostName);
        }
        let sig = self.signature_algorithm.to_ascii_lowercase();
        if sig.contains("sha1") || sig.contains("md5") || self.key_bits.is_some_and(|b| b < 2048) {
            out.push(CertProblem::ObsoleteAlgorithm);
        }
        out
    }

    /// Simple RFC 6125 style match: exact, or one leading `*.` label.
    fn matches_host(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.names.iter().any(|n| {
            let n = n.to_ascii_lowercase();
            n == host
                || n.strip_prefix("*.")
                    .is_some_and(|rest| host.split_once('.').is_some_and(|(_, tail)| tail == rest))
        })
    }
}
