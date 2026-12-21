//! The source of a backup: a way to get a signed-in, read-only session,
//! again and again.
//!
//! A backup outlives its connections. When one drops, the engine asks for
//! another and carries on (acceptance test A07). [`SourceConnector`] is
//! that "ask for another": one method that returns a fresh
//! [`SourceSession`] or says why it could not.
//!
//! The real implementation is [`AccountConnector`], which runs the
//! connection pipeline of [`crate::connection`] with the account's own
//! security profile, once per call and never with anything weaker (SEC-1).
//! Tests supply their own to drop connections at chosen moments.
//!
//! A [`SourceSession`] is a [`MailboxReader`] that can also show the
//! commands it sent, so the report can prove the source was only read
//! (A22), and say goodbye.

use std::cell::RefCell;
use std::future::Future;

use crate::accounts::Account;
use crate::accounts::AccountServiceError;
use crate::connection::{
    CommandCount, CommandReport, ConnectionFailure, Connector, Network, SecretSource, SecurityReport, SignedIn,
};
use crate::credentials::Secret;
use crate::imap::{DestinationSession, MailboxReader, ReadOnlySession};

use super::plan::SecurityUsed;
use super::retry::{FailureClass, classify_connection_code};

/// A read-only session with its command record.
pub trait SourceSession: MailboxReader {
    /// The commands sent so far, by name, and whether all of them are ones
    /// a source mailbox allows.
    fn commands(&self) -> CommandReport;

    /// Says goodbye. Best effort: a session that is already gone is not an
    /// error worth reporting.
    fn logout(&mut self) -> impl Future<Output = ()> + Send;
}

impl SourceSession for ReadOnlySession {
    fn commands(&self) -> CommandReport {
        CommandReport::from(self.audit())
    }

    async fn logout(&mut self) {
        let _ = ReadOnlySession::logout(self).await;
    }
}

/// For a destination session the record is judged by the destination's
/// strict rule: reading, `CREATE` and `APPEND` are allowed and nothing
/// else. [`CommandReport::read_only`] then means "kept that rule". The
/// two commands of flag sync (`SELECT`, `STORE`) are violations here; a
/// restore that was asked to sync flags takes them out again itself.
impl SourceSession for DestinationSession {
    fn commands(&self) -> CommandReport {
        let audit = self.audit();
        let mut report = CommandReport::from(audit);
        report.violations = audit
            .destination_violations()
            .iter()
            .map(|entry| entry.verb().to_owned())
            .collect();
        report.read_only = report.violations.is_empty();
        report
    }

    async fn logout(&mut self) {
        let _ = DestinationSession::logout(self).await;
    }
}

/// A session that was just opened, and the security it runs under.
#[derive(Debug)]
pub struct SourceConnection<S> {
    /// The session.
    pub session: S,
    /// The security the connection actually uses (SEC-5).
    pub security: SecurityUsed,
}

/// Why a connection could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectProblem {
    /// The class of the failure, which decides whether it is tried again.
    pub class: FailureClass,
    /// A stable identifier, such as `connection_refused`.
    pub code: String,
    /// What happened, as a sentence.
    pub message: String,
    /// What the person can do about it.
    pub remedy: String,
}

impl From<&ConnectionFailure> for ConnectProblem {
    fn from(failure: &ConnectionFailure) -> Self {
        let code = failure.cause().code();
        Self {
            class: classify_connection_code(code),
            code: code.to_owned(),
            message: capitalised(&format!("{}.", failure.cause())),
            remedy: failure.remedy(),
        }
    }
}

fn capitalised(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

/// Opens sessions to the source of a backup.
///
/// The future is not required to be `Send`: the real connector reads the
/// account's password through a store that is tied to one thread. Drive a
/// backup on one thread (a current-thread runtime), as the connection use
/// cases are.
pub trait SourceConnector {
    /// The kind of session this connector opens.
    type Session: SourceSession;

    /// Opens one new signed-in, read-only session.
    ///
    /// An implementation makes exactly one attempt with the account's own
    /// settings. Retrying is the engine's decision, not the connector's.
    fn connect(&mut self) -> impl Future<Output = Result<SourceConnection<Self::Session>, ConnectProblem>>;
}

/// The real connector: the connection pipeline for one saved account.
///
/// The password is asked for once, on the first connection, and kept in
/// memory (wiped when this value is dropped) for reconnecting, so a person
/// who typed it is not asked again each time a connection drops.
pub struct AccountConnector<'a, N> {
    connector: &'a Connector<'a, N>,
    account: Account,
    secrets: &'a dyn SecretSource,
    remembered: RefCell<Option<Secret>>,
}

impl<N> std::fmt::Debug for AccountConnector<'_, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountConnector")
            .field("account", &self.account.id())
            .finish_non_exhaustive()
    }
}

