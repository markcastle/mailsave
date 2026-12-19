//! The account use cases: what the desktop's account screens and the
//! `mailsave accounts` commands do.
//!
//! [`AccountService`] puts three things together and keeps them consistent:
//!
//! - the saved accounts ([`AccountRepository`], the application database);
//! - the secrets, in the operating system's store or kept for the session
//!   ([`CredentialStore`], [`SessionCredentialStore`]);
//! - the jobs that use an account ([`AccountJobs`]), so an account a running
//!   job needs cannot be removed from under it (AC-6).
//!
//! It owns no state. Build one when needed from references to long-lived
//! parts; the session store in particular must live as long as the process,
//! because it is the only place session-only secrets exist.
//!
//! # Ordering, and what happens on failure
//!
//! - **Create:** the secret is stored first, then the account row. If the
//!   row cannot be saved, the secret just stored is deleted again. If the
//!   secret cannot be stored, nothing is saved and the error says whether
//!   session-only storage is the way out
//!   ([`CredentialError::offers_session_only`]).
//! - **Edit:** the new secret is stored in its new place, then the row is
//!   updated, then an old secret in a place no longer used is deleted. A
//!   failure of that last step is returned as a warning: the person chose to
//!   stop keeping the secret there and must be told it is still there.
//! - **Remove:** refused while a job using the account is running (AC-6).
//!   Otherwise the row goes first; then the secret is deleted. Paused jobs
//!   and a secret that could not be deleted come back as warnings. Archives,
//!   destination mail and reports are never touched.
//!
//! Nothing here returns a secret except [`AccountService::secret_for_connection`],
//! and the account DTOs ([`AccountSummary`]) have no field that could hold one.

use serde::Serialize;

use super::{
    Account, AccountError, AccountRecord, AccountRepository, AuthMode, ConnectionTestOutcome, ConnectionTestResult,
    EndpointCheck, NewAccount, SecretStorage, TransferEndpoint, check_transfer_endpoints,
};
use crate::credentials::{CredentialError, CredentialStore, Secret, SecretKind, SessionCredentialStore};
use crate::ids::AccountId;
use crate::persistence::PersistenceError;
use crate::security::{CertificateCheck, SecurityProfile, Sha256Fingerprint, Transport};

/// Most characters of a mistyped account name repeated in an error.
const MAX_REFERENCE_SHOWN: usize = 80;

/// How many jobs use an account, by whether they could be affected now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobUsage {
    /// Jobs running or about to run (queued, running, pausing, verifying).
    pub running: usize,
    /// Jobs paused or interrupted that would continue later.
    pub paused: usize,
}

/// Which jobs use an account. The boundary to the job store.
///
/// Jobs arrive in a later milestone; until then [`NoJobs`] is the only
/// implementation.
pub trait AccountJobs {
    /// The jobs that use this account as a source or destination.
    ///
    /// # Errors
    ///
    /// A storage error from the job store.
    fn usage(&self, account: AccountId) -> Result<JobUsage, PersistenceError>;
}

/// The job store before jobs exist: no account is used by any job.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoJobs;

impl AccountJobs for NoJobs {
    fn usage(&self, _account: AccountId) -> Result<JobUsage, PersistenceError> {
        Ok(JobUsage::default())
    }
}

/// Something the person should know about a change that otherwise worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountWarning {
    /// Paused or interrupted jobs use the removed account. They will ask
    /// for its sign-in again before they can continue (AC-6).
    PausedJobsNeedReauthentication {
        /// How many jobs.
        count: usize,
    },
    /// A secret that should have been deleted is still in the system
    /// credential store.
    SecretNotDeleted {
        /// Which secret, as the person would call it.
        kind: &'static str,
        /// Why it could not be deleted.
        error: CredentialError,
    },
}

impl std::fmt::Display for AccountWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PausedJobsNeedReauthentication { count } => write!(
                f,
                "{count} paused job(s) used this account; they will ask you to sign in again before they continue"
            ),
            Self::SecretNotDeleted { kind, error } => write!(
                f,
                "the saved {kind} could not be removed from the system credential store ({error}); \
                 remove the MailSave entry there yourself if you no longer want it kept"
            ),
        }
    }
}

/// An account that was saved, and anything to tell the person about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The account as now saved.
    pub account: AccountSummary,
    /// Warnings, usually none.
    pub warnings: Vec<AccountWarning>,
}

/// What removing an account left for the person to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    /// Warnings, usually none.
    pub warnings: Vec<AccountWarning>,
}

