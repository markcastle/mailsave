//! The account and folder commands, without Tauri around them.
//!
//! Each function here is what one command of spec section 12 does: it
//! checks what the window sent, calls one of the engine's use cases on an
//! [`Engine`] job (see [`crate::engine`] for the threading), and turns the
//! answer into a DTO or an [`AppError`]. The rules themselves (what makes an
//! account valid, which profile needs an acknowledgement, what a connection
//! test does) are the engine's: the `mailsave` command line gets the same
//! answers from the same calls. [`crate::commands`] wraps these in Tauri
//! commands; the tests in `tests/` call them directly.
//!
//! # Secrets go in and never come out (SE-2)
//!
//! A password arrives only as a [`Password`], a write-only value: it can be
//! read from JSON, but not printed, serialised or sent back. It reaches the
//! engine as a [`Secret`] and is stored in the operating system's credential
//! store, or for "do not save the password" in memory until MailSave closes
//! (AC-5). No response, event or error of this module has a field that
//! could hold one; a test with a canary password checks every command.

use std::sync::Arc;

use mailsave_core::accounts::{
    Account, AccountService, AccountServiceError, AccountSummary, AuthMode, NewAccount, SecretStorage,
};
use mailsave_core::connection::{
    CertificateInspection, ConnectionError, ConnectionTestReport, FailureReport, FolderListReport, InventoryOptions,
    InventoryProgress, LegacyDiagnosisReport,
};
use mailsave_core::credentials::Secret;
use mailsave_core::ids::AccountId;
use mailsave_core::persistence::PersistenceError;
use mailsave_core::security::{
    ChoiceError, ProfileChoice, ProfileRequest, Sha256Fingerprint, TlsWrapping, choose_profile,
};
use serde::{Deserialize, Serialize};

use crate::engine::Engine;
use crate::error::{AppError, ErrorCode, sentence};

/// The event that carries an inventory's progress, one per folder stage.
pub const INVENTORY_PROGRESS_EVENT: &str = "inventory_progress";

/// The three profiles a person can pick in the account form. Pinned
/// certificate is reached by accepting a certificate, not by picking it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum SecurityChoice {
    /// TLS 1.2 or 1.3, certificate checked against the trust store.
    Strict,
    /// Old TLS allowed. Weak.
    LegacyTls,
    /// No encryption. Weak.
    Plaintext,
}

impl From<SecurityChoice> for ProfileChoice {
    fn from(choice: SecurityChoice) -> Self {
        match choice {
            SecurityChoice::Strict => Self::Strict,
            SecurityChoice::LegacyTls => Self::LegacyTls,
            SecurityChoice::Plaintext => Self::Plaintext,
        }
    }
}

impl From<ProfileChoice> for SecurityChoice {
    fn from(choice: ProfileChoice) -> Self {
        match choice {
            ProfileChoice::Strict => Self::Strict,
            ProfileChoice::LegacyTls => Self::LegacyTls,
            ProfileChoice::Plaintext => Self::Plaintext,
        }
    }
}

/// How TLS starts on a connection that uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ConnectionChoice {
    /// TLS from the first byte, usually port 993.
    ImplicitTls,
    /// A required `STARTTLS` upgrade, usually port 143 (SEC-9).
    Starttls,
}

/// Where the password is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum PasswordStorage {
    /// The operating system's credential store (SE-1).
    CredentialStore,
    /// Memory only, until MailSave closes (AC-5).
    SessionOnly,
}

