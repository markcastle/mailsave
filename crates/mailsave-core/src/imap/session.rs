//! A session with a mail server: connect, sign in, read.
//!
//! Two types follow the life of a connection:
//!
//! - [`ImapConnection`] is a connection that has been greeted. It knows the
//!   server's capabilities and can sign in.
//! - [`ReadOnlySession`] is a signed-in session for a *source* mailbox. It
//!   implements [`MailboxReader`] and has no method that could change the
//!   mailbox. On top of that, its driver refuses any command outside the
//!   audit's allow-list, so even code inside this crate cannot send a
//!   `STORE` through it by mistake (specification IM-11).
//!
//! A session for a destination mailbox, with the writing operations, will be
//! a third type made from an [`ImapConnection`] in a later milestone.
//!
//! This module turns operations into commands and server answers into typed
//! results. It builds every command from the protocol library's validated
//! types (IM-5), and it is where the two parsers meet: typed responses and
//! the raw bytes of rejected ones are both interpreted here.

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::time::Duration;

use imap_types::auth::AuthMechanism as WireMechanism;
use imap_types::command::CommandBody;
use imap_types::fetch::MessageDataItemName;
use imap_types::mailbox::Mailbox;
use imap_types::response::{Code, Data};
use imap_types::sequence::{SeqOrUid, Sequence, SequenceSet};
use imap_types::status::{StatusDataItem, StatusDataItemName};

use crate::archive::FolderWireName;
use crate::ids::{SourceEpoch, SourceUid};

use super::audit::CommandAudit;
use super::auth::{
    AuthMechanism, Credentials, MechanismChoice, SaslResponder, check_sasl_values, check_sendable, choose_mechanism,
};
use super::capability::Capabilities;
use super::destination::DestinationSession;
use super::driver::{CompletionKind, Driver, Exchange, ImapStream, RawCommand, Wait};
use super::error::{ImapError, MessageProblem};
use super::folders::{
    FolderListing, ListEntry, NamespaceEntry, Namespaces, RemoteFolder, apply_name_heuristics, apply_xlist_roles,
    display_name, folder_from_entry,
};
use super::inventory::{FetchFields, FetchedMessage, MessageMetadata};
use super::lenient::{self, Lenient, LenientList, ListKind, RawBody};
use super::options::{GreetingMode, SessionOptions};
use super::quirk::{Quirk, QuirkReport};
use super::reader::{ExaminedFolder, FolderStatus, MailboxReader};
use super::transcript::{Transcript, excerpt};

/// `XLIST "" "*"`: the pre-standard listing with role attributes. The
/// protocol library has no type for it (ADR 0001, item 8), so it is sent as
/// fixed text.
const XLIST_ALL: RawCommand = RawCommand {
    verb: "XLIST",
    arguments: "\"\" \"*\"",
};

/// What the server said when the connection was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeting {
    /// True if the server greeted with `PREAUTH`: the connection is already
    /// signed in (for example a tunnel to a local mail store).
    pub preauthenticated: bool,
    /// The greeting's text, shortened. Empty when the greeting had already
    /// been consumed before the stream was handed over.
    pub text: String,
}

/// How a session came to be signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// The credentials were accepted with this mechanism.
    Mechanism(AuthMechanism),
    /// The server had already signed the connection in (`PREAUTH`). No
    /// credentials were sent.
    PreAuthenticated,
}

/// A greeted connection that can sign in.
///
/// Obtain one with [`ImapConnection::open`], call
/// [`ImapConnection::authenticate`], then turn it into a session with
/// [`ImapConnection::into_read_only_session`].
#[derive(Debug)]
pub struct ImapConnection {
    driver: Driver,
    capabilities: Capabilities,
    greeting: Greeting,
    authenticated: bool,
}

impl ImapConnection {
    /// Takes over a connected stream, reads the greeting and learns the
    /// server's capabilities (IM-1).
    ///
    /// The stream is whatever the caller prepared: plain TCP or TLS. If a
    /// `STARTTLS` upgrade was done on it, the greeting is gone and
    /// [`SessionOptions::greeting`] must say so.
    ///
    /// Must be called inside a Tokio runtime with the timer enabled, as
    /// must every other async method of this module.
    ///
    /// # Errors
    ///
    /// [`ImapError::ServerRefused`] if the server greets with `BYE`,
    /// [`ImapError::GreetingUnreadable`] if it does not speak IMAP, and the
    /// timeout and I/O errors.
    pub async fn open(stream: Box<dyn ImapStream>, options: SessionOptions) -> Result<Self, ImapError> {
        let expect_greeting = options.greeting == GreetingMode::Expect;
        let mut driver = Driver::new(stream, options);
        let mut greeting = Greeting {
            preauthenticated: false,
            text: String::new(),
        };
        let mut capabilities = None;
        if expect_greeting {
            let info = driver.read_greeting().await?;
            greeting = Greeting {
                preauthenticated: info.preauthenticated,
                text: info.text,
            };
            capabilities = info.capabilities.map(Capabilities::from_names);
        }
        let mut connection = Self {
            driver,
            capabilities: capabilities.clone().unwrap_or_default(),
            greeting,
            authenticated: false,
        };
        if capabilities.is_none() {
            connection.capabilities = request_capabilities(&mut connection.driver, Capabilities::default()).await?;
        }
        Ok(connection)
    }

