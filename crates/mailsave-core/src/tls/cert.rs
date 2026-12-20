//! What can be said about a server certificate, for people and for
//! classification (SEC-4).
//!
//! When a certificate fails its check, the person deciding whether to pin it
//! needs to see who it claims to be, who issued it, when it is valid, which
//! names it covers and its fingerprint. [`CertSummary`] is exactly that, and
//! nothing more: it never holds the certificate's raw bytes beyond the
//! fingerprint, and a certificate never contains private key material.
//!
//! # Why the reason comes from the certificate itself
//!
//! The operating system verifiers report causes inconsistently.
//! `rustls-platform-verifier` 0.7 on macOS returns an expired certificate as
//! an opaque error string, while on Windows and Linux it is typed (ADR 0002,
//! "Inferred from source"). So [`CertSummary::visible_problems`] reads the
//! dates, the issuer, the names and the algorithms from the certificate, and
//! the verifier's own error only adds what the certificate cannot show
//! (an issuer that is not trusted). That gives the same answer on every
//! platform and with both TLS backends.

use std::net::{Ipv4Addr, Ipv6Addr};

use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

use crate::clock::Timestamp;
use crate::security::{CertificateProblem, Sha256Fingerprint};

/// Earliest instant a [`Timestamp`] can hold, used to clamp odd certificate dates.
const EARLIEST: i64 = -62_135_596_800;
/// Latest instant a [`Timestamp`] can hold, used to clamp odd certificate dates.
const LATEST: i64 = 253_402_300_799;
/// Shortest RSA key that modern verifiers accept, in bits.
const MIN_RSA_BITS: usize = 2048;
/// Longest validity period Apple's verifier accepts for a server
/// certificate, in seconds (825 days).
const APPLE_MAX_VALIDITY_SECONDS: i64 = 825 * 24 * 60 * 60;
/// 1 July 2019 00:00 UTC: certificates issued from this day on fall under
/// Apple's 825-day rule.
const APPLE_VALIDITY_RULE_START: i64 = 1_561_939_200;

/// The certificate bytes the server sent could not be read as X.509.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the server sent a certificate that could not be read ({reason}); its SHA-256 fingerprint is {fingerprint}")]
pub struct CertParseError {
    /// The fingerprint of the bytes, which can still be compared with a pin.
    pub fingerprint: Sha256Fingerprint,
    /// What the parser said, for the diagnostic log.
    pub reason: String,
}

/// Facts about one leaf certificate, ready to show in the pinning dialog and
/// to record in a job report.
///
/// Invariant: every field was read from the same DER bytes, and
/// `fingerprint` is the SHA-256 of exactly those bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertSummary {
    /// Subject distinguished name, for example `CN=mail.example.com, O=Example`.
    pub subject: String,
    /// Issuer distinguished name.
    pub issuer: String,
    /// Start of validity. Dates outside years 0001 to 9999 are clamped.
    pub not_before: Timestamp,
    /// End of validity. Dates outside years 0001 to 9999 are clamped.
    pub not_after: Timestamp,
    /// DNS names and IP addresses from the subject alternative name
    /// extension, in the order the certificate lists them.
    pub names: Vec<String>,
    /// The algorithm the issuer signed this certificate with, for example
    /// `sha256WithRSAEncryption` or `ecdsa-with-SHA256`.
    pub signature_algorithm: String,
    /// The kind of public key: `RSA`, `EC`, or the algorithm's short name.
    pub key_algorithm: String,
    /// Public key size in bits, when the parser could tell.
    pub key_bits: Option<usize>,
    /// The certificate names itself as its own issuer, so no authority
    /// vouches for it.
    pub self_signed: bool,
    /// SHA-256 of the DER bytes: the value a pin stores.
    pub fingerprint: Sha256Fingerprint,
}

