//! The saved mail account: what it is and what makes it valid.
//!
//! An [`Account`] describes how to reach one mailbox: where the server is,
//! how to secure the connection, who to sign in as and by which method
//! (specification AC-1). It is a plain value. Building one validates every
//! field, so any `Account` that exists is safe to store and to connect with.
//!
//! Three things are deliberately not here:
//!
//! - **Secrets.** An account never holds a password or token. It only says
//!   where its secret lives ([`SecretStorage`]), and the credential store
//!   ([`crate::credentials`]) looks it up by [`AccountId`].
//! - **Storage.** Saving and loading is behind [`AccountRepository`],
//!   implemented on the application database by [`crate::persistence`].
//! - **Networking.** Whether two host names are aliases of one server is a DNS
//!   question. This module takes the answer as an argument
//!   ([`same_mailbox`]) and stays pure.
//!
//! The rule that a transfer may not read from and write to the same folder of
//! the same mailbox (AC-7) is [`check_transfer_endpoints`].

mod host;
mod record;
mod repository;
mod service;

pub use host::{Host, HostMatch, addresses_overlap, compare_hosts};
pub use record::{AccountRecord, ConnectionPhase, ConnectionTestOutcome, ConnectionTestResult};
pub use repository::AccountRepository;
pub use service::{
    AccountJobs, AccountService, AccountServiceError, AccountSummary, AccountWarning, JobUsage, LastTestSummary,
    NoJobs, Removed, Saved, secret_kind,
};

use std::num::NonZeroU16;

use crate::ids::AccountId;
use crate::security::SecurityProfile;

/// Longest display name, email label or user name, in characters.
const MAX_TEXT_LENGTH: usize = 255;
/// Longest Microsoft tenant or client identifier, in characters.
const MAX_OAUTH_ID_LENGTH: usize = 128;

/// Why an account, or a pair of transfer endpoints, was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    /// The host is empty or not a valid name or address.
    #[error("the server host is not valid: {reason}")]
    InvalidHost {
        /// What is wrong and how to fix it.
        reason: &'static str,
    },
    /// Port 0 cannot be connected to.
    #[error("the port must be between 1 and 65535 (993 is usual for IMAP with TLS, 143 with STARTTLS)")]
    InvalidPort,
    /// A text field is empty, too long or contains control characters.
    #[error("the {field} is not valid: {reason}")]
    InvalidField {
        /// The field, named as the user sees it.
        field: &'static str,
        /// What is wrong and how to fix it.
        reason: &'static str,
    },
    /// OAuth sign-in was combined with a profile other than Strict.
    #[error(
        "Microsoft sign-in only works with the Strict security profile, but this account uses {profile}; \
         switch the account to Strict or use a password instead"
    )]
    OAuthRequiresStrict {
        /// The profile that was chosen.
        profile: crate::security::SecurityProfileKind,
    },
    /// Source and destination are the same folder of the same mailbox.
    #[error(
        "the source and the destination are the same folder of the same mailbox; \
         choose a different destination account or folder"
    )]
    SameSourceAndDestination,
}

/// How an account signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMode {
    /// A password or app password, sent with `LOGIN` or a SASL mechanism.
    Password,
    /// Microsoft 365 delegated OAuth2 (`XOAUTH2`). Requires the Strict profile.
    MicrosoftOAuth {
        /// The Entra tenant to sign in to, or `None` for the default.
        tenant_id: Option<String>,
        /// The app registration's client ID, or `None` for the built-in one
        /// once the project has one (specification MS-5).
        client_id: Option<String>,
    },
}

impl AuthMode {
    /// True for any OAuth method.
    #[must_use]
    pub fn is_oauth(&self) -> bool {
        matches!(self, Self::MicrosoftOAuth { .. })
    }
}

/// Where an account's secret lives. This is a reference, never the secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretStorage {
    /// In the operating system's credential store, under this account's ID.
    CredentialStore,
    /// Only in memory for the current session; asked for again next time (AC-5).
    SessionOnly,
}