impl<'a, N: Network> AccountConnector<'a, N> {
    /// A connector for `account` over `connector`, taking the password
    /// from `secrets`.
    #[must_use]
    pub fn new(connector: &'a Connector<'a, N>, account: Account, secrets: &'a dyn SecretSource) -> Self {
        Self {
            connector,
            account,
            secrets,
            remembered: RefCell::new(None),
        }
    }
}

impl<N> AccountConnector<'_, N> {
    /// The password: the remembered one, or a fresh one from the source.
    fn secret(&self) -> Result<Secret, AccountServiceError> {
        if let Some(secret) = self.remembered.borrow().as_ref() {
            return Ok(Secret::new(secret.expose().to_owned()));
        }
        let secret = self.secrets.secret_for(&self.account)?;
        *self.remembered.borrow_mut() = Some(Secret::new(secret.expose().to_owned()));
        Ok(secret)
    }

    fn connection<S>(
        &self,
        signed_in: Result<SignedIn<S>, ConnectionFailure>,
    ) -> Result<SourceConnection<S>, ConnectProblem> {
        match signed_in {
            Ok(signed_in) => Ok(SourceConnection {
                session: signed_in.session,
                security: SecurityUsed::from(&SecurityReport::from(&signed_in.negotiated)),
            }),
            Err(failure) => {
                let problem = ConnectProblem::from(&failure);
                if problem.class == FailureClass::Auth {
                    // A password the server refused is not offered again.
                    self.remembered.borrow_mut().take();
                }
                Err(problem)
            }
        }
    }
}

impl<N: Network> SourceConnector for AccountConnector<'_, N> {
    type Session = ReadOnlySession;

    async fn connect(&mut self) -> Result<SourceConnection<ReadOnlySession>, ConnectProblem> {
        let signed_in = self.connector.sign_in(&self.account, || self.secret()).await;
        self.connection(signed_in)
    }
}

/// The connector for the destination of a restore: the same pipeline and
/// the same password handling as [`AccountConnector`], but the session it
/// opens may also create folders and append messages
/// ([`DestinationSession`]). It is a separate type so that a source can
/// never be opened for writing by passing the wrong value.
#[derive(Debug)]
pub struct DestinationAccountConnector<'a, N>(AccountConnector<'a, N>);

impl<'a, N: Network> DestinationAccountConnector<'a, N> {
    /// A connector for the destination `account` over `connector`, taking
    /// the password from `secrets`.
    #[must_use]
    pub fn new(connector: &'a Connector<'a, N>, account: Account, secrets: &'a dyn SecretSource) -> Self {
        Self(AccountConnector::new(connector, account, secrets))
    }
}

impl<N: Network> SourceConnector for DestinationAccountConnector<'_, N> {
    type Session = DestinationSession;

    async fn connect(&mut self) -> Result<SourceConnection<DestinationSession>, ConnectProblem> {
        let inner = &self.0;
        let signed_in = inner
            .connector
            .sign_in_destination(&inner.account, || inner.secret())
            .await;
        inner.connection(signed_in)
    }
}

/// Adds the commands of one session to a running total.
pub(crate) fn merge_commands(total: &mut CommandReport, more: CommandReport) {
    for entry in more.sent {
        match total.sent.iter_mut().find(|known| known.command == entry.command) {
            Some(known) => known.count += entry.count,
            None => total.sent.push(CommandCount {
                command: entry.command,
                count: entry.count,
            }),
        }
    }
    total.violations.extend(more.violations);
    total.read_only = total.violations.is_empty();
}

/// A command record with nothing in it.
pub(crate) fn no_commands() -> CommandReport {
    CommandReport {
        sent: Vec::new(),
        read_only: true,
        violations: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_records_of_several_sessions_add_up_and_keep_violations() {
        let mut total = no_commands();
        merge_commands(
            &mut total,
            CommandReport {
                sent: vec![
                    CommandCount {
                        command: "LOGIN".into(),
                        count: 1,
                    },
                    CommandCount {
                        command: "UID FETCH".into(),
                        count: 5,
                    },
                ],
                read_only: true,
                violations: vec![],
            },
        );
        merge_commands(
            &mut total,
            CommandReport {
                sent: vec![
                    CommandCount {
                        command: "UID FETCH".into(),
                        count: 2,
                    },
                    CommandCount {
                        command: "STORE".into(),
                        count: 1,
                    },
                ],
                read_only: false,
                violations: vec!["STORE".into()],
            },
        );
        assert_eq!(total.sent.len(), 3);
        assert_eq!(total.sent[1].count, 7);
        assert!(!total.read_only);
        assert_eq!(total.violations, ["STORE"]);
    }

    #[test]
    fn sentences_start_with_a_capital() {
        assert_eq!(capitalised("the server said no."), "The server said no.");
        assert_eq!(capitalised(""), "");
    }
}