    /// What the server said first.
    #[must_use]
    pub fn greeting(&self) -> &Greeting {
        &self.greeting
    }

    /// The capabilities as last read: before sign-in, those of the greeting
    /// or of a `CAPABILITY` command; after sign-in, the list read again.
    #[must_use]
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Every command sent on this connection so far, by name.
    #[must_use]
    pub fn audit(&self) -> &CommandAudit {
        self.driver.audit()
    }

    /// The scrubbed transcript, if capture was switched on in the options.
    #[must_use]
    pub fn transcript(&self) -> Option<&Transcript> {
        self.driver.transcript()
    }

    /// Returns the quirks recorded since the last call and clears them.
    pub fn take_quirks(&mut self) -> QuirkReport {
        self.driver.quirks().take()
    }

    /// Signs in.
    ///
    /// The credentials are borrowed for this call only. One mechanism is
    /// tried (see [`choose_mechanism`]); after a refusal the connection
    /// should be dropped, not retried with another mechanism. After a
    /// successful sign-in the capabilities are read again (IM-1).
    ///
    /// If the server greeted with `PREAUTH` nothing is sent and
    /// [`SignIn::PreAuthenticated`] is returned.
    ///
    /// # Errors
    ///
    /// - [`ImapError::InvalidParameter`] if a credential contains a
    ///   character that cannot be sent (nothing is sent), or the connection
    ///   is already signed in.
    /// - [`ImapError::LoginDisabled`] and [`ImapError::NoUsableMechanism`]
    ///   if the server offers no way to present these credentials. `LOGIN`
    ///   is never sent to a server that set `LOGINDISABLED`, even when
    ///   forced (RFC 3501 section 6.2.3).
    /// - [`ImapError::AuthenticationFailed`] if the server refuses them.
    /// - The timeout and I/O errors.
    ///
    /// No error contains the password or token.
    pub async fn authenticate(
        &mut self,
        credentials: &Credentials<'_>,
        choice: MechanismChoice,
    ) -> Result<SignIn, ImapError> {
        if self.authenticated {
            return Err(ImapError::InvalidParameter {
                what: "sign-in",
                reason: "the session is already signed in",
            });
        }
        if self.greeting.preauthenticated {
            // The capabilities read when the connection was opened are
            // already those of a signed-in session.
            self.driver.quirks().record(Quirk::PreAuthenticated);
            self.authenticated = true;
            return Ok(SignIn::PreAuthenticated);
        }
        credentials.validate()?;
        let mechanism = choose_mechanism(&self.capabilities, credentials, choice)?;
        check_sasl_values(mechanism, credentials)?;
        let exchange = match (mechanism, credentials) {
            (AuthMechanism::Login, Credentials::Password { username, password }) => {
                if self.capabilities.login_disabled() {
                    return Err(ImapError::LoginDisabled);
                }
                // The library picks atom, quoted string or literal for each
                // value; nothing is interpolated into the command line.
                let body = CommandBody::login(*username, *password).map_err(|_| ImapError::InvalidParameter {
                    what: "user name or password",
                    reason: UNSENDABLE,
                })?;
                self.driver.run(body, Wait::Total).await?
            }
            _ => {
                let wire = WireMechanism::try_from(mechanism.name()).map_err(|_| ImapError::InvalidParameter {
                    what: "sign-in mechanism",
                    reason: UNSENDABLE,
                })?;
                let mut responder = SaslResponder::new(mechanism, *credentials);
                self.driver
                    .authenticate(wire, &mut |challenge| responder.respond(challenge))
                    .await?
            }
        };
        if exchange.completion.kind != CompletionKind::Ok {
            return Err(ImapError::AuthenticationFailed {
                mechanism: mechanism.name(),
                response: exchange.completion.text,
            });
        }
        self.finish_sign_in(capabilities_in(&exchange)).await?;
        Ok(SignIn::Mechanism(mechanism))
    }

    /// Marks the connection signed in and makes sure the capabilities were
    /// read after sign-in: from the sign-in's own answer if it carried
    /// them, else with a `CAPABILITY` command.
    async fn finish_sign_in(&mut self, announced: Option<Capabilities>) -> Result<(), ImapError> {
        self.authenticated = true;
        self.capabilities = match announced {
            Some(capabilities) => capabilities,
            None => request_capabilities(&mut self.driver, std::mem::take(&mut self.capabilities)).await?,
        };
        Ok(())
    }

