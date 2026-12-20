//! Signing in: which mechanism to use and what to send for it.
//!
//! The specification (SEC-8) asks for `LOGIN`, `AUTHENTICATE PLAIN`,
//! `XOAUTH2` and, if possible, `CRAM-MD5`. This module holds the parts of
//! that which are pure logic: the credentials type, the choice of mechanism
//! from what the server advertises, and the bytes each SASL mechanism sends.
//! The session code in [`super::session`] does the talking.
//!
//! # How secrets are handled
//!
//! - [`Credentials`] borrows the user name and secret for the length of one
//!   sign-in call. Nothing in the adapter stores them.
//! - Its `Debug` output never contains the secret.
//! - Every value is checked before use: CR, LF and NUL are refused
//!   everywhere (IM-5), and the SASL separators are refused where they
//!   would change the meaning of the message.
//! - The secret is copied into the command the protocol library encodes and
//!   that copy is dropped as soon as the command is sent. Rust gives no way
//!   to erase the library's buffers, so the memory is freed, not zeroed.
//!
//! Getting an OAuth access token is not done here. A later milestone
//! obtains it; this module only knows how to present it with `XOAUTH2`.

use std::fmt;

use md5::{Digest, Md5};

use super::capability::Capabilities;
use super::error::ImapError;

/// What to sign in with. Borrowed from the caller for one call.
#[derive(Clone, Copy)]
pub enum Credentials<'a> {
    /// A user name and a password or app password.
    Password {
        /// The login name.
        username: &'a str,
        /// The password. Never stored or logged by the adapter.
        password: &'a str,
    },
    /// A user name and an OAuth 2.0 access token, presented with `XOAUTH2`.
    OAuthToken {
        /// The mailbox the token is for, usually an email address.
        username: &'a str,
        /// The access token. Never stored or logged by the adapter.
        access_token: &'a str,
    },
}

impl Credentials<'_> {
    /// The login name.
    #[must_use]
    pub fn username(&self) -> &str {
        match self {
            Self::Password { username, .. } | Self::OAuthToken { username, .. } => username,
        }
    }

    fn secret(&self) -> &str {
        match self {
            Self::Password { password, .. } => password,
            Self::OAuthToken { access_token, .. } => access_token,
        }
    }

    /// Checks that the values can be sent at all (IM-5).
    ///
    /// # Errors
    ///
    /// [`ImapError::InvalidParameter`] if the user name is empty, or either
    /// value contains CR, LF or NUL. Nothing has been sent.
    pub(crate) fn validate(&self) -> Result<(), ImapError> {
        if self.username().is_empty() {
            return Err(ImapError::InvalidParameter {
                what: "user name",
                reason: "it is empty",
            });
        }
        check_sendable("user name", self.username().as_bytes())?;
        let what = match self {
            Self::Password { .. } => "password",
            Self::OAuthToken { .. } => "access token",
        };
        check_sendable(what, self.secret().as_bytes())
    }
}

impl fmt::Debug for Credentials<'_> {
    /// Shows the kind and the user name. The secret is never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::Password { .. } => "Password",
            Self::OAuthToken { .. } => "OAuthToken",
        };
        f.debug_struct(kind)
            .field("username", &self.username())
            .field("secret", &"<removed>")
            .finish()
    }
}

/// A way of presenting credentials to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthMechanism {
    /// The `LOGIN` command: user name and password as command arguments.
    Login,
    /// `AUTHENTICATE PLAIN` (RFC 4616): user name and password in one
    /// message.
    Plain,
    /// `AUTHENTICATE CRAM-MD5` (RFC 2195): the password is never sent, only
    /// a keyed hash of the server's challenge. Weak by modern standards, but
    /// the best option on a connection without encryption.
    CramMd5,
    /// `AUTHENTICATE XOAUTH2`: an OAuth 2.0 access token (Microsoft 365,
    /// Gmail).
    XOAuth2,
}

impl AuthMechanism {
    /// The name as it appears on the wire and in messages.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Login => "LOGIN",
            Self::Plain => "PLAIN",
            Self::CramMd5 => "CRAM-MD5",
            Self::XOAuth2 => "XOAUTH2",
        }
    }
}

