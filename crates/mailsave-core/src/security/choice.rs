//! Turning what a person chose in a form or on the command line into a
//! [`SecurityProfile`].
//!
//! Both front ends ask the same three questions: which profile (Strict,
//! Legacy TLS or Plaintext), how TLS starts (implicit or `STARTTLS`), and
//! whether a certificate pinned earlier should stay pinned. The answers
//! become a profile here, once, so the desktop app and the `mailsave`
//! command cannot disagree about the rules:
//!
//! - **A weak profile needs the person's agreement (SEC-5).** Choosing
//!   Legacy TLS or Plaintext for an account that does not have it yet needs
//!   `risk_accepted`. Without it the answer is
//!   [`ChoiceError::AcknowledgementNeeded`], which carries the
//!   [`Exposure`] whose statement the front end must show.
//! - **An agreement given once is kept.** Editing something else on an
//!   account that already has the weak profile keeps the original
//!   acknowledgement and its time: the person agreed when they chose it.
//! - **A pin is kept only when asked to.** With `keep_pinned_certificate`,
//!   a certificate pinned on the current profile carries over to Strict
//!   (which becomes Pinned) and to Legacy TLS. Plaintext has no
//!   certificate, so it never keeps one.
//!
//! Nothing here makes a profile weaker than what was chosen, and nothing
//! here is called by the connection code (SEC-1).

use crate::clock::Timestamp;

use super::profile::{
    CertificateCheck, Exposure, LegacyTlsAcknowledgement, PlaintextAcknowledgement, SecurityProfile, TlsWrapping,
};

/// The profile a person picks from the three that can be picked directly.
/// Pinned certificate is not on the list: it is reached by accepting a
/// certificate that was shown (SEC-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileChoice {
    /// Modern TLS, certificate checked against the trust store.
    Strict,
    /// Obsolete TLS versions and ciphers allowed. Weak.
    LegacyTls,
    /// No encryption. Weak.
    Plaintext,
}

impl ProfileChoice {
    /// Every choice, strongest first.
    pub const ALL: [Self; 3] = [Self::Strict, Self::LegacyTls, Self::Plaintext];

    /// The stable identifier, as front ends send it: `strict`, `legacy_tls`
    /// or `plaintext`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::LegacyTls => "legacy_tls",
            Self::Plaintext => "plaintext",
        }
    }

    /// Parses [`ProfileChoice::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.as_str() == text)
    }

    /// The name as people read it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Strict => "Strict",
            Self::LegacyTls => "Legacy TLS",
            Self::Plaintext => "Plaintext",
        }
    }

    /// What choosing it exposes, for the acknowledgement step; `None` for
    /// Strict.
    #[must_use]
    pub fn exposure(self) -> Option<Exposure> {
        match self {
            Self::Strict => None,
            Self::LegacyTls => Some(Exposure::ObsoleteEncryption),
            Self::Plaintext => Some(Exposure::NoEncryption),
        }
    }

    /// The choice an existing profile corresponds to: Pinned counts as
    /// Strict, and Legacy TLS with a pin as Legacy TLS.
    #[must_use]
    pub fn of(profile: &SecurityProfile) -> Self {
        match profile {
            SecurityProfile::Strict { .. } | SecurityProfile::Pinned { .. } => Self::Strict,
            SecurityProfile::LegacyTls { .. } => Self::LegacyTls,
            SecurityProfile::Plaintext { .. } => Self::Plaintext,
        }
    }
}

/// Everything a person decides about an account's transport security.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProfileRequest {
    /// The profile.
    pub choice: ProfileChoice,
    /// How TLS starts. Ignored for Plaintext.
    pub wrapping: TlsWrapping,
    /// Keep a certificate pinned on the current profile, if there is one.
    pub keep_pinned_certificate: bool,
    /// The person has just been shown the choice's exposure and agreed.
    /// Only needed when the account does not have the weak profile yet.
    pub risk_accepted: bool,
}

/// Why a [`ProfileRequest`] could not become a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChoiceError {
    /// A weak profile was chosen without the person's agreement. Show
    /// [`Exposure::statement`] and ask.
    #[error("{} Choosing it needs your agreement first.", .0.statement())]
    AcknowledgementNeeded(Exposure),
}