/// The fields of an account before validation. See [`Account::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAccount {
    /// The account's identity. Use [`AccountId::new_random`] for a new account.
    pub id: AccountId,
    /// The name shown in lists.
    pub display_name: String,
    /// An email address shown as a label. It is not necessarily the login.
    pub email_label: Option<String>,
    /// The server host as typed.
    pub host: String,
    /// The port, or `None` for the profile's default (993 or 143).
    pub port: Option<u16>,
    /// How to secure the connection.
    pub security: SecurityProfile,
    /// The login name, sent to the server exactly as given.
    pub username: String,
    /// How to sign in.
    pub auth: AuthMode,
    /// Where the secret is kept.
    pub secret: SecretStorage,
}

/// A validated mail account (specification AC-1).
///
/// Invariants, established by [`Account::new`] and impossible to break
/// afterwards because the fields are private:
///
/// - the host is a normalised [`Host`] and the port is not 0;
/// - text fields are non-empty, bounded and free of control characters, so
///   they can never smuggle a line break into a protocol command (IM-5);
/// - an OAuth account uses the Strict profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    id: AccountId,
    display_name: String,
    email_label: Option<String>,
    host: Host,
    port: NonZeroU16,
    security: SecurityProfile,
    username: String,
    auth: AuthMode,
    secret: SecretStorage,
}

impl Account {
    /// Validates the fields and builds the account.
    ///
    /// The display name and email label are trimmed. The user name is kept
    /// exactly as typed, because some servers treat spaces and case as
    /// significant.
    ///
    /// # Errors
    ///
    /// - [`AccountError::InvalidHost`], [`AccountError::InvalidPort`] or
    ///   [`AccountError::InvalidField`] when a field is unusable.
    /// - [`AccountError::OAuthRequiresStrict`] when OAuth is combined with
    ///   any other security profile.
    pub fn new(new: NewAccount) -> Result<Self, AccountError> {
        let display_name = checked_text("display name", new.display_name.trim(), MAX_TEXT_LENGTH)?;
        let email_label = match new.email_label.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(label) => Some(checked_text("email address", label, MAX_TEXT_LENGTH)?),
        };
        let host = Host::parse(&new.host)?;
        let port = NonZeroU16::new(new.port.unwrap_or_else(|| new.security.default_port()))
            .ok_or(AccountError::InvalidPort)?;
        let username = checked_text("user name", &new.username, MAX_TEXT_LENGTH)?;
        let auth = match new.auth {
            AuthMode::Password => AuthMode::Password,
            AuthMode::MicrosoftOAuth { tenant_id, client_id } => {
                if !new.security.permits_oauth() {
                    return Err(AccountError::OAuthRequiresStrict {
                        profile: new.security.kind(),
                    });
                }
                AuthMode::MicrosoftOAuth {
                    tenant_id: checked_optional_id("Microsoft tenant ID", tenant_id)?,
                    client_id: checked_optional_id("Microsoft client ID", client_id)?,
                }
            }
        };
        Ok(Self {
            id: new.id,
            display_name,
            email_label,
            host,
            port,
            security: new.security,
            username,
            auth,
            secret: new.secret,
        })
    }

    /// The account's identity.
    #[must_use]
    pub fn id(&self) -> AccountId {
        self.id
    }

    /// The name shown in lists.
    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// The email address label, if one was given.
    #[must_use]
    pub fn email_label(&self) -> Option<&str> {
        self.email_label.as_deref()
    }

    /// The server host.
    #[must_use]
    pub fn host(&self) -> &Host {
        &self.host
    }

    /// The server port, never 0.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port.get()
    }

    /// The connection security profile.
    #[must_use]
    pub fn security(&self) -> &SecurityProfile {
        &self.security
    }

    /// The login name.
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    /// How the account signs in.
    #[must_use]
    pub fn auth(&self) -> &AuthMode {
        &self.auth
    }

    /// Where the account's secret is kept.
    #[must_use]
    pub fn secret(&self) -> SecretStorage {
        self.secret
    }

    /// Returns the account with a different security profile.
    ///
    /// This is how a profile the user has just chosen, acknowledged or pinned
    /// is applied. It re-checks the OAuth rule, so an OAuth account can never
    /// be moved off Strict.
    ///
    /// The port is left as it is. If the user also wants the new profile's
    /// usual port, build a new account with `port: None`.
    ///
    /// # Errors
    ///
    /// [`AccountError::OAuthRequiresStrict`] if this is an OAuth account and
    /// the new profile is not Strict.
    pub fn with_security(mut self, security: SecurityProfile) -> Result<Self, AccountError> {
        if self.auth.is_oauth() && !security.permits_oauth() {
            return Err(AccountError::OAuthRequiresStrict {
                profile: security.kind(),
            });
        }
        self.security = security;
        Ok(self)
    }
}

