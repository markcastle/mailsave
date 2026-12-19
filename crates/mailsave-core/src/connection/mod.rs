//! Connecting to an account: from "this saved account" to a signed-in,
//! read-only IMAP session, one phase at a time.
//!
//! The three modules below this one each do one job and know nothing of
//! each other: [`crate::accounts`] says what an account is and where its
//! password lives, [`crate::tls`] turns a network connection into the
//! stream the account's security profile asks for, and [`crate::imap`]
//! talks IMAP over a stream it is handed. This module joins them into the
//! use cases a person meets: test this connection, show me the folders,
//! how much mail is there.
//!
//! # The phases
//!
//! A connection goes through the phases of [`ConnectionPhase`], in order
//! (specification AC-3). The first that fails stops it, and the failure
//! says which one it was:
//!
//! | Phase | What happens | Limit |
//! |---|---|---|
//! | DNS | The host name is looked up. Skipped for an IP address. | 15 s |
//! | TCP | Each address is tried in turn until one accepts. | 15 s in all |
//! | TLS | [`crate::tls::connect`] secures the stream as the profile says: implicit TLS, required `STARTTLS`, or nothing for Plaintext. | 30 s |
//! | Greeting | The server's first line is read. | 30 s |
//! | Capabilities | The server's capability list is read. | 30 s |
//! | Authentication | The password is fetched and one sign-in mechanism is tried. | 30 s |
//! | Folder listing | (Connection test only.) The folders are listed. | 30 s of silence |
//!
//! With `STARTTLS` the server greets before encryption starts. The `tls`
//! module reads that greeting as part of the upgrade and throws it away,
//! because nothing said before encryption can be trusted. The IMAP layer is
//! then told not to wait for a greeting, and asks for the capabilities
//! afresh over the encrypted stream. So for a `STARTTLS` account a problem
//! with the greeting is reported in the TLS phase, and the Greeting phase
//! has nothing left to do.
//!
//! # Rules this module keeps
//!
//! - **One attempt, as configured (SEC-1).** A connection is made with the
//!   account's security profile, once. When it fails because of the TLS
//!   version, the cipher suites or the certificate, the failure names the
//!   profile that would work ([`ConnectionFailure::suggestion`]) and
//!   carries the certificate ([`ConnectionFailure::certificate`]). That is
//!   advice for the person. No code here reads it to connect again.
//! - **A changed pinned certificate stops the connection.** The person is
//!   shown the new certificate and decides; see
//!   [`ConnectionService::inspect_certificate`].
//! - **The Legacy TLS diagnostic is separate and explicit.**
//!   [`ConnectionService::diagnose_legacy_tls`] is never called by another
//!   use case and sends no credentials.
//! - **Passwords are fetched late and held briefly.** Only when sign-in is
//!   reached, through a [`SecretSource`], and wiped when the sign-in has
//!   been answered. No report or error can hold one.
//! - **Sessions only read (AC-4, IM-11).** They are
//!   [`crate::imap::ReadOnlySession`]s, and each use case checks the
//!   command audit afterwards and fails loudly if the rule was broken.
//! - **Microsoft sign-in is not here yet.** A Microsoft 365 account passes
//!   every phase up to sign-in and stops there with a message that says so.
//!
//! # Map of the module
//!
//! | File | Job |
//! |---|---|
//! | `network` | [`Network`]: name lookup and TCP, the I/O boundary that tests replace. |
//! | `connect` | [`Connector`]: the pipeline. |
//! | `failure` | [`ConnectionFailure`]: phase, cause, remedy, suggestion. |
//! | `service` | [`ConnectionService`]: the use cases. |
//! | [`report`] | What the use cases return, ready for JSON. |
//!
//! # Example
//!
//! ```no_run
//! use mailsave_core::accounts::{AccountService, NoJobs};
//! use mailsave_core::clock::SystemClock;
//! use mailsave_core::connection::{ConnectOptions, ConnectionService, Connector, SystemNetwork};
//! use mailsave_core::credentials::{OsCredentialStore, SessionCredentialStore};
//! use mailsave_core::ids::AccountId;
//! use mailsave_core::persistence::{AppDatabase, default_data_dir};
//! use mailsave_core::tls::TlsBackends;
//!
//! # async fn example(id: AccountId) -> Result<(), mailsave_core::Error> {
//! let database = AppDatabase::open(&default_data_dir()?, Box::new(SystemClock))?;
//! let repository = database.accounts();
//! let (stored, session) = (OsCredentialStore::new(), SessionCredentialStore::new());
//! let accounts = AccountService::new(&repository, &stored, &session, &NoJobs);
//!
//! let tls = TlsBackends::new()?;
//! let connector = Connector::new(&SystemNetwork, &tls, ConnectOptions::default());
//! let service = ConnectionService::new(accounts, &accounts, connector, &SystemClock);
//!
//! let report = service.test_connection(id).await?;
//! if let Some(failure) = &report.failure {
//!     println!("{} {}", failure.message, failure.remedy);
//! }
//! # Ok(())
//! # }
//! ```

mod connect;
mod failure;
mod network;
pub mod report;
mod service;

pub use crate::accounts::ConnectionPhase;
pub use connect::{ConnectOptions, Connector, Secured, SignedIn};
pub use failure::{ConnectionCause, ConnectionFailure, suggestion_code, suggestion_text};
pub use network::{Network, SystemNetwork};
pub use report::{
    AccountRef, CertificateInspection, CertificateReport, CommandCount, CommandReport, ConnectionTestReport,
    FailureReport, FolderInventoryReport, FolderListReport, FolderReport, InventoryProgress, InventoryTotals,
    LegacyDiagnosisReport, PhaseReport, QuirkCount, SecurityReport, SuggestionReport,
};
pub use service::{CancelFlag, ConnectionError, ConnectionService, InventoryOptions, SecretSource};