    /// Turns the signed-in connection into a session for a source mailbox.
    ///
    /// From here on the connection can only send reading commands.
    ///
    /// # Errors
    ///
    /// [`ImapError::NotAuthenticated`] if [`ImapConnection::authenticate`]
    /// has not succeeded.
    pub fn into_read_only_session(mut self) -> Result<ReadOnlySession, ImapError> {
        if !self.authenticated {
            return Err(ImapError::NotAuthenticated);
        }
        self.driver.restrict_to_source_commands();
        Ok(ReadOnlySession {
            driver: self.driver,
            capabilities: self.capabilities,
            examined: None,
        })
    }

    /// Turns the signed-in connection into a session for a destination
    /// mailbox: one that can read, create folders and append messages, and
    /// nothing else (IM-11).
    ///
    /// # Errors
    ///
    /// [`ImapError::NotAuthenticated`] if [`ImapConnection::authenticate`]
    /// has not succeeded.
    pub fn into_destination_session(mut self) -> Result<DestinationSession, ImapError> {
        if !self.authenticated {
            return Err(ImapError::NotAuthenticated);
        }
        self.driver.restrict_to_destination_commands();
        Ok(DestinationSession::new(ReadOnlySession {
            driver: self.driver,
            capabilities: self.capabilities,
            examined: None,
        }))
    }

    /// Says goodbye (`LOGOUT`) and closes the connection. For a connection
    /// that will not be used, for example after a failed sign-in.
    ///
    /// # Errors
    ///
    /// The timeout and I/O errors. The connection is closed either way.
    pub async fn logout(&mut self) -> Result<(), ImapError> {
        logout(&mut self.driver).await
    }
}

pub(super) const UNSENDABLE: &str = "it contains a character IMAP does not allow there";

/// A signed-in session on a source mailbox. It can only read.
///
/// All mailbox operations are those of [`MailboxReader`]. The inherent
/// methods give access to the session's records: the command audit, the
/// transcript and the idle time.
#[derive(Debug)]
pub struct ReadOnlySession {
    pub(super) driver: Driver,
    pub(super) capabilities: Capabilities,
    /// The folder that is open: its display name, and the message count
    /// the server reported when it was opened.
    examined: Option<(String, Option<u32>)>,
}

impl ReadOnlySession {
    /// Every command sent on this connection, from the greeting on, by
    /// name. [`CommandAudit::source_violations`] is empty for a session
    /// that kept the read-only rule; acceptance test A22 asserts that.
    #[must_use]
    pub fn audit(&self) -> &CommandAudit {
        self.driver.audit()
    }

    /// The scrubbed transcript, if capture was switched on in the options
    /// (LG-9).
    #[must_use]
    pub fn transcript(&self) -> Option<&Transcript> {
        self.driver.transcript()
    }

    /// Time since the last command completed. When it approaches the
    /// server's idle limit (commonly 30 minutes, often less), call
    /// [`MailboxReader::keepalive`] (IM-14).
    #[must_use]
    pub fn idle_for(&self) -> Duration {
        self.driver.idle_for()
    }

    /// The limits and timeouts this session runs under.
    #[must_use]
    pub fn options(&self) -> &SessionOptions {
        self.driver.options()
    }

    /// Says goodbye (`LOGOUT`) and closes the connection. The session's
    /// audit and transcript stay readable afterwards; further operations
    /// fail with [`ImapError::SessionUnusable`].
    ///
    /// # Errors
    ///
    /// The timeout and I/O errors. The connection is closed either way. A
    /// server that hangs up right after `BYE` is not an error.
    pub async fn logout(&mut self) -> Result<(), ImapError> {
        logout(&mut self.driver).await
    }

    /// The message count reported when the open folder was opened.
    /// Fails unless a folder is open.
    fn require_examined(&self) -> Result<Option<u32>, ImapError> {
        self.examined
            .as_ref()
            .map(|(_, exists)| *exists)
            .ok_or(ImapError::NoFolderExamined)
    }

    /// Splits the rejected responses of a FETCH into the ones the tolerant
    /// parser recovered and records a quirk for each, recovered or not.
    fn recover_fetches(&mut self, verb: &'static str, rejected: Vec<Vec<u8>>) -> Vec<FetchFields> {
        let mut recovered = Vec::new();
        for raw in rejected {
            match lenient::parse(&raw) {
                Some(Lenient::Fetch(fetch)) => {
                    self.driver.quirks().record(Quirk::FetchRecovered {
                        uid: fetch.uid,
                        excerpt: excerpt(&raw),
                    });
                    recovered.push(FetchFields::from_lenient(fetch));
                }
                _ => record_unusable(&mut self.driver, verb, &raw),
            }
        }
        recovered
    }

    /// All FETCH responses of an exchange as fields, strict ones first.
    fn fetch_fields(&mut self, verb: &'static str, exchange: Exchange) -> Vec<FetchFields> {
        let mut all: Vec<FetchFields> = exchange
            .data
            .into_iter()
            .filter_map(|data| match data {
                Data::Fetch { items, .. } => Some(FetchFields::from_typed(items)),
                _ => None,
            })
            .collect();
        all.extend(self.recover_fetches(verb, exchange.rejected));
        all
    }
}

