//! Talking to mail servers over IMAP.
//!
//! This module is MailSave's IMAP adapter: the only code that knows what
//! travels on the wire. Everything above it works with typed values (a
//! folder, a message's metadata, a message's bytes) through the
//! [`MailboxReader`] trait and never sees the protocol.
//!
//! There are two sides. Reading: sign in, list folders, take a folder's
//! inventory, fetch a message ([`MailboxReader`]). Writing to a
//! destination: create a folder and append a message, and nothing else
//! ([`MailboxWriter`], on a [`DestinationSession`]). A destination session
//! is a second type on purpose: the session a backup reads a source with
//! has no way to write, and the one a restore writes with can only send
//! reading commands, `CREATE` and `APPEND`. Changing flags is a later
//! milestone.
//!
//! # How a session works
//!
//! IMAP is a line-based conversation. The client sends a command with a tag
//! it chose (`M0007 EXAMINE INBOX`). The server answers with any number of
//! untagged lines that start with `*` (data, or remarks such as
//! `* OK [UIDVALIDITY 42]`) and finishes with one line that starts with the
//! tag and says `OK`, `NO` or `BAD`. Strings that do not fit on a line, such
//! as a whole message, are sent as a *literal*: `{1234}`, a line break, and
//! then exactly 1234 raw bytes.
//!
//! A MailSave session goes through these steps:
//!
//! 1. The caller connects (plain TCP or TLS, that is the `tls` module's
//!    business) and hands the stream to [`ImapConnection::open`], which
//!    reads the greeting and the server's capabilities.
//! 2. [`ImapConnection::authenticate`] signs in with `LOGIN`,
//!    `AUTHENTICATE PLAIN`, `CRAM-MD5` or `XOAUTH2` and reads the
//!    capabilities again, because servers announce more once signed in.
//! 3. [`ImapConnection::into_read_only_session`] turns the connection into a
//!    [`ReadOnlySession`]. From then on it can only send reading commands.
//! 4. The session lists folders, opens one with `EXAMINE` (the read-only
//!    form of `SELECT`), lists its UIDs, asks for metadata in batches and
//!    fetches messages with `BODY.PEEK[]`, which does not mark them read.
//! 5. [`ReadOnlySession::logout`] says goodbye.
//!
//! One command runs at a time and runs to completion.
//!
//! # Tolerant reader, strict writer
//!
//! Old and misbehaving servers are a main use case (specification section
//! 8.2), and the two directions are held to opposite standards.
//!
//! **What MailSave sends is strict.** Every command is built from validated
//! values and encoded by the protocol library; nothing is pasted into a
//! command line. CR, LF and NUL are refused in every parameter, so no value
//! can smuggle a second command in. Folder names go back to the server as
//! the exact bytes it sent.
//!
//! **What MailSave accepts is tolerant.** A server may send a wrong size, a
//! date that is `NIL` or nonsense, a folder name in Latin-1, a line that
//! ends in LF only, a response nobody has ever defined. None of that may
//! cost the user their mail. The rules are:
//!
//! - Message bytes are opaque. They are taken from a literal by its length
//!   and never interpreted, repaired or re-encoded.
//! - One bad response fails one message or one folder, never the session.
//!   [`ImapError::scope`] tells the caller which.
//! - Nothing is tolerated silently. Every substitution and every skipped
//!   response becomes a [`Quirk`] for the job report.
//! - Tolerance never invents data. A date that cannot be read is reported
//!   as unreadable ([`ServerDate`]); a broken `APPENDUID` is never taken
//!   for a UID.
//!
//! # What the adapter owns and the library does not
//!
//! The protocol itself (grammar, framing, the client state machine) comes
//! from the `imap-next`, `imap-codec` and `imap-types` crates, pinned to
//! exact versions. ADR 0001 records why, and lists what those crates leave
//! to their user. That list is this module:
//!
//! | Need | Where |
//! |---|---|
//! | The I/O loop over any stream, per-command timeouts, keepalive, shutdown | `driver` |
//! | Completing a command whose tagged line does not parse | `driver` |
//! | Response size limits, mapped to a per-message failure | `driver`, [`session`] |
//! | A fixed-text path for `XLIST`, which the library cannot express | `driver` |
//! | Recovering FETCH and LIST responses the strict parser rejects | `lenient` |
//! | Folder names as exact wire bytes, with a display name | [`folders`] |
//! | Modified UTF-7 | [`utf7`] |
//! | Special-use roles, with `XLIST` and well-known names as fallbacks | [`folders`] |
//! | Internal dates and their fallbacks | [`date`] |
//! | Sign-in mechanisms and their rules | [`auth`] |
//! | The command audit, the read-only rule for source mailboxes and the read, create and append rule for destinations | [`audit`], `driver` |
//! | The scrubbed diagnostic transcript and safe excerpts | [`transcript`] |
//!
//! `STARTTLS` and the TLS backends are the sibling `tls` module's job; this
//! module starts from a connected stream.
//!
//! # Module map
//!
//! | Module | Job |
//! |---|---|
//! | [`reader`] | The [`MailboxReader`] trait and the helpers built on it. Start here. |
//! | [`session`] | [`ImapConnection`] and [`ReadOnlySession`]: operations to commands, answers to typed results. |
//! | `driver` | One connection, one command at a time: I/O, timeouts, limits, recovery. Private. |
//! | `lenient` | The tolerant parser, used only on responses the strict one rejected. Private. |
//! | [`auth`] | Credentials, choice of mechanism, SASL messages. |
//! | [`capability`] | The server's advertised capabilities. |
//! | [`folders`] | Folder records, display names, roles, namespaces. |
//! | [`inventory`] | Message metadata and fetched messages. |
//! | [`date`] | `INTERNALDATE`, the `Date` header fallback, and where a date came from. |
//! | [`utf7`] | Modified UTF-7 encode and decode. |
//! | [`audit`] | The record of commands sent, and which a source may send. |
//! | [`transcript`] | The opt-in, scrubbed protocol transcript. |
//! | [`quirk`] | The record of server oddities that were worked around. |
//! | [`options`] | Limits and timeouts. |
//! | [`error`] | [`ImapError`] and how much each failure affects. |
//!
//! # Secrets
//!
//! Credentials are borrowed for the length of [`ImapConnection::authenticate`]
//! and stored nowhere in this module. They do not appear in any error,
//! quirk, audit entry, transcript or `Debug` output; tests with canary
//! values check that.
//!
//! One thing outside this module's control must be known to whoever sets up
//! logging: the `imap-next` crate emits every protocol fragment, sign-in
//! commands and message content included, as `tracing` events at TRACE
//! level under the span name `fragment`. They go nowhere unless a
//! subscriber asks for that level. The application MUST NOT enable TRACE
//! for `imap_next`, and must not enable `tracing`'s `log` bridge together
//! with a TRACE-level logger. Use [`SessionOptions::capture_transcript`]
//! for diagnostics instead: it is scrubbed.
//!
//! # Memory
//!
//! The library buffers each response whole. Memory per session is bounded
//! by [`SessionOptions::max_message_bytes`] (default 64 MiB) times about
//! two while a message of that size is received (measured in ADR 0001). A
//! server cannot push it further: a response over the limit is discarded
//! as it arrives, without being stored.
//!
//! # Example
//!
//! ```no_run
//! use mailsave_core::imap::{
//!     Credentials, ImapConnection, MailboxReader, MechanismChoice, SessionOptions, scan_folder,
//! };
//!
//! # async fn example() -> Result<(), mailsave_core::imap::ImapError> {
//! # let stream = tokio::io::duplex(1024).0;
//! // `stream` is any connected `AsyncRead + AsyncWrite`, TLS or plain.
//! let mut connection = ImapConnection::open(Box::new(stream), SessionOptions::default()).await?;
//! let credentials = Credentials::Password { username: "ada", password: "from the credential store" };
//! connection.authenticate(&credentials, MechanismChoice::Auto { link_encrypted: true }).await?;
//! let mut session = connection.into_read_only_session()?;
//!
//! let listing = session.list_folders().await?;
//! for folder in listing.folders.iter().filter(|folder| folder.selectable) {
//!     session.examine(&folder.wire_name).await?;
//!     let inventory = scan_folder(&mut session, SessionOptions::DEFAULT_INVENTORY_BATCH).await?;
//!     println!("{}: {} messages", folder.display_name, inventory.messages.len());
//! }
//! let quirks = session.take_quirks();
//! session.logout().await?;
//! assert!(session.audit().source_violations().is_empty());
//! # let _ = quirks;
//! # Ok(())
//! # }
//! ```

