//! Spike for ADR 0002: one way to turn a TCP stream plus an account's
//! security profile into an encrypted (or deliberately plain) stream.
//!
//! The shape mirrors what `mailsave-core::tls` would look like:
//!
//! - [`profile`]: the per-account choice the user made (SEC-1). Plain data.
//! - [`cert`]: what we can say about a server certificate, for the UI (SEC-4).
//! - [`failure`]: one typed failure with a user-facing cause and the profile
//!   that would work (AC-3). The app reports it; it never switches by itself.
//! - [`strict`]: rustls with the operating system's trust store.
//! - [`legacy`]: vendored OpenSSL for TLS 1.0/1.1 and obsolete suites, only
//!   compiled with the `legacy-tls` feature and only used when the profile asks.
//! - [`starttls`]: the IMAP STARTTLS exchange, always "required" (SEC-9).
//! - [`connect`]: the single entry point that picks a backend.
//!
//! This is spike code: small and honest, not production hardened.

pub mod cert;
pub mod connect;
pub mod failure;
#[cfg(feature = "legacy-tls")]
pub mod legacy;
pub mod profile;
pub mod starttls;
pub mod strict;

pub use connect::{Backends, Connected, Negotiated, connect};
pub use failure::{TlsFailure, TlsFailureKind};
pub use profile::{Fingerprint, SecurityProfile, Transport, Trust, Wrapping};