impl ReadOnlySession {
    /// Opens a folder: with `EXAMINE` (read-only), or with `SELECT` when
    /// `for_flags` is set. `SELECT` exists for flag sync alone and the
    /// driver refuses it on a source session, so only a
    /// [`DestinationSession`](super::DestinationSession) can ever pass
    /// `true` here with effect.
    pub(super) async fn open_folder(
        &mut self,
        folder: &FolderWireName,
        for_flags: bool,
    ) -> Result<ExaminedFolder, ImapError> {
        let verb: &'static str = if for_flags { "SELECT" } else { "EXAMINE" };
        let mailbox = mailbox_argument(folder)?;
        let shown = display_name(folder.as_bytes()).0;
        // RFC 3501 section 6.3.1: a failed attempt leaves no folder open,
        // and so does an attempt that never completes.
        self.examined = None;
        let command = if for_flags {
            CommandBody::select(mailbox)
        } else {
            CommandBody::examine(mailbox)
        }
        .map_err(|_| ImapError::InvalidParameter {
            what: "folder name",
            reason: UNSENDABLE,
        })?;
        let exchange = self.driver.run(command, Wait::Total).await?;
        if exchange.completion.kind != CompletionKind::Ok {
            return Err(ImapError::FolderUnavailable {
                folder: shown,
                text: exchange.completion.text,
            });
        }
        let mut examined = ExaminedFolder {
            exists: None,
            uid_validity: None,
            uid_next: None,
            read_only: matches!(exchange.completion.code, Some(Code::ReadOnly)),
        };
        for data in &exchange.data {
            if let Data::Exists(count) = data {
                examined.exists = Some(*count);
            }
        }
        // The standard requires UIDVALIDITY and UIDNEXT to be non-zero. Old
        // servers send zero. Depending on the rest of the line the strict
        // parser then either hands the code over as an unknown one or
        // rejects the line; both are read here and the value is kept as
        // sent, with a quirk.
        let mut recovered: Vec<(&'static str, u32)> = Vec::new();
        for status in &exchange.statuses {
            match &status.code {
                Some(Code::UidValidity(value)) => examined.uid_validity = Some(SourceEpoch::new(value.get())),
                Some(Code::UidNext(value)) => examined.uid_next = Some(value.get()),
                Some(Code::Other(other)) => {
                    recovered.extend(
                        ["UIDVALIDITY", "UIDNEXT"]
                            .into_iter()
                            .filter_map(|name| Some((name, lenient::number_in_code(other.inner(), name)?))),
                    );
                }
                _ => {}
            }
        }
        for raw in &exchange.rejected {
            let found = ["UIDVALIDITY", "UIDNEXT"]
                .into_iter()
                .find_map(|name| Some((name, lenient::code_number(raw, name)?)));
            match found {
                Some(found) => recovered.push(found),
                None => record_unusable(&mut self.driver, verb, raw),
            }
        }
        for (name, value) in recovered {
            if name == "UIDVALIDITY" {
                examined.uid_validity = Some(SourceEpoch::new(value));
            } else {
                examined.uid_next = Some(value);
            }
            self.driver
                .quirks()
                .record(Quirk::MailboxNumberRecovered { name, value });
        }
        self.examined = Some((shown, examined.exists));
        Ok(examined)
    }
}

impl MailboxReader for ReadOnlySession {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Lists every folder.
    ///
    /// Sends `NAMESPACE` if advertised, `LIST "" "*"`, and `XLIST "" "*"`
    /// only if the server advertises it and the plain listing carried no
    /// role (LG-1). A folder line the strict parser rejects is recovered by
    /// the tolerant one with its exact name bytes (LG-6). A line neither
    /// can read fails that folder only, with a quirk (LG-2).
    ///
    /// # Errors
    ///
    /// [`ImapError::CommandRefused`] if the server refuses `LIST`, and the
    /// session-level errors.
    async fn list_folders(&mut self) -> Result<FolderListing, ImapError> {
        const VERB: &str = "LIST";
        let namespaces = self.namespaces().await?;
        let body = CommandBody::list("", "*").map_err(|_| ImapError::Protocol {
            verb: VERB,
            detail: "the folder listing command could not be built".into(),
        })?;
        let exchange = self.driver.run(body, Wait::ListingIdle).await?;
        require_ok(VERB, &exchange)?;
        let mut entries: Vec<ListEntry> = Vec::new();
        for data in exchange.data {
            if let Data::List {
                items,
                delimiter,
                mailbox,
            } = data
            {
                entries.push(ListEntry {
                    attributes: items.iter().map(ToString::to_string).collect(),
                    delimiter: delimiter.map(|delimiter| delimiter.inner()),
                    name: mailbox_bytes(&mailbox),
                });
            }
        }
        for raw in exchange.rejected {
            match lenient::parse(&raw) {
                Some(Lenient::List(list)) if list.kind == ListKind::List => {
                    self.driver
                        .quirks()
                        .record(Quirk::FolderLineRecovered { excerpt: excerpt(&raw) });
                    entries.push(entry_from_lenient(list));
                }
                _ => record_unusable(&mut self.driver, VERB, &raw),
            }
        }

        let mut folders: Vec<RemoteFolder> = Vec::with_capacity(entries.len());
        let mut seen = BTreeSet::new();
        for entry in &entries {
            match folder_from_entry(entry, namespaces.as_ref()) {
                // Some servers list a folder twice; the first line wins.
                Some(folder) if seen.insert(folder.wire_name.clone()) => folders.push(folder),
                Some(_) => {}
                // `LIST "" "*"` should not return the empty root name, but
                // an over-long or empty name cannot be an identity.
                None => self.driver.quirks().record(Quirk::FolderSkipped {
                    excerpt: display_name(&entry.name).0,
                }),
            }
        }

        if folders.iter().all(|folder| folder.role.is_none()) && self.capabilities.has("XLIST") {
            let xlist = self.xlist().await?;
            apply_xlist_roles(&mut folders, &xlist);
        }
        apply_name_heuristics(&mut folders);
        Ok(FolderListing { folders, namespaces })
    }