/// Builds the profile `request` describes. `current` is the profile of the
/// account being edited, or `None` for a new account; `now` dates a new
/// acknowledgement.
///
/// # Errors
///
/// [`ChoiceError::AcknowledgementNeeded`] when a weak profile is chosen for
/// the first time without `risk_accepted`.
pub fn choose_profile(
    request: &ProfileRequest,
    current: Option<&SecurityProfile>,
    now: Timestamp,
) -> Result<SecurityProfile, ChoiceError> {
    let kept_pin = match current.and_then(SecurityProfile::certificate_check) {
        Some(CertificateCheck::Pinned(fingerprint)) if request.keep_pinned_certificate => Some(fingerprint),
        _ => None,
    };
    let wrapping = request.wrapping;
    match request.choice {
        ProfileChoice::Strict => Ok(match kept_pin {
            Some(fingerprint) => SecurityProfile::Pinned { wrapping, fingerprint },
            None => SecurityProfile::Strict { wrapping },
        }),
        ProfileChoice::LegacyTls => {
            let acknowledgement = match current {
                Some(SecurityProfile::LegacyTls { acknowledgement, .. }) => *acknowledgement,
                _ if request.risk_accepted => LegacyTlsAcknowledgement::given_by_user(now),
                _ => return Err(ChoiceError::AcknowledgementNeeded(Exposure::ObsoleteEncryption)),
            };
            Ok(SecurityProfile::LegacyTls {
                wrapping,
                certificate: kept_pin.map_or(CertificateCheck::TrustStore, CertificateCheck::Pinned),
                acknowledgement,
            })
        }
        ProfileChoice::Plaintext => {
            let acknowledgement = match current {
                Some(SecurityProfile::Plaintext { acknowledgement }) => *acknowledgement,
                _ if request.risk_accepted => PlaintextAcknowledgement::given_by_user(now),
                _ => return Err(ChoiceError::AcknowledgementNeeded(Exposure::NoEncryption)),
            };
            Ok(SecurityProfile::Plaintext { acknowledgement })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::Sha256Fingerprint;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_unix_seconds(seconds).unwrap()
    }

    fn request(choice: ProfileChoice) -> ProfileRequest {
        ProfileRequest {
            choice,
            wrapping: TlsWrapping::Implicit,
            keep_pinned_certificate: true,
            risk_accepted: false,
        }
    }

    fn pin() -> Sha256Fingerprint {
        Sha256Fingerprint::from_bytes([7; 32])
    }

    #[test]
    fn choices_have_stable_names_and_exposures() {
        for choice in ProfileChoice::ALL {
            assert_eq!(ProfileChoice::parse(choice.as_str()), Some(choice));
        }
        assert_eq!(ProfileChoice::parse("pinned"), None);
        assert_eq!(ProfileChoice::Strict.exposure(), None);
        assert_eq!(ProfileChoice::LegacyTls.exposure(), Some(Exposure::ObsoleteEncryption));
        assert_eq!(ProfileChoice::Plaintext.name(), "Plaintext");
        assert_eq!(ProfileChoice::Strict.name(), "Strict");
        assert_eq!(ProfileChoice::LegacyTls.name(), "Legacy TLS");
        let pinned = SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: pin(),
        };
        assert_eq!(ProfileChoice::of(&pinned), ProfileChoice::Strict);
    }

    #[test]
    fn strict_needs_no_agreement_and_follows_the_wrapping() {
        let mut starttls = request(ProfileChoice::Strict);
        starttls.wrapping = TlsWrapping::StartTls;
        assert_eq!(
            choose_profile(&starttls, None, at(1)).unwrap(),
            SecurityProfile::Strict {
                wrapping: TlsWrapping::StartTls
            }
        );
    }

    #[test]
    fn a_weak_profile_needs_agreement_the_first_time_only() {
        for (choice, exposure) in [
            (ProfileChoice::LegacyTls, Exposure::ObsoleteEncryption),
            (ProfileChoice::Plaintext, Exposure::NoEncryption),
        ] {
            let refused = choose_profile(&request(choice), None, at(1)).unwrap_err();
            assert_eq!(refused, ChoiceError::AcknowledgementNeeded(exposure));
            assert!(refused.to_string().starts_with(exposure.statement()));

            let mut accepted = request(choice);
            accepted.risk_accepted = true;
            let first = choose_profile(&accepted, None, at(100)).unwrap();
            assert!(first.is_weak());

            // Later edits keep the first agreement and its time.
            let again = choose_profile(&request(choice), Some(&first), at(999)).unwrap();
            assert_eq!(again, first);
        }
    }

    #[test]
    fn the_agreement_is_dated_when_it_was_given() {
        let mut accepted = request(ProfileChoice::Plaintext);
        accepted.risk_accepted = true;
        let SecurityProfile::Plaintext { acknowledgement } = choose_profile(&accepted, None, at(42)).unwrap() else {
            panic!("a Plaintext profile");
        };
        assert_eq!(acknowledgement.acknowledged_at(), at(42));
    }

    #[test]
    fn a_pin_is_kept_only_when_asked_and_never_on_plaintext() {
        let pinned = SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: pin(),
        };
        assert_eq!(
            choose_profile(&request(ProfileChoice::Strict), Some(&pinned), at(1)).unwrap(),
            pinned
        );
        let mut forget = request(ProfileChoice::Strict);
        forget.keep_pinned_certificate = false;
        assert_eq!(
            choose_profile(&forget, Some(&pinned), at(1)).unwrap(),
            SecurityProfile::default()
        );
        let mut legacy = request(ProfileChoice::LegacyTls);
        legacy.risk_accepted = true;
        assert_eq!(
            choose_profile(&legacy, Some(&pinned), at(1))
                .unwrap()
                .certificate_check(),
            Some(CertificateCheck::Pinned(pin()))
        );
        let mut plain = request(ProfileChoice::Plaintext);
        plain.risk_accepted = true;
        assert_eq!(
            choose_profile(&plain, Some(&pinned), at(1))
                .unwrap()
                .certificate_check(),
            None
        );
    }

    #[test]
    fn agreeing_to_legacy_tls_does_not_carry_over_to_plaintext() {
        let mut legacy = request(ProfileChoice::LegacyTls);
        legacy.risk_accepted = true;
        let current = choose_profile(&legacy, None, at(1)).unwrap();
        assert_eq!(
            choose_profile(&request(ProfileChoice::Plaintext), Some(&current), at(2)),
            Err(ChoiceError::AcknowledgementNeeded(Exposure::NoEncryption))
        );
    }
}