/// How the mechanism is picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MechanismChoice {
    /// Pick the best mechanism the server advertises for the credentials.
    Auto {
        /// Whether the connection is encrypted. On an unencrypted one,
        /// `CRAM-MD5` is preferred when offered because it does not put the
        /// password on the wire (SEC-8).
        link_encrypted: bool,
    },
    /// Use exactly this mechanism, whatever the server advertises. For
    /// servers whose capability list is wrong.
    Only(AuthMechanism),
}

/// Picks the mechanism for `credentials` on a server advertising
/// `capabilities`.
///
/// With [`MechanismChoice::Auto`]:
///
/// - an OAuth token needs `AUTH=XOAUTH2`; there is no fallback to a password
///   mechanism (specification MS-2);
/// - a password uses `CRAM-MD5` first on an unencrypted link if offered,
///   then `PLAIN` if offered, then the `LOGIN` command unless the server
///   set `LOGINDISABLED`, then `CRAM-MD5`.
///
/// Only one mechanism is ever tried per connection. Trying a second one
/// after a refusal would double the failed sign-ins the server counts, and
/// some servers lock accounts on that.
///
/// # Errors
///
/// [`ImapError::LoginDisabled`] if the server forbids password sign-in and
/// offers nothing else usable, [`ImapError::NoUsableMechanism`] if nothing
/// fits, and [`ImapError::InvalidParameter`] if a forced mechanism does not
/// match the kind of credentials.
pub fn choose_mechanism(
    capabilities: &Capabilities,
    credentials: &Credentials<'_>,
    choice: MechanismChoice,
) -> Result<AuthMechanism, ImapError> {
    let is_token = matches!(credentials, Credentials::OAuthToken { .. });
    let link_encrypted = match choice {
        MechanismChoice::Only(mechanism) => {
            if is_token != (mechanism == AuthMechanism::XOAuth2) {
                return Err(ImapError::InvalidParameter {
                    what: "sign-in mechanism",
                    reason: "it does not fit the kind of credentials (XOAUTH2 needs a token, the others a password)",
                });
            }
            return Ok(mechanism);
        }
        MechanismChoice::Auto { link_encrypted } => link_encrypted,
    };
    let no_mechanism = || ImapError::NoUsableMechanism {
        offered: capabilities.auth_mechanisms().join(" "),
    };
    if is_token {
        return if capabilities.has_auth("XOAUTH2") {
            Ok(AuthMechanism::XOAuth2)
        } else {
            Err(no_mechanism())
        };
    }
    let cram = capabilities.has_auth("CRAM-MD5");
    if cram && !link_encrypted {
        Ok(AuthMechanism::CramMd5)
    } else if capabilities.has_auth("PLAIN") {
        Ok(AuthMechanism::Plain)
    } else if !capabilities.login_disabled() {
        Ok(AuthMechanism::Login)
    } else if cram {
        Ok(AuthMechanism::CramMd5)
    } else if capabilities.auth_mechanisms().is_empty() {
        Err(ImapError::LoginDisabled)
    } else {
        Err(no_mechanism())
    }
}

/// Refuses bytes that must never be put into a command (IM-5).
///
/// CR and LF would end the command line and start another; NUL is not
/// allowed in any IMAP string.
///
/// # Errors
///
/// [`ImapError::InvalidParameter`] naming `what`.
pub(crate) fn check_sendable(what: &'static str, bytes: &[u8]) -> Result<(), ImapError> {
    if bytes.iter().any(|b| matches!(b, b'\r' | b'\n')) {
        return Err(ImapError::InvalidParameter {
            what,
            reason: "it contains a line break",
        });
    }
    if bytes.contains(&0) {
        return Err(ImapError::InvalidParameter {
            what,
            reason: "it contains a NUL character",
        });
    }
    Ok(())
}

/// The state of one SASL exchange: turns server challenges into responses.
///
/// Built for one sign-in from borrowed credentials and dropped with it.
pub(crate) struct SaslResponder<'a> {
    mechanism: AuthMechanism,
    credentials: Credentials<'a>,
    challenges_seen: u32,
}

