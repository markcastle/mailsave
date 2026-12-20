//! The pipeline itself: from an account to a signed-in, read-only session.
//!
//! [`Connector`] walks the phases of a connection in order and stops at the
//! first that fails. See the module documentation for the phases and the
//! rules.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::time::timeout;

use crate::accounts::{Account, AccountServiceError, ConnectionPhase};
use crate::credentials::Secret;
use crate::imap::{
    Credentials, DestinationSession, GreetingMode, ImapConnection, MechanismChoice, ReadOnlySession, SessionOptions,
    session::{Greeting, SignIn},
};
use crate::security::{SecurityProfile, TlsWrapping, Transport};
use crate::tls::{self, LegacyDiagnosis, MailStream, Negotiated, TlsBackends};

use super::failure::{ConnectionCause, ConnectionFailure, connect_cause};
use super::network::Network;

/// Time limits and session settings for one connection attempt.
///
/// The defaults are the specification's (RL-5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectOptions {
    /// Time allowed to look the host name up, and again to open the TCP
    /// connection, trying every address the name has (default 15 s).
    pub connect_timeout: Duration,
    /// Time allowed for the TLS handshake, including the `STARTTLS`
    /// exchange before it (default 30 s, the limit for sign-in commands).
    pub secure_timeout: Duration,
    /// Limits and timeouts of the IMAP session. Its
    /// [`SessionOptions::greeting`] is set by the pipeline, whatever is
    /// given here: only the pipeline knows whether `STARTTLS` consumed the
    /// greeting.
    pub session: SessionOptions,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            secure_timeout: Duration::from_secs(30),
            session: SessionOptions::default(),
        }
    }
}

/// A connection that reached the end of the TLS phase: secured as the
/// account's profile asks, with nothing sent over it yet.
pub struct Secured {
    /// The stream, ready for IMAP.
    pub stream: Box<dyn MailStream>,
    /// What was negotiated.
    pub negotiated: Negotiated,
    /// The address that accepted the connection.
    pub address: SocketAddr,
}

impl std::fmt::Debug for Secured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secured")
            .field("negotiated", &self.negotiated)
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

/// A signed-in session and how it was reached. The session can only read
/// unless it was asked for as a destination
/// ([`Connector::sign_in_destination`]).
#[derive(Debug)]
pub struct SignedIn<S = ReadOnlySession> {
    /// The session. It refuses every command that could change the mailbox.
    pub session: S,
    /// The security the connection uses, for plans and reports (SEC-5).
    pub negotiated: Negotiated,
    /// The address that accepted the connection.
    pub address: SocketAddr,
    /// What the server said first. Its text is empty after `STARTTLS`,
    /// where the greeting is read and discarded before encryption starts.
    pub greeting: Greeting,
    /// How the session was signed in.
    pub sign_in: SignIn,
    /// The sign-in mechanisms the server offered before sign-in, in upper
    /// case. Servers stop listing them once a session is signed in.
    pub offered_mechanisms: Vec<String>,
}

/// Connects accounts. Cheap to build: it only borrows its parts.
pub struct Connector<'a, N> {
    network: &'a N,
    tls: &'a TlsBackends,
    options: ConnectOptions,
}