    /// Opens a folder with `EXAMINE`.
    ///
    /// The name is sent exactly as given, as an atom, a quoted string or a
    /// literal, whichever can carry its bytes (IM-4, IM-5).
    ///
    /// # Errors
    ///
    /// [`ImapError::InvalidParameter`] if the name contains CR, LF or NUL
    /// (nothing is sent), [`ImapError::FolderUnavailable`] if the server
    /// refuses, and the session-level errors.
    async fn examine(&mut self, folder: &FolderWireName) -> Result<ExaminedFolder, ImapError> {
        self.open_folder(folder, false).await
    }

    /// Runs `STATUS (MESSAGES UIDNEXT UIDVALIDITY)`.
    ///
    /// Some servers refuse `STATUS` for the folder that is currently open;
    /// that surfaces as [`ImapError::FolderUnavailable`].
    ///
    /// # Errors
    ///
    /// As [`MailboxReader::examine`], plus [`ImapError::Protocol`] if the
    /// server says OK without sending a `STATUS` response.
    async fn folder_status(&mut self, folder: &FolderWireName) -> Result<FolderStatus, ImapError> {
        const VERB: &str = "STATUS";
        let mailbox = mailbox_argument(folder)?;
        let items = vec![
            StatusDataItemName::Messages,
            StatusDataItemName::UidNext,
            StatusDataItemName::UidValidity,
        ];
        let body = CommandBody::Status {
            mailbox,
            item_names: items.into(),
        };
        let exchange = self.driver.run(body, Wait::Total).await?;
        if exchange.completion.kind != CompletionKind::Ok {
            let shown = display_name(folder.as_bytes()).0;
            return Err(ImapError::FolderUnavailable {
                folder: shown,
                text: exchange.completion.text,
            });
        }
        for raw in &exchange.rejected {
            record_unusable(&mut self.driver, VERB, raw);
        }
        let reported = exchange.data.iter().find_map(|data| match data {
            Data::Status { items, .. } => Some(items),
            _ => None,
        });
        let Some(reported) = reported else {
            return Err(ImapError::Protocol {
                verb: VERB,
                detail: "the server sent no STATUS response".into(),
            });
        };
        let mut status = FolderStatus {
            messages: None,
            uid_next: None,
            uid_validity: None,
        };
        for item in reported.iter() {
            match item {
                StatusDataItem::Messages(count) => status.messages = Some(*count),
                StatusDataItem::UidNext(value) => status.uid_next = Some(value.get()),
                StatusDataItem::UidValidity(value) => status.uid_validity = Some(SourceEpoch::new(value.get())),
                _ => {}
            }
        }
        Ok(status)
    }

    /// Runs `UID FETCH 1:* (UID)` and returns the UIDs, ascending and
    /// without duplicates.
    ///
    /// Nothing is sent for a folder the server reported as empty, because
    /// some servers answer `1:*` on an empty folder with an error.
    ///
    /// # Errors
    ///
    /// [`ImapError::NoFolderExamined`], [`ImapError::CommandRefused`], and
    /// the session-level errors.
    async fn list_uids(&mut self) -> Result<Vec<SourceUid>, ImapError> {
        const VERB: &str = "FETCH";
        if self.require_examined()? == Some(0) {
            return Ok(Vec::new());
        }
        let everything = SequenceSet::from(Sequence::Range(SeqOrUid::Value(NonZeroU32::MIN), SeqOrUid::Asterisk));
        let body = fetch_command(everything, vec![MessageDataItemName::Uid]);
        // A folder can hold millions of messages. Each response is reduced
        // to its UID as it arrives, so memory grows by a few bytes per
        // message and not by a typed response per message.
        let mut uids: BTreeSet<SourceUid> = BTreeSet::new();
        let mut keep_uid = |data: Data<'static>| {
            if let Data::Fetch { items, .. } = data {
                uids.extend(FetchFields::from_typed(items).source_uid());
            }
        };
        let exchange = self
            .driver
            .run_streaming(body, Wait::ListingIdle, Some(&mut keep_uid))
            .await?;
        require_ok(VERB, &exchange)?;
        uids.extend(
            self.recover_fetches(VERB, exchange.rejected)
                .iter()
                .filter_map(FetchFields::source_uid),
        );
        Ok(uids.into_iter().collect())
    }