impl CertSummary {
    /// Reads a DER-encoded X.509 certificate.
    ///
    /// # Errors
    ///
    /// [`CertParseError`] when the bytes are not a certificate this parser
    /// understands. The error still carries the fingerprint.
    pub fn from_der(der: &[u8]) -> Result<Self, CertParseError> {
        let fingerprint = Sha256Fingerprint::of_certificate_der(der);
        let (_, cert) = X509Certificate::from_der(der).map_err(|error| CertParseError {
            fingerprint,
            reason: error.to_string(),
        })?;
        let validity = cert.validity();
        let registry = x509_parser::objects::oid_registry();
        let short_name = |oid: &x509_parser::der_parser::oid::Oid<'_>| {
            let dotted = oid.to_id_string();
            x509_parser::objects::oid2sn(oid, registry)
                .map(str::to_string)
                .ok()
                .or_else(|| legacy_algorithm_name(&dotted).map(str::to_string))
                .unwrap_or(dotted)
        };
        let key_algorithm = match short_name(&cert.public_key().algorithm.algorithm).as_str() {
            "rsaEncryption" => "RSA".to_string(),
            "id-ecPublicKey" => "EC".to_string(),
            other => other.to_string(),
        };
        let key_bits = cert
            .public_key()
            .parsed()
            .ok()
            .map(|key| key.key_size())
            .filter(|bits| *bits > 0);
        Ok(Self {
            subject: cert.subject().to_string(),
            issuer: cert.issuer().to_string(),
            not_before: clamp_time(validity.not_before.timestamp()),
            not_after: clamp_time(validity.not_after.timestamp()),
            names: subject_alternative_names(&cert),
            signature_algorithm: short_name(&cert.signature_algorithm.algorithm),
            key_algorithm,
            key_bits,
            self_signed: cert.subject() == cert.issuer(),
            fingerprint,
        })
    }

    /// The problems that can be seen from the certificate alone, judged for
    /// a connection to `host` at time `now`.
    ///
    /// Trust in the issuer cannot be judged here: the caller adds
    /// [`CertificateProblem::UnknownIssuer`] when the verifier says so and
    /// nothing here explains it. The order is fixed (dates, self-signature,
    /// name, algorithm, validity period) so reports are stable.
    ///
    /// [`CertificateProblem::ValidityTooLong`] is reported only on Apple
    /// systems, the only ones with that rule; see
    /// [`CertSummary::exceeds_apple_validity_limit`].
    #[must_use]
    pub fn visible_problems(&self, host: &str, now: Timestamp) -> Vec<CertificateProblem> {
        self.visible_problems_on(host, now, cfg!(any(target_os = "macos", target_os = "ios")))
    }

    /// [`CertSummary::visible_problems`] with the operating system's rule
    /// about validity periods passed in, so both answers can be tested on
    /// any machine.
    fn visible_problems_on(&self, host: &str, now: Timestamp, apple_rules: bool) -> Vec<CertificateProblem> {
        let mut problems = Vec::new();
        if now > self.not_after {
            problems.push(CertificateProblem::Expired);
        }
        if now < self.not_before {
            problems.push(CertificateProblem::NotYetValid);
        }
        if self.self_signed {
            problems.push(CertificateProblem::SelfSigned);
        }
        if !self.matches_host(host) {
            problems.push(CertificateProblem::HostNameMismatch);
        }
        if self.uses_obsolete_algorithm() {
            problems.push(CertificateProblem::ObsoleteAlgorithm);
        }
        if apple_rules && self.exceeds_apple_validity_limit() {
            problems.push(CertificateProblem::ValidityTooLong);
        }
        problems
    }

    /// Whether the certificate is valid for longer than macOS and iOS
    /// accept.
    ///
    /// Apple's rule ("Requirements for trusted certificates in iOS 13 and
    /// macOS 10.15"): a TLS server certificate issued on or after 1 July
    /// 2019 must be valid for 825 days or fewer. It applies even under a
    /// root the user added themselves, and the system verifier reports the
    /// refusal only as a generic failure. Reading the dates here turns
    /// that into a named problem, so the connection test can say what is
    /// wrong and suggest pinning.
    ///
    /// This is a heuristic on what the certificate shows: "issued" is taken
    /// to be the start of validity. Apple's stricter 398-day limit covers
    /// only certificates from the roots shipped with the system and is not
    /// checked here; such a certificate comes from a public authority that
    /// already follows it.
    #[must_use]
    pub fn exceeds_apple_validity_limit(&self) -> bool {
        self.not_before.unix_seconds() >= APPLE_VALIDITY_RULE_START
            && self.not_after.unix_seconds() - self.not_before.unix_seconds() > APPLE_MAX_VALIDITY_SECONDS
    }

    /// Whether one of the certificate's names covers `host`: an exact match,
    /// ignoring case and a trailing dot, or a wildcard `*.` that stands for
    /// exactly one leading label (RFC 6125 section 6.4.3). IP addresses
    /// match only an IP address entry.
    #[must_use]
    pub fn matches_host(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        self.names.iter().any(|name| {
            let name = name.to_ascii_lowercase();
            name == host
                || name.strip_prefix("*.").is_some_and(|rest| {
                    host.split_once('.')
                        .is_some_and(|(label, tail)| !label.is_empty() && tail == rest)
                })
        })
    }

    /// SHA-1 or MD5 signature, or an RSA key under 2048 bits.
    fn uses_obsolete_algorithm(&self) -> bool {
        let signature = self.signature_algorithm.to_ascii_lowercase();
        signature.contains("sha1")
            || signature.contains("md5")
            || (self.key_algorithm == "RSA" && self.key_bits.is_some_and(|bits| bits < MIN_RSA_BITS))
    }
}