/// Why an account operation failed.
#[derive(Debug, thiserror::Error)]
pub enum AccountServiceError {
    /// The account's settings are not valid.
    #[error(transparent)]
    Invalid(#[from] AccountError),
    /// The application database failed, or the account does not exist.
    #[error(transparent)]
    Storage(#[from] PersistenceError),
    /// The credential store failed. Check
    /// [`CredentialError::offers_session_only`] to decide whether to offer
    /// session-only storage.
    #[error(transparent)]
    Credentials(#[from] CredentialError),
    /// A job using the account is running (AC-6).
    #[error("\"{name}\" is used by {count} running job(s); stop or finish them before removing the account")]
    JobsRunning {
        /// The account's display name.
        name: String,
        /// How many jobs.
        count: usize,
    },
    /// No saved account matches what was typed.
    #[error("there is no account called \"{reference}\"; list the saved accounts to see their names")]
    NoSuchAccount {
        /// What was typed, shortened.
        reference: String,
    },
    /// More than one saved account has the name that was typed.
    #[error("{count} accounts are called \"{reference}\"; use the account's ID instead (the account list shows it)")]
    AmbiguousAccount {
        /// What was typed, shortened.
        reference: String,
        /// How many accounts share the name.
        count: usize,
    },
    /// The account's secret is not available.
    #[error(
        "{}",
        if *session_only {
            format!(
                "the {kind} for \"{name}\" is kept for this session only and has not been entered since MailSave \
                 started; enter it to continue"
            )
        } else {
            format!("no {kind} for \"{name}\" is saved in the system credential store; enter it again")
        }
    )]
    SecretMissing {
        /// The account's display name.
        name: String,
        /// Which secret, as the person would call it.
        kind: &'static str,
        /// True when the account keeps its secret for the session only.
        session_only: bool,
    },
}

/// An account as shown in lists and sent to front ends: every setting, and
/// no secret (SE-2). Field names are camelCase and enum values are stable
/// strings (specification section 12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccountSummary {
    /// The account's UUID.
    pub id: String,
    /// The name shown in lists.
    pub display_name: String,
    /// The email address label, if any.
    pub email_label: Option<String>,
    /// The normalised host.
    pub host: String,
    /// The port.
    pub port: u16,
    /// `strict`, `pinned`, `legacy_tls`, `legacy_tls_pinned` or `plaintext`.
    pub security_profile: &'static str,
    /// `implicit_tls`, `starttls` or `plaintext`.
    pub transport: &'static str,
    /// True for Legacy TLS and Plaintext: show the permanent badge (SEC-5).
    pub weak_security: bool,
    /// The pinned certificate's fingerprint, colon-separated, if any.
    pub pinned_fingerprint: Option<String>,
    /// When the person acknowledged a weak profile, if any.
    pub acknowledged_at: Option<String>,
    /// The login name.
    pub username: String,
    /// `password` or `microsoft_oauth`.
    pub auth_mode: &'static str,
    /// The Microsoft tenant ID, if set.
    pub tenant_id: Option<String>,
    /// The Microsoft client ID, if set.
    pub client_id: Option<String>,
    /// `credential_store` or `session_only`.
    pub secret_storage: &'static str,
    /// The last connection test, if any since the settings last changed.
    pub last_test: Option<LastTestSummary>,
    /// When the account was created.
    pub created_at: String,
    /// When the account was last changed.
    pub updated_at: String,
}

/// The last connection test, for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LastTestSummary {
    /// When it finished.
    pub tested_at: String,
    /// Whether every phase passed.
    pub succeeded: bool,
    /// The phase it stopped at, if it failed.
    pub failed_phase: Option<&'static str>,
}