/// The account form, as the window sends it to `save_account`. Has no
/// password field: the password is a separate, write-only argument.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AccountForm {
    /// The account to change, or absent for a new account.
    pub id: Option<String>,
    /// The name shown in lists.
    pub display_name: String,
    /// An email address shown next to the account; only a label.
    pub email_label: Option<String>,
    /// The mail server.
    pub host: String,
    /// The port, or absent for the profile's usual one (AC-2).
    pub port: Option<u16>,
    /// The security profile.
    pub security: SecurityChoice,
    /// How TLS starts. Ignored for Plaintext.
    pub connection: ConnectionChoice,
    /// Keep a certificate pinned earlier, when editing a pinned account.
    pub keep_pinned_certificate: bool,
    /// The person has been shown what the chosen weak profile exposes and
    /// agreed (SEC-5). Only needed when the account does not have that
    /// profile yet.
    pub risk_accepted: bool,
    /// The login name.
    pub username: String,
    /// Where the password is kept.
    pub password_storage: PasswordStorage,
}

/// A password from the window. Write-only: it can be read from JSON and
/// handed to the engine, and nothing else. Its `Debug` hides it, and it
/// does not implement `Serialize`.
pub struct Password(Secret);

impl Password {
    /// Wraps a password (tests build their requests with this).
    pub fn new(value: String) -> Self {
        Self(Secret::new(value))
    }

    fn into_secret(self) -> Result<Secret, AppError> {
        if self.0.expose().is_empty() {
            return Err(AppError::new(ErrorCode::InvalidRequest, "The password is empty."));
        }
        Ok(self.0)
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(hidden)")
    }
}

impl<'de> Deserialize<'de> for Password {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// One profile the form offers, with the engine's own words for what it
/// exposes, so the acknowledgement step shows exactly those (SEC-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProfileOption {
    /// The profile.
    pub choice: SecurityChoice,
    /// Its name as people read it.
    pub name: &'static str,
    /// True for the profiles that need an acknowledgement and show a badge.
    pub weak: bool,
    /// What it exposes, in plain words; absent for Strict.
    pub exposure: Option<&'static str>,
}

/// An account that was saved, and what the person should know about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SavedAccount {
    /// The account as now saved.
    pub account: AccountSummary,
    /// Sentences to show, usually none.
    pub warnings: Vec<String>,
}

/// An account that was removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RemovedAccount {
    /// The removed account's ID.
    pub id: String,
    /// Sentences to show, usually none.
    pub warnings: Vec<String>,
}

/// What `list_folders` found: the folders, or the connection failure that
/// stopped it. A failure is a result to show, like a failed connection
/// test, not an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum FoldersOutcome {
    /// The folders, with their inventory when one was asked for.
    Listed {
        /// The report.
        report: Box<FolderListReport>,
    },
    /// The connection stopped at one of its phases.
    Failed {
        /// Where and why.
        failure: Box<FailureReport>,
    },
}

/// What the opt-in Legacy TLS diagnostic found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum DiagnosisOutcome {
    /// The server answered the Legacy TLS handshake.
    Diagnosed {
        /// What it offered.
        report: Box<LegacyDiagnosisReport>,
    },
    /// Even Legacy TLS could not complete a handshake, or the server could
    /// not be reached.
    Failed {
        /// Where and why.
        failure: Box<FailureReport>,
    },
}

/// The payload of [`INVENTORY_PROGRESS_EVENT`]. A hint: the final
/// `list_folders` answer is authoritative (spec section 12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InventoryProgressEvent {
    /// The operation the window chose when it asked for the inventory.
    pub operation_id: String,
    /// Increases with every event of the operation, from 1.
    pub revision: u64,
    /// One folder's stage.
    pub progress: InventoryProgress,
}

/// Where inventory progress goes: in the app, an event to the window.
pub type ProgressSink = Arc<dyn Fn(InventoryProgressEvent) + Send + Sync>;