    /// Runs `UID FETCH <uids> (UID FLAGS INTERNALDATE RFC822.SIZE)`.
    ///
    /// Consecutive UIDs are sent as ranges to keep the command short.
    /// Responses for UIDs that were not asked for (other clients' flag
    /// changes) are ignored. A response the strict parser rejects is
    /// recovered by the tolerant one where possible; either way a quirk is
    /// recorded and the other messages of the batch are unaffected (LG-2).
    ///
    /// # Errors
    ///
    /// [`ImapError::NoFolderExamined`], [`ImapError::CommandRefused`], and
    /// the session-level errors. An empty `uids` sends nothing.
    async fn fetch_metadata(&mut self, uids: &[SourceUid]) -> Result<Vec<MessageMetadata>, ImapError> {
        const VERB: &str = "FETCH";
        self.require_examined()?;
        let wanted: BTreeSet<SourceUid> = uids.iter().copied().collect();
        let Some(set) = uid_set(&wanted) else {
            return Ok(Vec::new());
        };
        let items = vec![
            MessageDataItemName::Uid,
            MessageDataItemName::Flags,
            MessageDataItemName::InternalDate,
            MessageDataItemName::Rfc822Size,
        ];
        let exchange = self.driver.run(fetch_command(set, items), Wait::Total).await?;
        require_ok(VERB, &exchange)?;
        let mut found: Vec<MessageMetadata> = Vec::new();
        for fields in self.fetch_fields(VERB, exchange) {
            let Some(uid) = fields.source_uid().filter(|uid| wanted.contains(uid)) else {
                continue;
            };
            // A server may describe a message twice (an unsolicited flag
            // update next to the answer). The later response is newer.
            found.retain(|message| message.uid != uid);
            found.push(fields.metadata(uid, self.driver.quirks()));
        }
        found.sort_by_key(|message| message.uid);
        Ok(found)
    }

    /// Runs `UID FETCH <uid> (UID FLAGS INTERNALDATE RFC822.SIZE
    /// BODY.PEEK[])`.
    ///
    /// `PEEK` asks the server not to mark the message as read (IM-2). The
    /// bytes come from the response's literal by its length and are not
    /// interpreted in any way (LG-3). If `RFC822.SIZE` disagrees with the
    /// number of bytes received, the bytes win and a quirk records the
    /// mismatch (LG-4).
    ///
    /// # Errors
    ///
    /// All of these concern this one message and leave the session usable:
    /// [`ImapError::MessageTooLarge`] if it exceeds the ceiling,
    /// [`ImapError::MessageUnavailable`] if the server returned nothing,
    /// `NIL`, or something unreadable, and [`ImapError::MessageRefused`]
    /// if the server answered `NO` or `BAD`. Also
    /// [`ImapError::NoFolderExamined`] and the session-level errors.
    async fn fetch_message(&mut self, uid: SourceUid) -> Result<FetchedMessage, ImapError> {
        const VERB: &str = "FETCH";
        self.require_examined()?;
        let limit_bytes = self.driver.options().max_message_bytes;
        let items = vec![
            MessageDataItemName::Uid,
            MessageDataItemName::Flags,
            MessageDataItemName::InternalDate,
            MessageDataItemName::Rfc822Size,
            MessageDataItemName::BodyExt {
                section: None,
                partial: None,
                peek: true,
            },
        ];
        let set = SequenceSet::from(Sequence::Single(SeqOrUid::Value(nonzero(uid.get()))));
        let exchange = self.driver.run(fetch_command(set, items), Wait::BodyIdle).await?;
        if exchange.completion.kind != CompletionKind::Ok {
            return Err(ImapError::MessageRefused {
                uid,
                text: exchange.completion.text,
            });
        }
        let oversized = exchange.oversized > 0;
        let unreadable_before = exchange.rejected.len();
        let mut all = self.fetch_fields(VERB, exchange);
        let unreadable = unreadable_before > all.iter().filter(|fields| fields.recovered).count();

        let has_body = |fields: &FetchFields| fields.body != RawBody::Absent;
        let chosen = match all
            .iter()
            .position(|fields| has_body(fields) && fields.source_uid() == Some(uid))
        {
            Some(index) => Some(index),
            // A response with a body but no UID at all. Only one message
            // was asked for, so it can only be that one, provided there is
            // exactly one such response.
            None => {
                let mut anonymous = all
                    .iter()
                    .enumerate()
                    .filter(|(_, fields)| has_body(fields) && fields.uid.is_none());
                match (anonymous.next(), anonymous.next()) {
                    (Some((index, _)), None) => {
                        self.driver.quirks().record(Quirk::FetchWithoutUid { requested: uid });
                        Some(index)
                    }
                    _ => None,
                }
            }
        };
        let Some(index) = chosen else {
            return Err(if oversized {
                ImapError::MessageTooLarge { uid, limit_bytes }
            } else if unreadable {
                ImapError::MessageUnavailable {
                    uid,
                    problem: MessageProblem::Unreadable,
                }
            } else {
                ImapError::MessageUnavailable {
                    uid,
                    problem: MessageProblem::NotReturned,
                }
            });
        };
        // The response is taken out of the list so that the message bytes
        // are moved to the caller, not copied.
        let mut fields = all.swap_remove(index);
        let metadata = fields.metadata(uid, self.driver.quirks());
        let bytes = match std::mem::take(&mut fields.body) {
            RawBody::Bytes(bytes) => bytes,
            RawBody::Nil | RawBody::Absent => {
                return Err(ImapError::MessageUnavailable {
                    uid,
                    problem: MessageProblem::BodyNil,
                });
            }
        };
        let actual = bytes.len() as u64;
        if actual > limit_bytes {
            return Err(ImapError::MessageTooLarge { uid, limit_bytes });
        }
        if let Some(announced) = metadata.announced_size.filter(|announced| *announced != actual) {
            self.driver
                .quirks()
                .record(Quirk::SizeMismatch { uid, announced, actual });
        }
        Ok(FetchedMessage { metadata, bytes })
    }