impl<'a> SaslResponder<'a> {
    /// Prepares an exchange. `credentials` must already be validated.
    pub(crate) fn new(mechanism: AuthMechanism, credentials: Credentials<'a>) -> Self {
        Self {
            mechanism,
            credentials,
            challenges_seen: 0,
        }
    }

    /// The response to the next server challenge.
    ///
    /// # Errors
    ///
    /// [`ImapError::AuthenticationFailed`] if the server keeps asking after
    /// the mechanism has nothing more to say, or sends a CRAM-MD5 challenge
    /// that is empty. The driver then cancels the exchange.
    pub(crate) fn respond(&mut self, challenge: &[u8]) -> Result<Vec<u8>, ImapError> {
        self.challenges_seen += 1;
        let username = self.credentials.username();
        let secret = self.credentials.secret();
        match (self.mechanism, self.challenges_seen) {
            // RFC 4616: authorization identity (empty), NUL, user, NUL, password.
            (AuthMechanism::Plain, 1) => Ok([&[0], username.as_bytes(), &[0], secret.as_bytes()].concat()),
            // Google's and Microsoft's XOAUTH2: fields separated by 0x01.
            (AuthMechanism::XOAuth2, 1) => Ok(format!("user={username}\x01auth=Bearer {secret}\x01\x01").into_bytes()),
            // On failure the server sends a second challenge holding a JSON
            // error. The documented reply is an empty response, after which
            // the server completes the command with NO.
            (AuthMechanism::XOAuth2, 2) => Ok(Vec::new()),
            (AuthMechanism::CramMd5, 1) if !challenge.is_empty() => {
                // RFC 2195: user name, a space, then the hex HMAC-MD5 of the
                // challenge keyed with the password.
                let digest = hmac_md5(secret.as_bytes(), challenge);
                let mut response = username.as_bytes().to_vec();
                response.push(b' ');
                response.extend_from_slice(crate::hex::encode(&digest).as_bytes());
                Ok(response)
            }
            _ => Err(ImapError::AuthenticationFailed {
                mechanism: self.mechanism.name(),
                response: "the server did not follow the sign-in exchange".into(),
            }),
        }
    }
}

/// Checks the values a SASL mechanism cannot carry.
///
/// PLAIN separates its fields with NUL (already refused everywhere) and
/// XOAUTH2 with 0x01, so a 0x01 in the user name or token would change the
/// message's meaning. CRAM-MD5 separates user name and digest with the last
/// space, which is unambiguous.
///
/// # Errors
///
/// [`ImapError::InvalidParameter`].
pub(crate) fn check_sasl_values(mechanism: AuthMechanism, credentials: &Credentials<'_>) -> Result<(), ImapError> {
    if mechanism == AuthMechanism::XOAuth2
        && (credentials.username().contains('\x01') || credentials.secret().contains('\x01'))
    {
        return Err(ImapError::InvalidParameter {
            what: "user name or access token",
            reason: "it contains a control character",
        });
    }
    Ok(())
}