/// The account service's error as the window sees it.
pub(crate) fn service_error(error: &AccountServiceError) -> AppError {
    let code = match error {
        AccountServiceError::Invalid(_) => ErrorCode::InvalidAccount,
        AccountServiceError::Storage(PersistenceError::AccountNotFound { .. })
        | AccountServiceError::NoSuchAccount { .. }
        | AccountServiceError::AmbiguousAccount { .. } => ErrorCode::AccountNotFound,
        AccountServiceError::Storage(_) => ErrorCode::DatabaseFailed,
        AccountServiceError::Credentials(credential) if credential.offers_session_only() => {
            ErrorCode::CredentialStoreUnavailable
        }
        AccountServiceError::Credentials(_) => ErrorCode::CredentialStoreFailed,
        AccountServiceError::JobsRunning { .. } => ErrorCode::AccountInUse,
        AccountServiceError::SecretMissing { .. } => ErrorCode::CredentialStoreFailed,
    };
    AppError::new(code, sentence(&error.to_string()))
}

pub(crate) fn account_id(text: &str) -> Result<AccountId, AppError> {
    AccountId::parse(text.trim())
        .map_err(|_| AppError::new(ErrorCode::InvalidRequest, "That is not the ID of an account."))
}

fn warning_lines(warnings: &[impl ToString]) -> Vec<String> {
    warnings.iter().map(|warning| sentence(&warning.to_string())).collect()
}

/// The profiles the account form offers, strongest first.
#[must_use]
pub fn profile_options() -> Vec<ProfileOption> {
    ProfileChoice::ALL
        .into_iter()
        .map(|choice| ProfileOption {
            choice: choice.into(),
            name: choice.name(),
            weak: choice.exposure().is_some(),
            exposure: choice.exposure().map(|exposure| exposure.statement()),
        })
        .collect()
}

/// `list_accounts`: every saved account, without secrets.
///
/// # Errors
///
/// [`ErrorCode::DatabaseFailed`] if the database cannot be read.
pub async fn list(engine: &Engine) -> Result<Vec<AccountSummary>, AppError> {
    engine
        .run(|worker| worker.with_accounts(|accounts| accounts.list().map_err(|error| service_error(&error))))
        .await
}

/// `save_account`: creates the account in `form`, or changes it when the
/// form has an ID, with its password if one is given.
///
/// # Errors
///
/// - [`ErrorCode::InvalidRequest`] for a malformed ID or an empty password.
/// - [`ErrorCode::AcknowledgementRequired`] when a weak profile is chosen
///   for the first time without `riskAccepted`; nothing was saved.
/// - [`ErrorCode::InvalidAccount`] for settings the engine refuses.
/// - [`ErrorCode::CredentialStoreUnavailable`] when the system store cannot
///   keep the password; nothing was saved. The window offers session-only.
/// - [`ErrorCode::AccountNotFound`] or [`ErrorCode::DatabaseFailed`].
pub async fn save(engine: &Engine, form: AccountForm, password: Option<Password>) -> Result<SavedAccount, AppError> {
    let id = form.id.as_deref().map(account_id).transpose()?;
    let secret = password.map(Password::into_secret).transpose()?;
    let request = ProfileRequest {
        choice: form.security.into(),
        wrapping: match form.connection {
            ConnectionChoice::ImplicitTls => TlsWrapping::Implicit,
            ConnectionChoice::Starttls => TlsWrapping::StartTls,
        },
        keep_pinned_certificate: form.keep_pinned_certificate,
        risk_accepted: form.risk_accepted,
    };
    engine
        .run(move |worker| {
            let now = worker.clock().now();
            worker.with_accounts(|accounts| {
                let current = id
                    .map(|id| accounts.account(id))
                    .transpose()
                    .map_err(|error| service_error(&error))?;
                let security = choose_profile(&request, current.as_ref().map(Account::security), now).map_err(
                    |ChoiceError::AcknowledgementNeeded(exposure)| {
                        AppError::new(
                            ErrorCode::AcknowledgementRequired,
                            format!(
                                "{} Nothing was saved. Confirm that you understand to choose it.",
                                exposure.statement()
                            ),
                        )
                    },
                )?;
                let new = NewAccount {
                    id: id.unwrap_or_else(AccountId::new_random),
                    display_name: form.display_name,
                    email_label: form.email_label.filter(|label| !label.trim().is_empty()),
                    host: form.host,
                    port: form.port,
                    security,
                    username: form.username,
                    // Microsoft sign-in arrives in a later version; an
                    // account saved by the command line keeps its own.
                    auth: current
                        .as_ref()
                        .map_or(AuthMode::Password, |account| account.auth().clone()),
                    secret: match form.password_storage {
                        PasswordStorage::CredentialStore => SecretStorage::CredentialStore,
                        PasswordStorage::SessionOnly => SecretStorage::SessionOnly,
                    },
                };
                let saved = if current.is_some() {
                    accounts.edit(new, secret)
                } else {
                    accounts.create(new, secret)
                }
                .map_err(|error| service_error(&error))?;
                Ok(SavedAccount {
                    account: saved.account,
                    warnings: warning_lines(&saved.warnings),
                })
            })
        })
        .await
}