/// Names for old signature algorithms the parser's registry does not know,
/// so that the dialog and [`CertSummary::visible_problems`] recognise them.
fn legacy_algorithm_name(dotted_oid: &str) -> Option<&'static str> {
    match dotted_oid {
        "1.2.840.10045.4.1" => Some("ecdsa-with-SHA1"),
        "1.2.840.113549.1.1.4" => Some("md5WithRSAEncryption"),
        "1.2.840.113549.1.1.5" => Some("sha1WithRSAEncryption"),
        "1.2.840.10040.4.3" => Some("dsa-with-sha1"),
        _ => None,
    }
}

/// DNS names and IP addresses from the subject alternative name extension.
fn subject_alternative_names(cert: &X509Certificate<'_>) -> Vec<String> {
    let Ok(Some(extension)) = cert.subject_alternative_name() else {
        return Vec::new();
    };
    extension
        .value
        .general_names
        .iter()
        .filter_map(|name| match name {
            GeneralName::DNSName(dns) => Some((*dns).to_string()),
            GeneralName::IPAddress(bytes) => ip_text(bytes),
            _ => None,
        })
        .collect()
}

/// The standard text form of a 4 or 16 byte IP address.
fn ip_text(bytes: &[u8]) -> Option<String> {
    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        return Some(Ipv4Addr::from(v4).to_string());
    }
    <[u8; 16]>::try_from(bytes)
        .ok()
        .map(|v6| Ipv6Addr::from(v6).to_string())
}