fn checked_text(field: &'static str, value: &str, max_chars: usize) -> Result<String, AccountError> {
    let reason = if value.is_empty() {
        "it must not be empty"
    } else if value.chars().count() > max_chars {
        "it is too long"
    } else if value.chars().any(char::is_control) {
        "it contains a line break or another control character; type it again rather than pasting it"
    } else {
        return Ok(value.to_owned());
    };
    Err(AccountError::InvalidField { field, reason })
}

fn checked_optional_id(field: &'static str, value: Option<String>) -> Result<Option<String>, AccountError> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(id) => checked_text(field, id, MAX_OAUTH_ID_LENGTH).map(Some),
    }
}

/// Whether two accounts are the same mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameMailbox {
    /// Certainly the same: the same account, or the same host and user name.
    Yes,
    /// Certainly not treated as the same: different logins, or unrelated hosts.
    No,
    /// Possibly the same. The user must be asked (AC-7).
    Uncertain,
}

/// Decides whether two accounts reach the same mailbox (AC-7).
///
/// `shares_address` is what the connection layer learned from DNS: true when
/// the two hosts resolved to at least one common address (see
/// [`addresses_overlap`]). Pass `false` when nothing is known.
///
/// The port and the security profile are ignored: ports 993 and 143 of one
/// server lead to the same mailbox.
///
/// Different user names on one host are different mailboxes (several accounts
/// per host are supported), except that names differing only in letter case
/// are [`SameMailbox::Uncertain`], since most servers ignore case in logins.
#[must_use]
pub fn same_mailbox(a: &Account, b: &Account, shares_address: bool) -> SameMailbox {
    if a.id == b.id {
        return SameMailbox::Yes;
    }
    let same_name = compare_hosts(&a.host, &b.host) == HostMatch::Same;
    if !same_name && !shares_address {
        return SameMailbox::No;
    }
    if a.username == b.username {
        if same_name {
            SameMailbox::Yes
        } else {
            SameMailbox::Uncertain
        }
    } else if a.username.to_lowercase() == b.username.to_lowercase() {
        SameMailbox::Uncertain
    } else {
        SameMailbox::No
    }
}

/// One end of a transfer: an account and a folder's wire name.
#[derive(Debug, Clone, Copy)]
pub struct TransferEndpoint<'a> {
    /// The account.
    pub account: &'a Account,
    /// The folder's name exactly as the server spells it, as bytes.
    pub folder_wire_name: &'a [u8],
}

/// The outcome of [`check_transfer_endpoints`] when the transfer is not refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointCheck {
    /// Source and destination are different places. Go ahead.
    Distinct,
    /// They may be the same folder of the same mailbox. Ask the user to
    /// confirm that the two accounts are different mailboxes before going on.
    ConfirmWithUser,
}