/// `set_account_password`: saves a new password where the account keeps it
/// (the write-only secret call of spec section 12). Also how a session-only
/// password is entered after MailSave was restarted.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`], [`ErrorCode::AccountNotFound`] or a
/// credential store error.
pub async fn set_password(engine: &Engine, id: &str, password: Password) -> Result<AccountSummary, AppError> {
    let id = account_id(id)?;
    let secret = password.into_secret()?;
    engine
        .run(move |worker| {
            worker.with_accounts(|accounts| {
                accounts
                    .set_secret(id, &secret)
                    .and_then(|()| accounts.summary(id))
                    .map_err(|error| service_error(&error))
            })
        })
        .await
}

/// `remove_account`: removes the account and its saved password (AC-6).
/// Archives, mail on servers and reports are not touched.
///
/// # Errors
///
/// [`ErrorCode::AccountInUse`], [`ErrorCode::AccountNotFound`] or
/// [`ErrorCode::DatabaseFailed`].
pub async fn remove(engine: &Engine, id: &str) -> Result<RemovedAccount, AppError> {
    let id = account_id(id)?;
    engine
        .run(move |worker| {
            worker.with_accounts(|accounts: AccountService<'_>| {
                let removed = accounts.remove(id).map_err(|error| service_error(&error))?;
                Ok(RemovedAccount {
                    id: id.to_string(),
                    warnings: warning_lines(&removed.warnings),
                })
            })
        })
        .await
}

/// `test_account`: the connection test, every phase, read-only (AC-3,
/// AC-4). A failed test is a report, not an error.
///
/// # Errors
///
/// Only when there is no such account or the result cannot be saved.
pub async fn test(engine: &Engine, id: &str) -> Result<ConnectionTestReport, AppError> {
    let id = account_id(id)?;
    engine
        .run(move |worker| {
            worker
                .with_connections(async |service| service.test_connection(id).await)?
                .map_err(|error| service_error(&error))
        })
        .await
}

/// `list_folders`: the folder list, and with `inventory` the count of each
/// folder, read-only. With an `operation_id` the inventory reports its
/// progress to `progress` and can be stopped with [`cancel_inventory`].
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for a bad or busy operation ID, or an
/// account error. A connection that fails is [`FoldersOutcome::Failed`].
pub async fn folders(
    engine: &Engine,
    id: &str,
    inventory: bool,
    operation_id: Option<String>,
    progress: ProgressSink,
) -> Result<FoldersOutcome, AppError> {
    let id = account_id(id)?;
    let registration = operation_id
        .as_deref()
        .map(|operation| engine.register_inventory(operation))
        .transpose()?;
    engine
        .run(move |worker| {
            let listed = worker.with_connections(async |service| {
                if !inventory {
                    return service.list_folders(id).await;
                }
                let cancel = registration
                    .as_ref()
                    .map(|registered| registered.flag().clone())
                    .unwrap_or_default();
                let operation_id = operation_id.unwrap_or_default();
                let mut revision = 0;
                service
                    .inventory_with_progress(id, InventoryOptions::default(), &cancel, &mut |stage| {
                        revision += 1;
                        progress(InventoryProgressEvent {
                            operation_id: operation_id.clone(),
                            revision,
                            progress: stage.clone(),
                        });
                    })
                    .await
            })?;
            drop(registration);
            match listed {
                Ok(report) => Ok(FoldersOutcome::Listed {
                    report: Box::new(report),
                }),
                Err(ConnectionError::Failed(failure)) => Ok(FoldersOutcome::Failed {
                    failure: Box::new(FailureReport::from(&failure)),
                }),
                Err(ConnectionError::Account(error)) => Err(service_error(&error)),
            }
        })
        .await
}