impl<N> std::fmt::Debug for Connector<'_, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connector")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl<'a, N: Network> Connector<'a, N> {
    /// A connector over `network` that secures connections with `tls`.
    #[must_use]
    pub fn new(network: &'a N, tls: &'a TlsBackends, options: ConnectOptions) -> Self {
        Self { network, tls, options }
    }

    /// The options in use.
    #[must_use]
    pub fn options(&self) -> &ConnectOptions {
        &self.options
    }

    /// Phases DNS and TCP: finds the server and opens a connection.
    async fn open(&self, account: &Account) -> Result<(Box<dyn MailStream>, SocketAddr), ConnectionFailure> {
        let host = account.host();
        let port = account.port();
        let limit = self.options.connect_timeout;
        let fail = ConnectionFailure::new;

        let addresses = match host.ip_address() {
            Some(address) => vec![SocketAddr::new(address, port)],
            None => match timeout(limit, self.network.resolve(host, port)).await {
                Ok(Ok(addresses)) => addresses,
                Ok(Err(error)) => {
                    return Err(fail(
                        ConnectionPhase::Dns,
                        ConnectionCause::HostNotFound {
                            host: host.to_string(),
                            detail: error.to_string(),
                        },
                    ));
                }
                Err(_) => {
                    return Err(fail(
                        ConnectionPhase::Dns,
                        ConnectionCause::LookupTimedOut {
                            host: host.to_string(),
                            seconds: limit.as_secs(),
                        },
                    ));
                }
            },
        };
        if addresses.is_empty() {
            return Err(fail(
                ConnectionPhase::Dns,
                ConnectionCause::NoAddress { host: host.to_string() },
            ));
        }

        // A name can have several addresses (IPv6 and IPv4, or several
        // servers). They are tried in order within one time limit; the
        // error of the last one tried is the one reported.
        let endpoint = endpoint(account);
        let attempt = async {
            // Replaced by the first real error: the list is not empty.
            let mut last = io::Error::other("no address was tried");
            for address in &addresses {
                match self.network.connect(*address).await {
                    Ok(stream) => return Ok((stream, *address)),
                    Err(error) => last = error,
                }
            }
            Err(last)
        };
        match timeout(limit, attempt).await {
            Ok(Ok(connected)) => Ok(connected),
            Ok(Err(error)) => Err(fail(ConnectionPhase::Tcp, connect_cause(endpoint, &error))),
            Err(_) => Err(fail(
                ConnectionPhase::Tcp,
                ConnectionCause::ConnectTimedOut {
                    address: endpoint,
                    seconds: limit.as_secs(),
                },
            )),
        }
    }

    /// Phases DNS, TCP and TLS: a connection secured exactly as the
    /// account's security profile says, with no credentials sent.
    ///
    /// One attempt is made. On a TLS failure the error names the profile
    /// that would work ([`ConnectionFailure::suggestion`]) and carries the
    /// server's certificate when there is one; nothing is retried (SEC-1).
    ///
    /// # Errors
    ///
    /// A [`ConnectionFailure`] at [`ConnectionPhase::Dns`],
    /// [`ConnectionPhase::Tcp`] or [`ConnectionPhase::Tls`].
    pub async fn secure(&self, account: &Account) -> Result<Secured, ConnectionFailure> {
        let (stream, address) = self.open(account).await?;
        let profile = account.security();
        let limit = self.options.secure_timeout;
        match timeout(limit, tls::connect(self.tls, stream, account.host(), profile)).await {
            Ok(Ok(connected)) => Ok(Secured {
                stream: connected.stream,
                negotiated: connected.negotiated,
                address,
            }),
            Ok(Err(error)) => Err(ConnectionFailure::tls(error, profile)),
            Err(_) => Err(ConnectionFailure::new(
                ConnectionPhase::Tls,
                ConnectionCause::TlsTimedOut {
                    seconds: limit.as_secs(),
                },
            )),
        }
    }

    /// Every phase up to and including sign-in: a read-only session.
    ///
    /// `secret` is asked for the account's password only when the sign-in
    /// phase is reached and the server did not sign the connection in
    /// itself, so a failure in an earlier phase never unlocks a keyring or
    /// prompts anyone. The password lives until the sign-in has been
    /// answered and is then wiped.
    ///
    /// The sign-in mechanism is chosen knowing whether the link is
    /// encrypted: on an unencrypted one `CRAM-MD5` is preferred when the
    /// server offers it (SEC-8).
    ///
    /// # Errors
    ///
    /// A [`ConnectionFailure`] naming the phase. A Microsoft 365 account
    /// fails at [`ConnectionPhase::Authentication`] with
    /// [`ConnectionCause::MicrosoftSignInNotAvailable`] until that sign-in
    /// exists.
    pub async fn sign_in<F>(&self, account: &Account, secret: F) -> Result<SignedIn, ConnectionFailure>
    where
        F: FnOnce() -> Result<Secret, AccountServiceError>,
    {
        self.sign_in_as(account, secret, ImapConnection::into_read_only_session)
            .await
    }

    /// Every phase up to and including sign-in, for an account that mail
    /// is restored or migrated **to**: a session that can read, create
    /// folders and append messages, and nothing else (IM-11).
    ///
    /// Everything else is as [`Connector::sign_in`]: one attempt, with the
    /// account's own security profile.
    ///
    /// # Errors
    ///
    /// As [`Connector::sign_in`].
    pub async fn sign_in_destination<F>(
        &self,
        account: &Account,
        secret: F,
    ) -> Result<SignedIn<DestinationSession>, ConnectionFailure>
    where
        F: FnOnce() -> Result<Secret, AccountServiceError>,
    {
        self.sign_in_as(account, secret, ImapConnection::into_destination_session)
            .await
    }

    /// The phases up to sign-in, then `into_session` decides what the
    /// signed-in connection may be used for.
    async fn sign_in_as<F, S>(
        &self,
        account: &Account,
        secret: F,
        into_session: fn(ImapConnection) -> Result<S, crate::imap::ImapError>,
    ) -> Result<SignedIn<S>, ConnectionFailure>
    where
        F: FnOnce() -> Result<Secret, AccountServiceError>,
    {
        let Secured {
            stream,
            negotiated,
            address,
        } = self.secure(account).await?;

        // After STARTTLS the greeting has been read (and thrown away, as
        // nothing said before encryption is trusted), so the IMAP layer
        // must not wait for one.
        let mut options = self.options.session.clone();
        options.greeting = if negotiated.transport == Transport::StartTls {
            GreetingMode::AlreadyConsumed
        } else {
            GreetingMode::Expect
        };
        let mut connection = match ImapConnection::open(stream, options).await {
            Ok(connection) => connection,
            Err(error) => {
                let phase = if error.is_greeting_failure() {
                    ConnectionPhase::Greeting
                } else {
                    ConnectionPhase::Capabilities
                };
                return Err(ConnectionFailure::imap(phase, error).after(&negotiated));
            }
        };
        let greeting = connection.greeting().clone();
        let offered_mechanisms: Vec<String> = connection
            .capabilities()
            .auth_mechanisms()
            .into_iter()
            .map(str::to_owned)
            .collect();

        let stopped = |cause| ConnectionFailure::new(ConnectionPhase::Authentication, cause).after(&negotiated);
        if account.auth().is_oauth() {
            say_goodbye(&mut connection).await;
            return Err(stopped(ConnectionCause::MicrosoftSignInNotAvailable));
        }
        let secret = if greeting.preauthenticated {
            // The server signed the connection in by itself; no password
            // will be sent, so none is fetched.
            Secret::new(String::new())
        } else {
            match secret() {
                Ok(secret) => secret,
                Err(error) => {
                    say_goodbye(&mut connection).await;
                    return Err(stopped(ConnectionCause::Secret(error)));
                }
            }
        };
        let credentials = Credentials::Password {
            username: account.username(),
            password: secret.expose(),
        };
        let choice = MechanismChoice::Auto {
            link_encrypted: negotiated.tls.is_some(),
        };
        let sign_in = match connection.authenticate(&credentials, choice).await {
            Ok(sign_in) => sign_in,
            Err(error) => {
                say_goodbye(&mut connection).await;
                return Err(stopped(ConnectionCause::Imap(error)));
            }
        };
        drop(secret);
        let session = into_session(connection).map_err(|error| stopped(ConnectionCause::Imap(error)))?;
        Ok(SignedIn {
            session,
            negotiated,
            address,
            greeting,
            sign_in,
            offered_mechanisms,
        })
    }

    /// **Opt-in diagnostic.** Phases DNS and TCP, then one handshake with
    /// the Legacy TLS settings to learn what an old server supports
    /// ([`tls::diagnose_with_legacy_tls`]).
    ///
    /// Nothing calls this automatically: it exists for an explicit
    /// "Diagnose" action after a failed connection test. It sends no
    /// credentials, never returns a usable connection, and does not change
    /// the account. The person should be told that it contacts the server
    /// with the weaker settings.
    ///
    /// A Plaintext account has no TLS setting of its own, so the port
    /// decides: `STARTTLS` on 143, implicit TLS on any other port.
    ///
    /// # Errors
    ///
    /// A [`ConnectionFailure`] at DNS, TCP or TLS. It never carries a
    /// profile suggestion.
    pub async fn diagnose_legacy_tls(&self, account: &Account) -> Result<LegacyDiagnosis, ConnectionFailure> {
        let (stream, _) = self.open(account).await?;
        let wrapping = match *account.security() {
            SecurityProfile::Strict { wrapping }
            | SecurityProfile::Pinned { wrapping, .. }
            | SecurityProfile::LegacyTls { wrapping, .. } => wrapping,
            SecurityProfile::Plaintext { .. } => TlsWrapping::default_for_port(account.port()),
        };
        let limit = self.options.secure_timeout;
        let handshake = tls::diagnose_with_legacy_tls(self.tls, stream, account.host(), wrapping);
        match timeout(limit, handshake).await {
            Ok(Ok(diagnosis)) => Ok(diagnosis),
            Ok(Err(error)) => Err(ConnectionFailure::new(
                ConnectionPhase::Tls,
                ConnectionCause::Tls(error),
            )),
            Err(_) => Err(ConnectionFailure::new(
                ConnectionPhase::Tls,
                ConnectionCause::TlsTimedOut {
                    seconds: limit.as_secs(),
                },
            )),
        }
    }
}