pub mod audit;
pub mod auth;
pub mod capability;
pub mod date;
pub mod destination;
mod driver;
pub mod error;
pub mod folders;
pub mod inventory;
mod lenient;
pub mod options;
pub mod quirk;
pub mod reader;
pub mod session;
pub mod transcript;
pub mod utf7;
pub mod writer;

/// The scripted fake server, shared with the integration tests.
#[cfg(test)]
#[path = "../../tests/common/imap_fake.rs"]
pub(crate) mod fake_server;

pub use audit::{
    AuditEntry, CommandAudit, DESTINATION_FLAG_VERBS, DESTINATION_WRITE_VERBS, SOURCE_SAFE_VERBS, is_destination_safe,
    is_flag_sync_verb, is_source_safe,
};
pub use auth::{AuthMechanism, Credentials, MechanismChoice, choose_mechanism};
pub use capability::Capabilities;
pub use date::{ServerDate, resolve_internal_date};
pub use destination::DestinationSession;
pub use driver::ImapStream;
pub use error::{FailureScope, ImapError, MessageProblem, TimeoutKind};
pub use folders::{
    FolderListing, FolderRole, NameEncoding, NamespaceEntry, NamespaceKind, Namespaces, RemoteFolder, RoleSource,
    display_name,
};
pub use inventory::{FetchedMessage, MessageMetadata};
pub use options::{GreetingMode, SessionOptions};
pub use quirk::{MAX_QUIRKS, Quirk, QuirkReport};
pub use reader::{
    ExaminedFolder, FolderInventory, FolderStatus, MailboxReader, SeenCheck, fetch_with_seen_check, scan_folder,
};
pub use session::{Greeting, ImapConnection, ReadOnlySession, SignIn};
pub use transcript::{Direction, Transcript, TranscriptLine};
pub use writer::{
    AppendOutcome, AppendRefusal, AssignedUid, CreateOutcome, FlagOutcome, MailboxWriter, NewMessage, outcome_unknown,
};