/// `cancel_inventory`: asks a running inventory to stop after the folder it
/// is counting. False if it is not running (it may have just finished).
#[must_use]
pub fn cancel_inventory(engine: &Engine, operation_id: &str) -> bool {
    engine.cancel_inventory(operation_id)
}

/// `inspect_certificate`: connects as far as TLS with the account's own
/// profile and shows the certificate (SEC-4). Sends no password.
///
/// # Errors
///
/// Only an account error.
pub async fn inspect(engine: &Engine, id: &str) -> Result<CertificateInspection, AppError> {
    let id = account_id(id)?;
    engine
        .run(move |worker| {
            worker
                .with_connections(async |service| service.inspect_certificate(id).await)?
                .map_err(|error| service_error(&error))
        })
        .await
}

/// `pin_certificate`: pins the certificate the person looked at and
/// accepted (SEC-4). The server is asked again first, and nothing is pinned
/// unless it still presents a certificate that fails its check with
/// exactly `fingerprint`.
///
/// # Errors
///
/// - [`ErrorCode::InvalidRequest`] for a malformed fingerprint, or when the
///   account's profile already accepts the server or pinning would not help.
/// - [`ErrorCode::CertificateChanged`] when the server now presents another
///   certificate.
/// - An account error.
pub async fn pin(engine: &Engine, id: &str, fingerprint: &str) -> Result<AccountSummary, AppError> {
    let id = account_id(id)?;
    let accepted = Sha256Fingerprint::parse(fingerprint)
        .map_err(|error| AppError::new(ErrorCode::InvalidRequest, sentence(&error.to_string())))?;
    engine
        .run(move |worker| {
            let inspection = worker
                .with_connections(async |service| service.inspect_certificate(id).await)?
                .map_err(|error| service_error(&error))?;
            let presented = inspection
                .pinnable_fingerprint
                .as_deref()
                .and_then(|text| Sha256Fingerprint::parse(text).ok());
            match presented {
                Some(presented) if presented == accepted => {}
                Some(presented) => {
                    return Err(AppError::new(
                        ErrorCode::CertificateChanged,
                        format!(
                            "Nothing was pinned: the server now presents a different certificate (SHA-256 \
                             {presented})."
                        ),
                    ));
                }
                None if inspection.accepted => {
                    return Err(AppError::new(
                        ErrorCode::InvalidRequest,
                        "Nothing was pinned: this account's security profile already accepts the server's \
                         certificate.",
                    ));
                }
                None => {
                    return Err(AppError::new(
                        ErrorCode::InvalidRequest,
                        "Nothing was pinned: the connection fails for a reason pinning cannot fix.",
                    ));
                }
            }
            worker.with_accounts(|accounts| {
                accounts
                    .pin_certificate(id, accepted)
                    .map(|saved| saved.account)
                    .map_err(|error| service_error(&error))
            })
        })
        .await
}