/// Sends `LOGOUT` on a connection that will not be used. Best effort: the
/// failure being reported is the one that matters.
async fn say_goodbye(connection: &mut ImapConnection) {
    let _ = connection.logout().await;
}

/// `host:port` as people write it, with brackets around an IPv6 address.
pub(crate) fn endpoint(account: &Account) -> String {
    match account.host().ip_address() {
        Some(address) => SocketAddr::new(address, account.port()).to_string(),
        None => format!("{}:{}", account.host(), account.port()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::SystemNetwork;

    #[test]
    fn the_defaults_are_the_specification_timeouts() {
        let options = ConnectOptions::default();
        assert_eq!(options.connect_timeout, Duration::from_secs(15));
        assert_eq!(options.secure_timeout, Duration::from_secs(30));
        assert_eq!(options.session, SessionOptions::default());
    }

    #[tokio::test]
    async fn debug_output_names_the_parts_without_the_stream() {
        let tls = TlsBackends::new().unwrap();
        let connector = Connector::new(&SystemNetwork, &tls, ConnectOptions::default());
        assert_eq!(connector.options(), &ConnectOptions::default());
        assert!(format!("{connector:?}").starts_with("Connector { options: "));

        let (client, _server) = tokio::io::duplex(64);
        let secured = Secured {
            stream: Box::new(client),
            negotiated: Negotiated {
                profile: crate::security::SecurityProfileKind::Plaintext,
                transport: Transport::Plaintext,
                tls: None,
            },
            address: SocketAddr::from(([127, 0, 0, 1], 143)),
        };
        let shown = format!("{secured:?}");
        assert!(
            shown.contains("Plaintext") && shown.contains("127.0.0.1:143"),
            "{shown}"
        );
    }
}