/// HMAC-MD5 (RFC 2104), needed only for CRAM-MD5.
///
/// MD5 is broken as a hash for signatures, but HMAC-MD5 as used here has no
/// practical attack that recovers the password faster than guessing it. It
/// is written out here, fifteen lines, rather than adding a second crate.
fn hmac_md5(key: &[u8], message: &[u8]) -> [u8; 16] {
    const BLOCK: usize = 64;
    let mut padded_key = [0u8; BLOCK];
    if key.len() > BLOCK {
        padded_key[..16].copy_from_slice(&Md5::digest(key));
    } else {
        padded_key[..key.len()].copy_from_slice(key);
    }
    let mut inner = Md5::new();
    inner.update(padded_key.map(|byte| byte ^ 0x36));
    inner.update(message);
    let mut outer = Md5::new();
    outer.update(padded_key.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: Credentials<'static> = Credentials::Password {
        username: "ada",
        password: "canary-password-1",
    };
    const TOKEN: Credentials<'static> = Credentials::OAuthToken {
        username: "ada@example.test",
        access_token: "canary-token-1",
    };

    fn caps(names: &[&str]) -> Capabilities {
        Capabilities::from_names(names)
    }

    fn auto(link_encrypted: bool) -> MechanismChoice {
        MechanismChoice::Auto { link_encrypted }
    }

    #[test]
    fn debug_output_never_contains_the_secret() {
        for credentials in [PASSWORD, TOKEN] {
            let shown = format!("{credentials:?}");
            assert!(!shown.contains("canary"), "{shown}");
            assert!(shown.contains("ada"), "{shown}");
        }
    }

    #[test]
    fn hmac_md5_matches_the_rfc_2202_vectors() {
        let hex = |digest: [u8; 16]| crate::hex::encode(&digest);
        assert_eq!(
            hex(hmac_md5(&[0x0b; 16], b"Hi There")),
            "9294727a3638bb1c13f48ef8158bfc9d"
        );
        assert_eq!(
            hex(hmac_md5(b"Jefe", b"what do ya want for nothing?")),
            "750c783e6ab0b503eaa86e310a5db738"
        );
        // A key longer than the block size is hashed first.
        assert_eq!(
            hex(hmac_md5(
                &[0xaa; 80],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "6b1ab7fe4bd7bf8f0b62e6ce61b9d0cd"
        );
    }

    #[test]
    fn cram_md5_matches_the_rfc_2195_example() {
        let credentials = Credentials::Password {
            username: "tim",
            password: "tanstaaftanstaaf",
        };
        let mut responder = SaslResponder::new(AuthMechanism::CramMd5, credentials);
        let response = responder
            .respond(b"<1896.697170952@postoffice.reston.mci.net>")
            .unwrap();
        assert_eq!(response, b"tim b913a602c7eda7a495b4e6e7334d3890");
        // A second challenge, or an empty first one, is a protocol failure.
        assert!(matches!(
            responder.respond(b"again"),
            Err(ImapError::AuthenticationFailed { .. })
        ));
        let mut empty = SaslResponder::new(AuthMechanism::CramMd5, credentials);
        assert!(matches!(
            empty.respond(b""),
            Err(ImapError::AuthenticationFailed {
                mechanism: "CRAM-MD5",
                ..
            })
        ));
    }

    #[test]
    fn plain_and_xoauth2_messages_have_the_documented_shape() {
        let mut plain = SaslResponder::new(AuthMechanism::Plain, PASSWORD);
        assert_eq!(plain.respond(b"").unwrap(), b"\0ada\0canary-password-1");
        assert!(plain.respond(b"").is_err());

        let mut xoauth2 = SaslResponder::new(AuthMechanism::XOAuth2, TOKEN);
        assert_eq!(
            xoauth2.respond(b"").unwrap(),
            b"user=ada@example.test\x01auth=Bearer canary-token-1\x01\x01"
        );
        // The error challenge is answered with an empty response.
        assert_eq!(xoauth2.respond(b"{\"status\":\"401\"}").unwrap(), b"");
        assert!(xoauth2.respond(b"").is_err());

        // LOGIN is a command, not a SASL exchange.
        let mut login = SaslResponder::new(AuthMechanism::Login, PASSWORD);
        let error = login.respond(b"").unwrap_err();
        assert!(!format!("{error:?} {error}").contains("canary"));
    }

    #[test]
    fn a_password_picks_plain_then_login_then_cram() {
        let pick = |names: &[&str], encrypted| choose_mechanism(&caps(names), &PASSWORD, auto(encrypted));
        assert_eq!(
            pick(&["IMAP4rev1", "AUTH=PLAIN", "AUTH=CRAM-MD5"], true).unwrap(),
            AuthMechanism::Plain
        );
        assert_eq!(
            pick(&["IMAP4rev1", "AUTH=PLAIN", "AUTH=CRAM-MD5"], false).unwrap(),
            AuthMechanism::CramMd5
        );
        assert_eq!(pick(&["IMAP4rev1"], true).unwrap(), AuthMechanism::Login);
        assert_eq!(pick(&["IMAP4rev1"], false).unwrap(), AuthMechanism::Login);
        assert_eq!(
            pick(&["IMAP4rev1", "AUTH=CRAM-MD5"], true).unwrap(),
            AuthMechanism::Login
        );
        assert_eq!(
            pick(&["LOGINDISABLED", "AUTH=CRAM-MD5"], true).unwrap(),
            AuthMechanism::CramMd5
        );
        assert_eq!(
            pick(&["LOGINDISABLED", "AUTH=PLAIN"], true).unwrap(),
            AuthMechanism::Plain
        );
    }

    #[test]
    fn logindisabled_with_nothing_else_is_reported_as_such() {
        let error = choose_mechanism(
            &caps(&["IMAP4rev1", "STARTTLS", "LOGINDISABLED"]),
            &PASSWORD,
            auto(false),
        );
        assert!(matches!(error, Err(ImapError::LoginDisabled)));
        let error = choose_mechanism(
            &caps(&["LOGINDISABLED", "AUTH=GSSAPI", "AUTH=XOAUTH2"]),
            &PASSWORD,
            auto(true),
        );
        match error {
            Err(ImapError::NoUsableMechanism { offered }) => assert_eq!(offered, "GSSAPI XOAUTH2"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_token_needs_xoauth2_and_never_falls_back() {
        assert_eq!(
            choose_mechanism(&caps(&["AUTH=XOAUTH2", "AUTH=PLAIN"]), &TOKEN, auto(true)).unwrap(),
            AuthMechanism::XOAuth2
        );
        let error = choose_mechanism(&caps(&["IMAP4rev1", "AUTH=PLAIN"]), &TOKEN, auto(true));
        assert!(matches!(error, Err(ImapError::NoUsableMechanism { .. })));
    }

    #[test]
    fn a_forced_mechanism_is_used_if_it_fits_the_credentials() {
        let none = caps(&[]);
        for mechanism in [AuthMechanism::Login, AuthMechanism::Plain, AuthMechanism::CramMd5] {
            assert_eq!(
                choose_mechanism(&none, &PASSWORD, MechanismChoice::Only(mechanism)).unwrap(),
                mechanism
            );
            assert!(choose_mechanism(&none, &TOKEN, MechanismChoice::Only(mechanism)).is_err());
        }
        let forced = MechanismChoice::Only(AuthMechanism::XOAuth2);
        assert_eq!(choose_mechanism(&none, &TOKEN, forced).unwrap(), AuthMechanism::XOAuth2);
        assert!(matches!(
            choose_mechanism(&none, &PASSWORD, forced),
            Err(ImapError::InvalidParameter { .. })
        ));
    }

    #[test]
    fn values_that_could_inject_protocol_are_refused_without_echoing_them() {
        let bad = [
            Credentials::Password {
                username: "",
                password: "canary-x",
            },
            Credentials::Password {
                username: "a\r\nM2 DELETE INBOX",
                password: "canary-x",
            },
            Credentials::Password {
                username: "a",
                password: "canary-x\n",
            },
            Credentials::Password {
                username: "a\0b",
                password: "canary-x",
            },
            Credentials::Password {
                username: "a",
                password: "canary-\0x",
            },
            Credentials::OAuthToken {
                username: "a",
                access_token: "canary-x\r",
            },
        ];
        for credentials in bad {
            let error = credentials.validate().unwrap_err();
            assert!(matches!(error, ImapError::InvalidParameter { .. }));
            assert!(!format!("{error} {error:?}").contains("canary"));
        }
        PASSWORD.validate().unwrap();
        TOKEN.validate().unwrap();

        let separator = Credentials::OAuthToken {
            username: "a\x01auth=Bearer other",
            access_token: "t",
        };
        assert!(check_sasl_values(AuthMechanism::XOAuth2, &separator).is_err());
        let separator = Credentials::OAuthToken {
            username: "a",
            access_token: "t\x01",
        };
        assert!(check_sasl_values(AuthMechanism::XOAuth2, &separator).is_err());
        check_sasl_values(AuthMechanism::XOAuth2, &TOKEN).unwrap();
        check_sasl_values(AuthMechanism::Plain, &PASSWORD).unwrap();
    }

    #[test]
    fn mechanism_names_are_the_wire_names() {
        let names: Vec<_> = [
            AuthMechanism::Login,
            AuthMechanism::Plain,
            AuthMechanism::CramMd5,
            AuthMechanism::XOAuth2,
        ]
        .map(AuthMechanism::name)
        .into();
        assert_eq!(names, ["LOGIN", "PLAIN", "CRAM-MD5", "XOAUTH2"]);
    }
}