/// `diagnose_account`: the opt-in Legacy TLS diagnostic. One handshake with
/// weaker settings than the account allows, no password sent, nothing
/// changed. Only ever run when the person asks.
///
/// # Errors
///
/// Only an account error. A server that cannot be diagnosed is
/// [`DiagnosisOutcome::Failed`].
pub async fn diagnose(engine: &Engine, id: &str) -> Result<DiagnosisOutcome, AppError> {
    let id = account_id(id)?;
    engine
        .run(
            move |worker| match worker.with_connections(async |service| service.diagnose_legacy_tls(id).await)? {
                Ok(report) => Ok(DiagnosisOutcome::Diagnosed {
                    report: Box::new(report),
                }),
                Err(ConnectionError::Failed(failure)) => Ok(DiagnosisOutcome::Failed {
                    failure: Box::new(FailureReport::from(&failure)),
                }),
                Err(ConnectionError::Account(error)) => Err(service_error(&error)),
            },
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailsave_core::credentials::CredentialError;

    #[test]
    fn the_form_offers_three_profiles_with_the_engines_own_exposure_text() {
        let options = profile_options();
        let choices: Vec<SecurityChoice> = options.iter().map(|option| option.choice).collect();
        assert_eq!(
            choices,
            [
                SecurityChoice::Strict,
                SecurityChoice::LegacyTls,
                SecurityChoice::Plaintext
            ]
        );
        assert!(!options[0].weak && options[0].exposure.is_none());
        assert!(options[2].weak);
        assert!(options[2].exposure.unwrap().contains("not encrypted"));
        for option in &options {
            assert_eq!(SecurityChoice::from(ProfileChoice::from(option.choice)), option.choice);
        }
    }

    #[test]
    fn a_password_is_write_only() {
        let password: Password = serde_json::from_str("\"canary-hidden-1\"").unwrap();
        assert_eq!(format!("{password:?}"), "Password(hidden)");
        assert_eq!(password.into_secret().unwrap().expose(), "canary-hidden-1");
        let empty = Password::new(String::new()).into_secret().unwrap_err();
        assert_eq!(empty.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn the_form_refuses_unknown_fields_such_as_a_password() {
        let json = r#"{"displayName":"A","emailLabel":null,"host":"h","port":null,"security":"strict",
            "connection":"implicit_tls","keepPinnedCertificate":false,"riskAccepted":false,"username":"u",
            "passwordStorage":"session_only","password":"x"}"#;
        let error = serde_json::from_str::<AccountForm>(json).unwrap_err();
        assert!(error.to_string().contains("unknown field `password`"), "{error}");
    }

    #[test]
    fn account_service_errors_get_codes_the_window_can_act_on() {
        let cases = [
            (
                AccountServiceError::Credentials(CredentialError::Unavailable {
                    detail: "locked".into(),
                }),
                ErrorCode::CredentialStoreUnavailable,
            ),
            (
                AccountServiceError::Credentials(CredentialError::Unreadable {
                    kind: "password",
                    detail: "x".into(),
                }),
                ErrorCode::CredentialStoreFailed,
            ),
            (
                AccountServiceError::JobsRunning {
                    name: "A".into(),
                    count: 1,
                },
                ErrorCode::AccountInUse,
            ),
            (
                AccountServiceError::NoSuchAccount { reference: "x".into() },
                ErrorCode::AccountNotFound,
            ),
            (
                AccountServiceError::Storage(PersistenceError::NoDataDirectory),
                ErrorCode::DatabaseFailed,
            ),
            (
                AccountServiceError::SecretMissing {
                    name: "A".into(),
                    kind: "password",
                    session_only: true,
                },
                ErrorCode::CredentialStoreFailed,
            ),
        ];
        for (error, code) in cases {
            let mapped = service_error(&error);
            assert_eq!(mapped.code, code, "{error}");
            assert!(mapped.message.ends_with('.'));
        }
    }

    #[test]
    fn an_id_that_is_not_one_is_refused() {
        assert_eq!(account_id("nope").unwrap_err().code, ErrorCode::InvalidRequest);
        let id = AccountId::new_random();
        assert_eq!(account_id(&format!(" {id} ")).unwrap(), id);
    }
}