/// Seconds to a [`Timestamp`], clamped into the range it can hold. X.509
/// allows year 0000, which nothing real uses; clamping keeps the dialog
/// working instead of refusing to describe the certificate.
fn clamp_time(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds.clamp(EARLIEST, LATEST)).unwrap_or(Timestamp::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(names: &[&str]) -> CertSummary {
        CertSummary {
            subject: "CN=test".into(),
            issuer: "CN=ca".into(),
            not_before: Timestamp::from_unix_seconds(1_000).unwrap(),
            not_after: Timestamp::from_unix_seconds(2_000).unwrap(),
            names: names.iter().map(|n| (*n).to_string()).collect(),
            signature_algorithm: "ecdsa-with-SHA256".into(),
            key_algorithm: "EC".into(),
            key_bits: Some(256),
            self_signed: false,
            fingerprint: Sha256Fingerprint::from_bytes([0; 32]),
        }
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_unix_seconds(seconds).unwrap()
    }

    #[test]
    fn host_matching_follows_rfc_6125() {
        let cert = summary(&["mail.example.com", "*.example.org", "127.0.0.1", "::1"]);
        assert!(cert.matches_host("mail.example.com"));
        assert!(cert.matches_host("MAIL.Example.com."));
        assert!(cert.matches_host("imap.example.org"));
        assert!(!cert.matches_host("example.org"));
        assert!(!cert.matches_host("a.b.example.org"));
        assert!(!cert.matches_host(".example.org"));
        assert!(cert.matches_host("127.0.0.1"));
        assert!(cert.matches_host("[::1]"));
        assert!(!cert.matches_host("other.example.com"));
    }

    #[test]
    fn visible_problems_cover_dates_self_signature_names_and_algorithms() {
        let cert = summary(&["localhost"]);
        assert!(cert.visible_problems("localhost", at(1_500)).is_empty());
        assert_eq!(
            cert.visible_problems("localhost", at(2_001)),
            [CertificateProblem::Expired]
        );
        assert_eq!(
            cert.visible_problems("localhost", at(999)),
            [CertificateProblem::NotYetValid]
        );
        assert_eq!(
            cert.visible_problems("elsewhere", at(1_500)),
            [CertificateProblem::HostNameMismatch]
        );

        let mut old = summary(&["localhost"]);
        old.self_signed = true;
        old.signature_algorithm = "sha1WithRSAEncryption".into();
        assert_eq!(
            old.visible_problems("localhost", at(1_500)),
            [CertificateProblem::SelfSigned, CertificateProblem::ObsoleteAlgorithm]
        );

        let mut small = summary(&["localhost"]);
        small.key_algorithm = "RSA".into();
        small.key_bits = Some(1024);
        assert_eq!(
            small.visible_problems("localhost", at(1_500)),
            [CertificateProblem::ObsoleteAlgorithm]
        );
        small.key_bits = Some(2048);
        assert!(small.visible_problems("localhost", at(1_500)).is_empty());
    }

    #[test]
    fn a_validity_period_over_825_days_is_a_named_problem_on_apple_systems_only() {
        const DAY: i64 = 24 * 60 * 60;
        let mut cert = summary(&["localhost"]);
        // Issued on 1 July 2019, valid for exactly 825 days: allowed.
        cert.not_before = at(APPLE_VALIDITY_RULE_START);
        cert.not_after = at(APPLE_VALIDITY_RULE_START + 825 * DAY);
        assert!(!cert.exceeds_apple_validity_limit());
        let now = at(APPLE_VALIDITY_RULE_START + DAY);
        assert!(cert.visible_problems_on("localhost", now, true).is_empty());

        // One second longer: refused by Apple's verifier, fine elsewhere.
        cert.not_after = at(APPLE_VALIDITY_RULE_START + 825 * DAY + 1);
        assert!(cert.exceeds_apple_validity_limit());
        assert_eq!(
            cert.visible_problems_on("localhost", now, true),
            [CertificateProblem::ValidityTooLong]
        );
        assert!(cert.visible_problems_on("localhost", now, false).is_empty());
        let expected: &[CertificateProblem] = if cfg!(any(target_os = "macos", target_os = "ios")) {
            &[CertificateProblem::ValidityTooLong]
        } else {
            &[]
        };
        assert_eq!(cert.visible_problems("localhost", now), expected);

        // Issued the day before the rule began: a ten-year certificate is
        // still accepted.
        cert.not_before = at(APPLE_VALIDITY_RULE_START - DAY);
        cert.not_after = at(APPLE_VALIDITY_RULE_START + 3650 * DAY);
        assert!(!cert.exceeds_apple_validity_limit());

        // It is listed after the other problems.
        cert.not_before = at(APPLE_VALIDITY_RULE_START);
        cert.self_signed = true;
        assert_eq!(
            cert.visible_problems_on("localhost", now, true),
            [CertificateProblem::SelfSigned, CertificateProblem::ValidityTooLong]
        );
    }

    #[test]
    fn unreadable_bytes_still_carry_their_fingerprint() {
        let error = CertSummary::from_der(b"not a certificate").unwrap_err();
        assert_eq!(
            error.fingerprint,
            Sha256Fingerprint::of_certificate_der(b"not a certificate")
        );
        assert!(error.to_string().contains("could not be read"));
    }

    #[test]
    fn ip_addresses_are_written_in_standard_form() {
        assert_eq!(ip_text(&[10, 0, 0, 1]).as_deref(), Some("10.0.0.1"));
        let mut v6 = [0u8; 16];
        v6[15] = 1;
        assert_eq!(ip_text(&v6).as_deref(), Some("::1"));
        assert_eq!(ip_text(&[1, 2, 3]), None);
    }

    #[test]
    fn old_signature_algorithms_have_names() {
        assert_eq!(legacy_algorithm_name("1.2.840.10045.4.1"), Some("ecdsa-with-SHA1"));
        assert_eq!(
            legacy_algorithm_name("1.2.840.113549.1.1.4"),
            Some("md5WithRSAEncryption")
        );
        assert_eq!(
            legacy_algorithm_name("1.2.840.113549.1.1.5"),
            Some("sha1WithRSAEncryption")
        );
        assert_eq!(legacy_algorithm_name("1.2.840.10040.4.3"), Some("dsa-with-sha1"));
        assert_eq!(legacy_algorithm_name("1.2.3"), None);
    }

    #[test]
    fn out_of_range_dates_are_clamped() {
        assert_eq!(clamp_time(i64::MIN).unix_seconds(), EARLIEST);
        assert_eq!(clamp_time(i64::MAX).unix_seconds(), LATEST);
        assert_eq!(clamp_time(42).unix_seconds(), 42);
    }
}