impl From<&AccountRecord> for AccountSummary {
    fn from(record: &AccountRecord) -> Self {
        let account = &record.account;
        let security = account.security();
        let (auth_mode, tenant_id, client_id) = match account.auth() {
            AuthMode::Password => ("password", None, None),
            AuthMode::MicrosoftOAuth { tenant_id, client_id } => {
                ("microsoft_oauth", tenant_id.clone(), client_id.clone())
            }
        };
        let acknowledged_at = match security {
            SecurityProfile::LegacyTls { acknowledgement, .. } => Some(acknowledgement.acknowledged_at()),
            SecurityProfile::Plaintext { acknowledgement } => Some(acknowledgement.acknowledged_at()),
            SecurityProfile::Strict { .. } | SecurityProfile::Pinned { .. } => None,
        };
        Self {
            id: account.id().to_string(),
            display_name: account.display_name().to_owned(),
            email_label: account.email_label().map(str::to_owned),
            host: account.host().as_str().to_owned(),
            port: account.port(),
            security_profile: security.kind().as_str(),
            transport: match security.transport() {
                Transport::ImplicitTls => "implicit_tls",
                Transport::StartTls => "starttls",
                Transport::Plaintext => "plaintext",
            },
            weak_security: security.is_weak(),
            pinned_fingerprint: match security.certificate_check() {
                Some(CertificateCheck::Pinned(fingerprint)) => Some(fingerprint.to_string()),
                _ => None,
            },
            acknowledged_at: acknowledged_at.map(|at| at.to_rfc3339()),
            username: account.username().to_owned(),
            auth_mode,
            tenant_id,
            client_id,
            secret_storage: match account.secret() {
                SecretStorage::CredentialStore => "credential_store",
                SecretStorage::SessionOnly => "session_only",
            },
            last_test: record.last_test.map(|test| LastTestSummary {
                tested_at: test.tested_at.to_rfc3339(),
                succeeded: test.outcome == ConnectionTestOutcome::Succeeded,
                failed_phase: match test.outcome {
                    ConnectionTestOutcome::Succeeded => None,
                    ConnectionTestOutcome::Failed(phase) => Some(phase.as_str()),
                },
            }),
            created_at: record.created_at.to_rfc3339(),
            updated_at: record.updated_at.to_rfc3339(),
        }
    }
}

/// The secret an account needs: a password, or for Microsoft 365 the refresh token.
#[must_use]
pub fn secret_kind(account: &Account) -> SecretKind {
    if account.auth().is_oauth() {
        SecretKind::OAuthRefreshToken
    } else {
        SecretKind::Password
    }
}

/// The account use cases. See the module documentation.
#[derive(Clone, Copy)]
pub struct AccountService<'a> {
    accounts: &'a dyn AccountRepository,
    stored: &'a dyn CredentialStore,
    session: &'a SessionCredentialStore,
    jobs: &'a dyn AccountJobs,
}

impl std::fmt::Debug for AccountService<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountService").finish_non_exhaustive()
    }
}

impl<'a> AccountService<'a> {
    /// Puts the parts together.
    ///
    /// `stored` is the operating system's store ([`crate::credentials::OsCredentialStore`]
    /// in production). `session` must be the one store kept for the whole
    /// process.
    #[must_use]
    pub fn new(
        accounts: &'a dyn AccountRepository,
        stored: &'a dyn CredentialStore,
        session: &'a SessionCredentialStore,
        jobs: &'a dyn AccountJobs,
    ) -> Self {
        Self {
            accounts,
            stored,
            session,
            jobs,
        }
    }

    /// Every saved account, as safe summaries.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::InvalidAccountRow`] naming an account that fails
    /// validation, or another storage error.
    pub fn list(&self) -> Result<Vec<AccountSummary>, AccountServiceError> {
        Ok(self.accounts.list()?.iter().map(AccountSummary::from).collect())
    }

    /// One account, as a safe summary.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::AccountNotFound`], or another storage error.
    pub fn summary(&self, id: AccountId) -> Result<AccountSummary, AccountServiceError> {
        Ok(AccountSummary::from(&self.record(id)?))
    }

    /// One account, for the connection layer.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::AccountNotFound`], or another storage error.
    pub fn account(&self, id: AccountId) -> Result<Account, AccountServiceError> {
        Ok(self.record(id)?.account)
    }

    /// Finds the account a person named: by its ID, or else by its display
    /// name, ignoring letter case. This is how the command line turns
    /// `mailsave folders "Work mail"` into an account.
    ///
    /// # Errors
    ///
    /// - [`AccountServiceError::NoSuchAccount`] if nothing matches.
    /// - [`AccountServiceError::AmbiguousAccount`] if several accounts
    ///   share the name; the ID always works.
    /// - A storage error.
    pub fn find(&self, reference: &str) -> Result<Account, AccountServiceError> {
        let reference = reference.trim();
        let records = self.accounts.list()?;
        if let Ok(id) = AccountId::parse(reference)
            && let Some(record) = records.iter().find(|record| record.account.id() == id)
        {
            return Ok(record.account.clone());
        }
        let wanted = reference.to_lowercase();
        let mut named = records
            .into_iter()
            .filter(|record| record.account.display_name().to_lowercase() == wanted);
        let shown = || reference.chars().take(MAX_REFERENCE_SHOWN).collect::<String>();
        match (named.next(), named.count()) {
            (Some(record), 0) => Ok(record.account),
            (Some(_), others) => Err(AccountServiceError::AmbiguousAccount {
                reference: shown(),
                count: others + 1,
            }),
            (None, _) => Err(AccountServiceError::NoSuchAccount { reference: shown() }),
        }
    }

