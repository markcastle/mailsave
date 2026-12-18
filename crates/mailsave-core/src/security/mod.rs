//! Security rules that are pure data: no sockets, no TLS library.
//!
//! The only thing here today is [`profile`], the per-account connection
//! security profile from section 5 of the specification. The TLS backends
//! that act on a profile arrive in a later milestone and will read these
//! types; they will not be able to change them.

pub mod profile;

pub use profile::{
    CertificateCheck, CertificateProblem, Exposure, LegacyTlsAcknowledgement, PlaintextAcknowledgement, ProfileError,
    ProfileSuggestion, SecurityFailure, SecurityProfile, SecurityProfileKind, Sha256Fingerprint, TlsWrapping,
    Transport, suggest_profile,
};
