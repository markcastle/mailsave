//! Security rules that are pure data: no sockets, no TLS library.
//!
//! [`profile`] is the per-account connection security profile from section
//! 5 of the specification, and [`choice`] turns what a person picked in a
//! form or on the command line into one. The TLS backends read these types;
//! they cannot change them.

pub mod choice;
pub mod profile;

pub use choice::{ChoiceError, ProfileChoice, ProfileRequest, choose_profile};
pub use profile::{
    CertificateCheck, CertificateProblem, Exposure, LegacyTlsAcknowledgement, PlaintextAcknowledgement, ProfileError,
    ProfileSuggestion, SecurityFailure, SecurityProfile, SecurityProfileKind, Sha256Fingerprint, TlsWrapping,
    Transport, suggest_profile,
};