/// Refuses a transfer whose source and destination are the same folder of the
/// same mailbox (AC-7).
///
/// Copying a folder onto itself would duplicate every message in it. Folder
/// names are compared as bytes, except `INBOX`, which IMAP defines as
/// case-insensitive (IM-6). `shares_address` has the same meaning as in
/// [`same_mailbox`].
///
/// # Errors
///
/// [`AccountError::SameSourceAndDestination`] when the mailbox is certainly
/// the same and the folder is the same.
pub fn check_transfer_endpoints(
    source: TransferEndpoint<'_>,
    destination: TransferEndpoint<'_>,
    shares_address: bool,
) -> Result<EndpointCheck, AccountError> {
    if !same_folder(source.folder_wire_name, destination.folder_wire_name) {
        return Ok(EndpointCheck::Distinct);
    }
    match same_mailbox(source.account, destination.account, shares_address) {
        SameMailbox::Yes => Err(AccountError::SameSourceAndDestination),
        SameMailbox::Uncertain => Ok(EndpointCheck::ConfirmWithUser),
        SameMailbox::No => Ok(EndpointCheck::Distinct),
    }
}

fn same_folder(a: &[u8], b: &[u8]) -> bool {
    a == b || (a.eq_ignore_ascii_case(b"INBOX") && b.eq_ignore_ascii_case(b"INBOX"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Timestamp;
    use crate::security::{PlaintextAcknowledgement, SecurityProfileKind, Sha256Fingerprint, TlsWrapping};

    fn new_account(host: &str, username: &str) -> NewAccount {
        NewAccount {
            id: AccountId::new_random(),
            display_name: "  Family mail ".to_owned(),
            email_label: Some(" anna@example.com ".to_owned()),
            host: host.to_owned(),
            port: None,
            security: SecurityProfile::default(),
            username: username.to_owned(),
            auth: AuthMode::Password,
            secret: SecretStorage::CredentialStore,
        }
    }

    fn account(host: &str, username: &str) -> Account {
        Account::new(new_account(host, username)).unwrap()
    }

    fn plaintext() -> SecurityProfile {
        SecurityProfile::Plaintext {
            acknowledgement: PlaintextAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
        }
    }

    #[test]
    fn builds_a_normalised_account_with_default_port() {
        let new = new_account("IMAP.Example.com", "anna");
        let id = new.id;
        let account = Account::new(new).unwrap();
        assert_eq!(account.id(), id);
        assert_eq!(account.display_name(), "Family mail");
        assert_eq!(account.email_label(), Some("anna@example.com"));
        assert_eq!(account.host().as_str(), "imap.example.com");
        assert_eq!(account.port(), 993);
        assert_eq!(account.security(), &SecurityProfile::default());
        assert_eq!(account.username(), "anna");
        assert_eq!(account.auth(), &AuthMode::Password);
        assert_eq!(account.secret(), SecretStorage::CredentialStore);
    }

    #[test]
    fn default_port_follows_the_profile_and_custom_ports_are_kept() {
        let mut starttls = new_account("mail.example.com", "anna");
        starttls.security = SecurityProfile::Strict {
            wrapping: TlsWrapping::StartTls,
        };
        assert_eq!(Account::new(starttls).unwrap().port(), 143);

        let mut plain = new_account("mail.example.com", "anna");
        plain.security = plaintext();
        assert_eq!(Account::new(plain).unwrap().port(), 143);

        let mut custom = new_account("mail.example.com", "anna");
        custom.port = Some(10993);
        assert_eq!(Account::new(custom).unwrap().port(), 10993);

        let mut zero = new_account("mail.example.com", "anna");
        zero.port = Some(0);
        assert_eq!(Account::new(zero), Err(AccountError::InvalidPort));
    }

    #[test]
    fn rejects_unusable_text_fields() {
        let mut no_name = new_account("mail.example.com", "anna");
        no_name.display_name = "   ".to_owned();
        assert!(matches!(
            Account::new(no_name),
            Err(AccountError::InvalidField {
                field: "display name",
                ..
            })
        ));

        assert!(matches!(
            Account::new(new_account("mail.example.com", "")),
            Err(AccountError::InvalidField { field: "user name", .. })
        ));
        // A line break in a user name is how a command injection would start.
        assert!(matches!(
            Account::new(new_account("mail.example.com", "anna\r\nA1 DELETE INBOX")),
            Err(AccountError::InvalidField { field: "user name", .. })
        ));
        assert!(Account::new(new_account("mail.example.com", &"u".repeat(256))).is_err());
        assert!(Account::new(new_account("mail.example.com", &"u".repeat(255))).is_ok());
        assert!(matches!(
            Account::new(new_account("bad host", "anna")),
            Err(AccountError::InvalidHost { .. })
        ));

        let mut bad_label = new_account("mail.example.com", "anna");
        bad_label.email_label = Some("a\u{0}b".to_owned());
        assert!(Account::new(bad_label).is_err());
        let mut empty_label = new_account("mail.example.com", "anna");
        empty_label.email_label = Some("  ".to_owned());
        assert_eq!(Account::new(empty_label).unwrap().email_label(), None);
    }

    #[test]
    fn user_name_is_kept_exactly() {
        assert_eq!(account("mail.example.com", " Anna Smith ").username(), " Anna Smith ");
    }

    #[test]
    fn oauth_is_only_accepted_on_strict() {
        let oauth = AuthMode::MicrosoftOAuth {
            tenant_id: Some(" contoso.example ".to_owned()),
            client_id: None,
        };
        let mut strict = new_account("outlook.office365.com", "anna@example.com");
        strict.auth = oauth.clone();
        let account = Account::new(strict).unwrap();
        assert!(account.auth().is_oauth());
        assert_eq!(
            account.auth(),
            &AuthMode::MicrosoftOAuth {
                tenant_id: Some("contoso.example".to_owned()),
                client_id: None
            }
        );

        let fingerprint = Sha256Fingerprint::from_bytes([1; 32]);
        let weaker = [
            SecurityProfile::Pinned {
                wrapping: TlsWrapping::Implicit,
                fingerprint,
            },
            plaintext(),
        ];
        for security in weaker {
            let mut new = new_account("outlook.office365.com", "anna@example.com");
            new.auth = oauth.clone();
            new.security = security;
            assert_eq!(
                Account::new(new),
                Err(AccountError::OAuthRequiresStrict {
                    profile: security.kind()
                })
            );
            // The same rule holds when the profile is changed later.
            assert!(matches!(
                account.clone().with_security(security),
                Err(AccountError::OAuthRequiresStrict { .. })
            ));
        }
        let starttls = SecurityProfile::Strict {
            wrapping: TlsWrapping::StartTls,
        };
        assert_eq!(account.with_security(starttls).unwrap().security(), &starttls);
    }

    #[test]
    fn oauth_ids_are_validated() {
        let mut new = new_account("outlook.office365.com", "anna@example.com");
        new.auth = AuthMode::MicrosoftOAuth {
            tenant_id: Some("a\nb".to_owned()),
            client_id: None,
        };
        assert!(matches!(
            Account::new(new),
            Err(AccountError::InvalidField {
                field: "Microsoft tenant ID",
                ..
            })
        ));
        let mut new = new_account("outlook.office365.com", "anna@example.com");
        new.auth = AuthMode::MicrosoftOAuth {
            tenant_id: Some(String::new()),
            client_id: Some("c".repeat(129)),
        };
        assert!(matches!(
            Account::new(new),
            Err(AccountError::InvalidField {
                field: "Microsoft client ID",
                ..
            })
        ));
    }

    #[test]
    fn password_accounts_may_change_to_any_profile() {
        let changed = account("mail.example.com", "anna").with_security(plaintext()).unwrap();
        assert_eq!(changed.security().kind(), SecurityProfileKind::Plaintext);
        // The port is not silently changed along with the profile.
        assert_eq!(changed.port(), 993);
    }

    #[test]
    fn same_mailbox_rules() {
        let anna = account("mail.example.com", "anna");
        assert_eq!(same_mailbox(&anna, &anna.clone(), false), SameMailbox::Yes);
        // A second saved account for the same login on the same host.
        assert_eq!(
            same_mailbox(&anna, &account("MAIL.example.com.", "anna"), false),
            SameMailbox::Yes
        );
        // Different logins on one host are separate mailboxes.
        assert_eq!(
            same_mailbox(&anna, &account("mail.example.com", "ben"), false),
            SameMailbox::No
        );
        // Most servers ignore case in logins, so this needs a question.
        assert_eq!(
            same_mailbox(&anna, &account("mail.example.com", "Anna"), false),
            SameMailbox::Uncertain
        );
        // The ordinary migration case: same login, unrelated hosts.
        let other_host = account("imap.newprovider.example", "anna");
        assert_eq!(same_mailbox(&anna, &other_host, false), SameMailbox::No);
        // DNS says the two names share an address: possibly an alias.
        assert_eq!(same_mailbox(&anna, &other_host, true), SameMailbox::Uncertain);
        assert_eq!(
            same_mailbox(&anna, &account("imap.newprovider.example", "ANNA"), true),
            SameMailbox::Uncertain
        );
        assert_eq!(
            same_mailbox(&anna, &account("imap.newprovider.example", "ben"), true),
            SameMailbox::No
        );
    }

    #[test]
    fn ports_do_not_make_a_different_mailbox() {
        let mut other_port = new_account("mail.example.com", "anna");
        other_port.port = Some(143);
        other_port.security = SecurityProfile::Strict {
            wrapping: TlsWrapping::StartTls,
        };
        let a = account("mail.example.com", "anna");
        assert_eq!(
            same_mailbox(&a, &Account::new(other_port).unwrap(), false),
            SameMailbox::Yes
        );
    }

    #[test]
    fn same_folder_of_same_mailbox_is_refused() {
        let anna = account("mail.example.com", "anna");
        let twin = account("mail.example.com", "anna");
        let end = |account, folder_wire_name| TransferEndpoint {
            account,
            folder_wire_name,
        };

        assert_eq!(
            check_transfer_endpoints(end(&anna, b"Archive"), end(&anna, b"Archive"), false),
            Err(AccountError::SameSourceAndDestination)
        );
        assert_eq!(
            check_transfer_endpoints(end(&anna, b"INBOX"), end(&twin, b"inbox"), false),
            Err(AccountError::SameSourceAndDestination)
        );
        // Only INBOX is case-insensitive.
        assert_eq!(
            check_transfer_endpoints(end(&anna, b"Archive"), end(&anna, b"archive"), false),
            Ok(EndpointCheck::Distinct)
        );
        // Same mailbox, different folder: allowed.
        assert_eq!(
            check_transfer_endpoints(end(&anna, b"INBOX"), end(&anna, b"Copy"), false),
            Ok(EndpointCheck::Distinct)
        );
        // Raw 8-bit folder names are compared as bytes.
        assert_eq!(
            check_transfer_endpoints(end(&anna, b"Caf\xe9"), end(&anna, b"Caf\xe9"), false),
            Err(AccountError::SameSourceAndDestination)
        );
    }

    #[test]
    fn uncertain_identity_asks_and_different_mailboxes_pass() {
        let anna = account("mail.example.com", "anna");
        let alias = account("imap.example.net", "anna");
        let ben = account("mail.example.com", "ben");
        let end = |account, folder_wire_name| TransferEndpoint {
            account,
            folder_wire_name,
        };
        assert_eq!(
            check_transfer_endpoints(end(&anna, b"INBOX"), end(&alias, b"INBOX"), true),
            Ok(EndpointCheck::ConfirmWithUser)
        );
        assert_eq!(
            check_transfer_endpoints(end(&anna, b"INBOX"), end(&alias, b"INBOX"), false),
            Ok(EndpointCheck::Distinct)
        );
        assert_eq!(
            check_transfer_endpoints(end(&anna, b"INBOX"), end(&ben, b"INBOX"), false),
            Ok(EndpointCheck::Distinct)
        );
    }
}
