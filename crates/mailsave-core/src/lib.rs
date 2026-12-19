//! The engine of MailSave: everything that is not a window or a command line.
//!
//! MailSave backs up, restores and migrates IMAP mailboxes. People trust it
//! with mail they cannot replace, so this crate is written to be boring and
//! checkable: plain data types with validated constructors, typed errors that
//! tell the person what to do next, and traits only where the code meets the
//! outside world (the archive on disk, the clock).
//!
//! # What is here today
//!
//! | Module | Job |
//! |---|---|
//! | [`ids`] | Typed identifiers, so an account ID can never be passed where a folder ID is expected. |
//! | [`clock`] | UTC timestamps and the [`clock::Clock`] trait that makes time testable. |
//! | [`security`] | Connection security profiles (specification section 5) as pure data and rules. |
//! | [`accounts`] | The saved account model and its validation. No secrets, no storage. |
//! | [`archive`] | The `mailarc` version 1 archive format: objects, index, journal, verification. |
//! | [`error`] | One error type that wraps each module's own error. |
//!
//! Networking, the transfer engine, jobs and persistence of accounts arrive in
//! later milestones and are deliberately absent.
//!
//! # Rules this crate keeps
//!
//! - Message bytes are opaque. They are hashed and stored exactly as given.
//! - Nothing here panics on bad input. `unwrap`, `expect` and `panic!` are
//!   denied outside tests by the workspace lints.
//! - No function takes or returns a password or token. A secret is only ever
//!   referred to (see [`accounts::SecretStorage`]).
//! - The archive code is synchronous and does not use Tokio. Async callers
//!   run it on a blocking thread.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod accounts;
pub mod archive;
pub mod clock;
pub mod credentials;
pub mod error;
pub mod ids;
pub mod imap;
pub mod persistence;
pub mod security;
pub mod tls;

mod hex;

pub use error::{Error, Result};

/// The product name, defined once (specification N-1).
///
/// Use it for the window title, the app-data directory, the keyring service
/// name and user-facing text. It MUST NOT be written into an archive: the
/// archive format is brand neutral so that a rename never touches saved data
/// (specification N-2).
pub const PRODUCT_NAME: &str = "MailSave";