    /// Validates and saves a new account, with its secret if one is given.
    ///
    /// `secret` may be `None` when it is not known yet: a Microsoft 365
    /// account before its first sign-in, or a password the person will type
    /// at the first connection.
    ///
    /// # Errors
    ///
    /// - [`AccountServiceError::Invalid`] for invalid settings, including
    ///   Microsoft sign-in on any profile but Strict.
    /// - [`PersistenceError::AccountExists`] if the ID is taken. The
    ///   existing account's secret is not touched.
    /// - [`AccountServiceError::Credentials`] if the secret cannot be stored;
    ///   nothing was saved.
    /// - Another storage error; the secret just stored is deleted again.
    pub fn create(&self, new: NewAccount, secret: Option<Secret>) -> Result<Saved, AccountServiceError> {
        let account = Account::new(new)?;
        if self.accounts.get(account.id())?.is_some() {
            return Err(PersistenceError::AccountExists {
                id: account.id().to_string(),
            }
            .into());
        }
        let kind = secret_kind(&account);
        let store = self.store_for(account.secret());
        if let Some(secret) = &secret {
            store.set(account.id(), kind, secret)?;
        }
        match self.accounts.add(&account) {
            Ok(record) => Ok(Saved {
                account: AccountSummary::from(&record),
                warnings: Vec::new(),
            }),
            Err(error) => {
                if secret.is_some() {
                    // Best effort: the error being returned is the one that matters.
                    let _ = store.delete(account.id(), kind);
                }
                Err(error.into())
            }
        }
    }

    /// Replaces an account's settings (the ID in `changes` says which), and
    /// its secret if one is given.
    ///
    /// When the secret's place changes (between the system store and the
    /// session, or between password and Microsoft sign-in) the secret is
    /// moved or replaced, and the old copy is deleted.
    ///
    /// # Errors
    ///
    /// As [`AccountService::create`], with [`PersistenceError::AccountNotFound`]
    /// for an unknown ID.
    pub fn edit(&self, changes: NewAccount, secret: Option<Secret>) -> Result<Saved, AccountServiceError> {
        let old = self.record(changes.id)?.account;
        let account = Account::new(changes)?;
        let (old_place, new_place) = (
            (old.secret(), secret_kind(&old)),
            (account.secret(), secret_kind(&account)),
        );
        let moved = old_place != new_place;
        let value = match secret {
            Some(secret) => Some(secret),
            // Same kind of secret, new place: carry it over.
            None if moved && old_place.1 == new_place.1 => self.store_for(old_place.0).get(old.id(), old_place.1)?,
            None => None,
        };
        if let Some(value) = &value {
            self.store_for(new_place.0).set(account.id(), new_place.1, value)?;
        }
        let record = self.accounts.update(&account)?;
        let mut warnings = Vec::new();
        if moved {
            self.delete_secret(old.id(), old_place, &mut warnings);
        }
        Ok(Saved {
            account: AccountSummary::from(&record),
            warnings,
        })
    }

    /// Saves a new secret for an account where its settings say it is kept
    /// (the write-only secret call of specification section 12). Also how a
    /// session-only secret is entered after a restart.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::AccountNotFound`], or
    /// [`AccountServiceError::Credentials`] if it cannot be stored.
    pub fn set_secret(&self, id: AccountId, secret: &Secret) -> Result<(), AccountServiceError> {
        let account = self.record(id)?.account;
        self.store_for(account.secret())
            .set(id, secret_kind(&account), secret)?;
        Ok(())
    }

    /// The secret to sign in with, for a connection attempt.
    ///
    /// # Errors
    ///
    /// - [`AccountServiceError::SecretMissing`] if none is saved, or a
    ///   session-only secret has not been entered since start-up. Ask the
    ///   person and call [`AccountService::set_secret`].
    /// - [`AccountServiceError::Credentials`] if the store cannot be read.
    /// - [`PersistenceError::AccountNotFound`].
    pub fn secret_for_connection(&self, id: AccountId) -> Result<Secret, AccountServiceError> {
        let account = self.record(id)?.account;
        let kind = secret_kind(&account);
        self.store_for(account.secret())
            .get(id, kind)?
            .ok_or_else(|| AccountServiceError::SecretMissing {
                name: account.display_name().to_owned(),
                kind: kind.description(),
                session_only: account.secret() == SecretStorage::SessionOnly,
            })
    }