    /// Sends `NOOP`.
    ///
    /// # Errors
    ///
    /// [`ImapError::CommandRefused`] and the session-level errors.
    async fn keepalive(&mut self) -> Result<(), ImapError> {
        let exchange = self.driver.run(CommandBody::Noop, Wait::Total).await?;
        for raw in &exchange.rejected {
            record_unusable(&mut self.driver, "NOOP", raw);
        }
        require_ok("NOOP", &exchange)
    }

    fn take_quirks(&mut self) -> QuirkReport {
        self.driver.quirks().take()
    }
}

impl ReadOnlySession {
    /// Asks for the namespaces if the server advertises `NAMESPACE`.
    /// A refusal is recorded and treated like a server without the
    /// extension (LG-1).
    async fn namespaces(&mut self) -> Result<Option<Namespaces>, ImapError> {
        if !self.capabilities.has("NAMESPACE") {
            return Ok(None);
        }
        let exchange = self.driver.run(CommandBody::Namespace, Wait::Total).await?;
        for raw in &exchange.rejected {
            record_unusable(&mut self.driver, "NAMESPACE", raw);
        }
        let found = exchange.data.into_iter().find_map(|data| match data {
            Data::Namespace {
                personal,
                other,
                shared,
            } => {
                let convert = |entries: Vec<imap_types::extensions::namespace::Namespace<'_>>| -> Vec<NamespaceEntry> {
                    entries
                        .into_iter()
                        .map(|entry| NamespaceEntry {
                            prefix: entry.prefix.as_ref().to_vec(),
                            delimiter: entry.delimiter.map(|delimiter| delimiter.inner()),
                        })
                        .collect()
                };
                Some(Namespaces {
                    personal: convert(personal),
                    other_users: convert(other),
                    shared: convert(shared),
                })
            }
            _ => None,
        });
        if exchange.completion.kind != CompletionKind::Ok || found.is_none() {
            self.driver.quirks().record(Quirk::NamespaceUnavailable);
            return Ok(None);
        }
        Ok(found)
    }

    /// Runs `XLIST "" "*"` and returns its entries. The strict parser does
    /// not know XLIST, so every line arrives as rejected bytes and is read
    /// by the tolerant parser. A refusal yields no entries.
    async fn xlist(&mut self) -> Result<Vec<ListEntry>, ImapError> {
        const VERB: &str = "XLIST";
        let exchange = self.driver.run_raw(XLIST_ALL, Wait::ListingIdle).await?;
        let mut entries = Vec::new();
        for raw in exchange.rejected {
            match lenient::parse(&raw) {
                Some(Lenient::List(list)) if list.kind == ListKind::Xlist => entries.push(entry_from_lenient(list)),
                _ => record_unusable(&mut self.driver, VERB, &raw),
            }
        }
        Ok(entries)
    }
}

/// Sends `CAPABILITY` and returns the list, or `previous` (with a quirk) if
/// the server does not answer usefully.
async fn request_capabilities(driver: &mut Driver, previous: Capabilities) -> Result<Capabilities, ImapError> {
    let exchange = driver.run(CommandBody::Capability, Wait::Total).await?;
    match capabilities_in(&exchange) {
        Some(capabilities) if exchange.completion.kind == CompletionKind::Ok => Ok(capabilities),
        _ => {
            driver.quirks().record(Quirk::CapabilityUnavailable {
                text: exchange.completion.text,
            });
            Ok(previous)
        }
    }
}

