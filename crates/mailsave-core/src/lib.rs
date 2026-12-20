//! The engine of MailSave: everything that is not a window or a command line.
//!
//! MailSave backs up, restores and migrates IMAP mailboxes. People trust it
//! with mail they cannot replace, so this crate is written to be boring and
//! checkable: plain data types with validated constructors, typed errors that
//! tell the person what to do next, and traits only where the code meets the
//! outside world (the network, a mail server, the archive on disk, the
//! credential store, the clock).
//!
//! # What is here today
//!
//! Milestones M1 (accounts and inventory), M2 (backup) and the engine of
//! M3 (restore, and migration through an archive) are in place: an account
//! can be saved, its connection tested phase by phase, its folders listed
//! and counted, its mail copied into an archive, incrementally, without
//! changing anything on the server, and an archive put into another
//! account without deleting or changing anything that is there.
//!
//! | Module | Job |
//! |---|---|
//! | [`ids`] | Typed identifiers, so an account ID can never be passed where a folder ID is expected. |
//! | [`clock`] | UTC timestamps and the [`clock::Clock`] trait that makes time testable. |
//! | [`security`] | Connection security profiles (specification section 5) as pure data and rules. |
//! | [`accounts`] | The saved account, its validation, and [`accounts::AccountService`]: create, edit, remove, pin a certificate. |
//! | [`credentials`] | Where passwords and tokens live: the operating system's store, or memory for this run only. |
//! | [`persistence`] | The application database (accounts, settings, jobs), its migrations, its lock and where it lives. |
//! | [`tls`] | Turns a network connection into the stream a security profile asks for: rustls, or the vendored OpenSSL for Legacy TLS. |
//! | [`imap`] | The IMAP adapter over any stream: sign-in, folder list, inventory and fetch; for a destination also create folder and append. |
//! | [`connection`] | The use cases that join the four above: connection test, folder list, inventory, certificate inspection. Start here to connect to an account. |
//! | [`archive`] | The `mailarc` version 1 archive format: objects, index, journal, verification. |
//! | [`backup`] | Copying an account into an archive: plan, run, retry, pause, verify, report. Start at [`backup::BackupService`]. |
//! | [`restore`] | Putting an archive into an account: mapping, plan, safe `APPEND`, verification levels, report. Start at [`restore::RestoreService`]. |
//! | [`jobs`] | The record of each job and the state machine it moves through. |
//! | [`error`] | One error type that wraps each module's own error. |
//!
//! Direct migration (without an archive), flag sync and reconciliation
//! within a run arrive in later milestones.
//!
//! # How the modules depend on each other
//!
//! ```text
//! backup ------> connection --> accounts --> persistence (through the AccountRepository trait)
//!   |                |              +------> credentials
//!   |                +--------> tls  ------> security
//!   |                +--------> imap ------> archive (shared value types only)
//!   +----------> archive (writes), jobs, persistence (the job store and the lock)
//! restore -----> connection, imap (the destination session), archive (reads),
//!                jobs, persistence (the job store, the per-message records, the lock)
//! ```
//!
//! `tls`, `imap` and `accounts` do not know each other; only [`connection`]
//! sees all three. Only [`backup`] and [`restore`] see both a mail server
//! and an archive: one reads the server and writes the archive, the other
//! reads the archive and adds to the server.
//!
//! # Rules this crate keeps
//!
//! - Message bytes are opaque. They are hashed and stored exactly as given.
//! - A source mailbox is only ever read. The IMAP adapter refuses to send a
//!   command that could change one, and each use case checks afterwards
//!   that none was sent.
//! - A destination mailbox is only read, given folders and given messages.
//!   Nothing there is deleted, expunged or changed, and an `APPEND` whose
//!   outcome is unknown is never sent again on a guess.
//! - A connection is made with the security profile the person chose, once.
//!   A failure names the profile that would work; nothing weaker is ever
//!   tried automatically.
//! - Nothing here panics on bad input. `unwrap`, `expect` and `panic!` are
//!   denied outside tests by the workspace lints.
//! - A password or token travels only as [`credentials::Secret`], which
//!   cannot be printed or serialised, from the credential store to the
//!   sign-in and nowhere else. No report, error or database row can hold
//!   one.
//! - Protocol traffic cannot reach a log: `tracing`'s TRACE level, at which
//!   the IMAP library would write it, is compiled out (see the workspace
//!   `Cargo.toml`).
//! - The archive and the application database are synchronous and do not
//!   use Tokio. Networking is async; no runtime is started here. The
//!   program that uses this crate brings one. Where the two meet, in a
//!   backup, the archive runs on its own thread and one message is in
//!   flight at a time ([`backup::archive_thread`]).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod accounts;
pub mod archive;
pub mod backup;
pub mod clock;
pub mod connection;
pub mod credentials;
pub mod error;
pub mod ids;
pub mod imap;
pub mod jobs;
pub mod persistence;
pub mod restore;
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