    /// What removing this account would warn about, to show before the
    /// person confirms.
    ///
    /// # Errors
    ///
    /// [`AccountServiceError::JobsRunning`] if removal would be refused, or
    /// a storage error.
    pub fn removal_warnings(&self, id: AccountId) -> Result<Vec<AccountWarning>, AccountServiceError> {
        let account = self.record(id)?.account;
        self.job_warnings(&account)
    }

    /// Removes an account and deletes its secret (AC-6).
    ///
    /// Archives, destination mail and reports are not touched.
    ///
    /// # Errors
    ///
    /// - [`AccountServiceError::JobsRunning`]: nothing was removed.
    /// - [`PersistenceError::AccountNotFound`], or another storage error.
    pub fn remove(&self, id: AccountId) -> Result<Removed, AccountServiceError> {
        let account = self.record(id)?.account;
        let mut warnings = self.job_warnings(&account)?;
        if !self.accounts.remove(id)? {
            return Err(PersistenceError::AccountNotFound { id: id.to_string() }.into());
        }
        self.session.forget_account(id);
        if account.secret() == SecretStorage::CredentialStore {
            for kind in SecretKind::ALL {
                self.delete_secret(id, (SecretStorage::CredentialStore, kind), &mut warnings);
            }
        }
        Ok(Removed { warnings })
    }

    /// Remembers a connection test's outcome (AC-3).
    ///
    /// # Errors
    ///
    /// [`PersistenceError::AccountNotFound`], or another storage error.
    pub fn record_connection_test(
        &self,
        id: AccountId,
        result: &ConnectionTestResult,
    ) -> Result<(), AccountServiceError> {
        Ok(self.accounts.record_connection_test(id, result)?)
    }

    /// Pins a certificate the person has accepted after seeing its details (SEC-4).
    ///
    /// # Errors
    ///
    /// See [`AccountRepository::pin_certificate`].
    pub fn pin_certificate(&self, id: AccountId, fingerprint: Sha256Fingerprint) -> Result<Saved, AccountServiceError> {
        let record = self.accounts.pin_certificate(id, fingerprint)?;
        Ok(Saved {
            account: AccountSummary::from(&record),
            warnings: Vec::new(),
        })
    }

    /// Checks that a transfer does not read and write the same folder of the
    /// same mailbox (AC-7). `shares_address` is what DNS said; see
    /// [`super::same_mailbox`].
    ///
    /// # Errors
    ///
    /// [`AccountServiceError::Invalid`] with
    /// [`AccountError::SameSourceAndDestination`], or a storage error.
    pub fn check_transfer(
        &self,
        source: (AccountId, &[u8]),
        destination: (AccountId, &[u8]),
        shares_address: bool,
    ) -> Result<EndpointCheck, AccountServiceError> {
        let source_account = self.record(source.0)?.account;
        let destination_account = self.record(destination.0)?.account;
        Ok(check_transfer_endpoints(
            TransferEndpoint {
                account: &source_account,
                folder_wire_name: source.1,
            },
            TransferEndpoint {
                account: &destination_account,
                folder_wire_name: destination.1,
            },
            shares_address,
        )?)
    }

    fn record(&self, id: AccountId) -> Result<AccountRecord, AccountServiceError> {
        self.accounts
            .get(id)?
            .ok_or_else(|| PersistenceError::AccountNotFound { id: id.to_string() }.into())
    }

    fn store_for(&self, storage: SecretStorage) -> &'a dyn CredentialStore {
        match storage {
            SecretStorage::CredentialStore => self.stored,
            SecretStorage::SessionOnly => self.session,
        }
    }

    fn job_warnings(&self, account: &Account) -> Result<Vec<AccountWarning>, AccountServiceError> {
        let usage = self.jobs.usage(account.id())?;
        if usage.running > 0 {
            return Err(AccountServiceError::JobsRunning {
                name: account.display_name().to_owned(),
                count: usage.running,
            });
        }
        Ok(if usage.paused > 0 {
            vec![AccountWarning::PausedJobsNeedReauthentication { count: usage.paused }]
        } else {
            Vec::new()
        })
    }

    /// Deletes one secret, turning a failure into a warning.
    fn delete_secret(&self, id: AccountId, place: (SecretStorage, SecretKind), warnings: &mut Vec<AccountWarning>) {
        if let Err(error) = self.store_for(place.0).delete(id, place.1) {
            warnings.push(AccountWarning::SecretNotDeleted {
                kind: place.1.description(),
                error,
            });
        }
    }
}