/// The most recent capability list anywhere in an exchange: a `CAPABILITY`
/// response, or a `[CAPABILITY ...]` code on an untagged or tagged status.
fn capabilities_in(exchange: &Exchange) -> Option<Capabilities> {
    let from_code = |code: &Option<Code<'_>>| match code {
        Some(Code::Capability(list)) => Some(Capabilities::from_names(list.as_ref().iter().map(ToString::to_string))),
        _ => None,
    };
    from_code(&exchange.completion.code)
        .or_else(|| {
            exchange.data.iter().rev().find_map(|data| match data {
                Data::Capability(list) => Some(Capabilities::from_names(list.as_ref().iter().map(ToString::to_string))),
                _ => None,
            })
        })
        .or_else(|| {
            exchange
                .statuses
                .iter()
                .rev()
                .find_map(|status| from_code(&status.code))
        })
}

async fn logout(driver: &mut Driver) -> Result<(), ImapError> {
    let outcome = driver.run(CommandBody::Logout, Wait::Total).await;
    driver.close().await;
    match outcome {
        // The server may close the connection straight after BYE, without
        // the tagged OK. The goodbye was said either way.
        Ok(_) | Err(ImapError::ServerBye { .. } | ImapError::ConnectionClosed { .. }) => Ok(()),
        Err(error) => Err(error),
    }
}

fn require_ok(verb: &'static str, exchange: &Exchange) -> Result<(), ImapError> {
    if exchange.completion.kind == CompletionKind::Ok {
        Ok(())
    } else {
        Err(ImapError::CommandRefused {
            verb,
            text: exchange.completion.text.clone(),
        })
    }
}

/// Records a quirk for a rejected response that nothing could use.
pub(super) fn record_unusable(driver: &mut Driver, verb: &'static str, raw: &[u8]) {
    let excerpt = excerpt(raw);
    let mut words = raw.split(|&b| b == b' ').filter(|word| !word.is_empty()).skip(1);
    let (second, third) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    let quirk = if third.eq_ignore_ascii_case(b"FETCH") {
        Quirk::FetchUnreadable { excerpt }
    } else if second.eq_ignore_ascii_case(b"LIST") || second.eq_ignore_ascii_case(b"XLIST") {
        Quirk::FolderLineUnreadable { excerpt }
    } else {
        Quirk::UnrecognisedResponse { during: verb, excerpt }
    };
    driver.quirks().record(quirk);
}

/// Builds the mailbox argument for a wire name (IM-4, IM-5).
///
/// CR, LF and NUL are refused before the library sees the name. The library
/// then sends the bytes as an atom or a quoted string when they allow it and
/// as a literal otherwise, so a Latin-1 name goes out byte for byte.
pub(super) fn mailbox_argument(folder: &FolderWireName) -> Result<Mailbox<'static>, ImapError> {
    check_sendable("folder name", folder.as_bytes())?;
    Mailbox::try_from(folder.as_bytes().to_vec()).map_err(|_| ImapError::InvalidParameter {
        what: "folder name",
        reason: UNSENDABLE,
    })
}

/// The wire bytes of a mailbox name in a typed response.
fn mailbox_bytes(mailbox: &Mailbox<'_>) -> Vec<u8> {
    match mailbox {
        Mailbox::Inbox => b"INBOX".to_vec(),
        Mailbox::Other(other) => other.as_ref().to_vec(),
    }
}

fn entry_from_lenient(list: LenientList) -> ListEntry {
    ListEntry {
        attributes: list
            .attributes
            .into_iter()
            .filter_map(|attribute| String::from_utf8(attribute).ok())
            .collect(),
        // A delimiter is one byte on the wire. A non-ASCII one is read as
        // Latin-1; no server is known to use one.
        delimiter: list.delimiter.map(char::from),
        name: list.name,
    }
}

/// A `UID FETCH` of the given items.
fn fetch_command(set: SequenceSet, items: Vec<MessageDataItemName<'static>>) -> CommandBody<'static> {
    CommandBody::Fetch {
        sequence_set: set,
        macro_or_item_names: items.into(),
        uid: true,
    }
}

/// The UIDs as an IMAP sequence set, with runs of consecutive UIDs written
/// as ranges. `None` for an empty set.
fn uid_set(uids: &BTreeSet<SourceUid>) -> Option<SequenceSet> {
    let mut sequences: Vec<Sequence> = Vec::new();
    let mut run: Option<(u32, u32)> = None;
    let mut close = |run: (u32, u32)| {
        let (first, last) = (SeqOrUid::Value(nonzero(run.0)), SeqOrUid::Value(nonzero(run.1)));
        sequences.push(if run.0 == run.1 {
            Sequence::Single(first)
        } else {
            Sequence::Range(first, last)
        });
    };
    for uid in uids {
        let value = uid.get();
        run = match run {
            Some((first, last)) if last.checked_add(1) == Some(value) => Some((first, value)),
            Some(finished) => {
                close(finished);
                Some((value, value))
            }
            None => Some((value, value)),
        };
    }
    if let Some(finished) = run {
        close(finished);
    }
    SequenceSet::try_from(sequences).ok()
}

/// A UID as the library's number type. UIDs are never zero, so the
/// fallback is never taken.
fn nonzero(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap_or(NonZeroU32::MIN)
}
