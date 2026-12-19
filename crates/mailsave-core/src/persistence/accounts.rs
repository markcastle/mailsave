//! Saved accounts in the `accounts` table.
//!
//! This is the SQLite side of [`AccountRepository`]. Its job is translation
//! and nothing more: an [`Account`] becomes a row, and a row becomes an
//! [`Account`] only through the account's own constructor. So the rules of
//! [`crate::accounts`] and [`crate::security`] apply to every account loaded,
//! not just to ones typed in.
//!
//! # How a security profile is stored
//!
//! | Column | Strict | Pinned | Legacy TLS | Legacy TLS, pinned | Plaintext |
//! |---|---|---|---|---|---|
//! | `security_profile` | `strict` | `pinned` | `legacy_tls` | `legacy_tls_pinned` | `plaintext` |
//! | `tls_wrapping` | `implicit` or `starttls` | same | same | same | empty |
//! | `pinned_fingerprint` | empty | 64 hex digits | empty | 64 hex digits | empty |
//! | `acknowledged_at` | empty | empty | when the user agreed | when the user agreed | when the user agreed |
//!
//! A row whose columns do not match its profile exactly (a fingerprint on a
//! Strict account, a Plaintext account with no acknowledgement time) is not
//! guessed at. It is reported as [`PersistenceError::InvalidAccountRow`]
//! naming the account, and left unchanged (AGENTS.md: never silently repair
//! user data). The same happens to a row whose values are valid but not in
//! the normal form this code writes, for example a host in capitals.
//!
//! The acknowledgement of a weak profile is rebuilt from its stored time
//! with the crate-private `restored` constructors. Loading an account is
//! not the user agreeing again, and nothing outside the crate can use that
//! path to make a weak profile.
//!
//! No secret is ever written here (SE-2): the `secret_storage` column only
//! says whether the secret is in the operating system's store or kept for
//! the session.

use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior};

use super::database::AppDatabase;
use super::error::{PersistenceError, sqlite_error};
use crate::accounts::{
    Account, AccountRecord, AccountRepository, AuthMode, ConnectionPhase, ConnectionTestOutcome, ConnectionTestResult,
    NewAccount, SecretStorage,
};
use crate::clock::Timestamp;
use crate::ids::AccountId;
use crate::security::{
    CertificateCheck, LegacyTlsAcknowledgement, PlaintextAcknowledgement, SecurityProfile, SecurityProfileKind,
    Sha256Fingerprint, TlsWrapping,
};

/// Every column, in the order [`AccountRow`] reads them.
const COLUMNS: &str = "id, display_name, email_label, host, port, security_profile, tls_wrapping, \
                       pinned_fingerprint, acknowledged_at, username, auth_mode, oauth_tenant_id, oauth_client_id, \
                       secret_storage, last_test_at, last_test_outcome, last_test_phase, created_at, updated_at";

/// [`AccountRepository`] on the application database. Get one from
/// [`AppDatabase::accounts`].
#[derive(Debug)]
pub struct SqliteAccountRepository<'db> {
    db: &'db AppDatabase,
}

impl<'db> SqliteAccountRepository<'db> {
    pub(crate) fn new(db: &'db AppDatabase) -> Self {
        Self { db }
    }

    fn transaction(&self) -> Result<Transaction<'db>, PersistenceError> {
        Transaction::new_unchecked(self.db.conn(), TransactionBehavior::Immediate)
            .map_err(sqlite_error("start a change"))
    }
}

impl AccountRepository for SqliteAccountRepository<'_> {
    fn add(&self, account: &Account) -> Result<AccountRecord, PersistenceError> {
        let now = self.db.now();
        let columns = AccountColumns::of(account);
        let tx = self.transaction()?;
        let exists = load(&tx, account.id())?.is_some();
        if exists {
            return Err(PersistenceError::AccountExists {
                id: account.id().to_string(),
            });
        }
        tx.execute(
            "INSERT INTO accounts (id, display_name, email_label, host, port, security_profile, tls_wrapping,
                 pinned_fingerprint, acknowledged_at, username, auth_mode, oauth_tenant_id, oauth_client_id,
                 secret_storage, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)",
            rusqlite::params![
                columns.id,
                columns.display_name,
                columns.email_label,
                columns.host,
                columns.port,
                columns.security_profile,
                columns.tls_wrapping,
                columns.pinned_fingerprint,
                columns.acknowledged_at,
                columns.username,
                columns.auth_mode,
                columns.oauth_tenant_id,
                columns.oauth_client_id,
                columns.secret_storage,
                now.to_rfc3339(),
            ],
        )
        .map_err(sqlite_error("save the account"))?;
        tx.commit().map_err(sqlite_error("save the account"))?;
        Ok(AccountRecord {
            account: account.clone(),
            created_at: now,
            updated_at: now,
            last_test: None,
        })
    }

    fn get(&self, id: AccountId) -> Result<Option<AccountRecord>, PersistenceError> {
        load(self.db.conn(), id)
    }

    fn list(&self) -> Result<Vec<AccountRecord>, PersistenceError> {
        let failed = || sqlite_error("read the saved accounts");
        let mut statement = self
            .db
            .conn()
            .prepare(&format!(
                "SELECT {COLUMNS} FROM accounts ORDER BY display_name COLLATE NOCASE, id"
            ))
            .map_err(failed())?;
        let rows: Vec<AccountRow> = statement
            .query_map([], AccountRow::read)
            .and_then(Iterator::collect)
            .map_err(failed())?;
        rows.into_iter().map(AccountRow::into_record).collect()
    }

    fn update(&self, account: &Account) -> Result<AccountRecord, PersistenceError> {
        let tx = self.transaction()?;
        let record = load(&tx, account.id())?.ok_or_else(|| not_found(account.id()))?;
        let record = write_update(&tx, record, account.clone(), self.db.now())?;
        tx.commit().map_err(sqlite_error("save the account"))?;
        Ok(record)
    }

    fn remove(&self, id: AccountId) -> Result<bool, PersistenceError> {
        let removed = self
            .db
            .conn()
            .execute("DELETE FROM accounts WHERE id = ?1", [id.to_string()])
            .map_err(sqlite_error("remove the account"))?;
        Ok(removed > 0)
    }

    fn record_connection_test(&self, id: AccountId, result: &ConnectionTestResult) -> Result<(), PersistenceError> {
        let (outcome, phase) = match result.outcome {
            ConnectionTestOutcome::Succeeded => ("succeeded", None),
            ConnectionTestOutcome::Failed(phase) => ("failed", Some(phase.as_str())),
        };
        let changed = self
            .db
            .conn()
            .execute(
                "UPDATE accounts SET last_test_at = ?2, last_test_outcome = ?3, last_test_phase = ?4 WHERE id = ?1",
                (id.to_string(), result.tested_at.to_rfc3339(), outcome, phase),
            )
            .map_err(sqlite_error("save the connection test result"))?;
        if changed == 0 {
            return Err(not_found(id));
        }
        Ok(())
    }

    fn pin_certificate(
        &self,
        id: AccountId,
        fingerprint: Sha256Fingerprint,
    ) -> Result<AccountRecord, PersistenceError> {
        let tx = self.transaction()?;
        let record = load(&tx, id)?.ok_or_else(|| not_found(id))?;
        let security = record.account.security().with_pinned_certificate(fingerprint)?;
        let account = record.account.clone().with_security(security)?;
        let record = write_update(&tx, record, account, self.db.now())?;
        tx.commit().map_err(sqlite_error("save the pinned certificate"))?;
        Ok(record)
    }
}

fn not_found(id: AccountId) -> PersistenceError {
    PersistenceError::AccountNotFound { id: id.to_string() }
}

fn load(conn: &rusqlite::Connection, id: AccountId) -> Result<Option<AccountRecord>, PersistenceError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM accounts WHERE id = ?1"),
        [id.to_string()],
        AccountRow::read,
    )
    .optional()
    .map_err(sqlite_error("read the account"))?
    .map(AccountRow::into_record)
    .transpose()
}

/// Writes `account` over `previous`, forgetting the last test when the
/// connection settings changed.
fn write_update(
    tx: &Transaction<'_>,
    previous: AccountRecord,
    account: Account,
    now: Timestamp,
) -> Result<AccountRecord, PersistenceError> {
    let old = &previous.account;
    let connection_changed = old.host() != account.host()
        || old.port() != account.port()
        || old.security() != account.security()
        || old.username() != account.username()
        || old.auth() != account.auth();
    let last_test = if connection_changed { None } else { previous.last_test };
    let columns = AccountColumns::of(&account);
    let test = TestColumns::of(last_test.as_ref());
    tx.execute(
        "UPDATE accounts SET display_name = ?2, email_label = ?3, host = ?4, port = ?5, security_profile = ?6,
             tls_wrapping = ?7, pinned_fingerprint = ?8, acknowledged_at = ?9, username = ?10, auth_mode = ?11,
             oauth_tenant_id = ?12, oauth_client_id = ?13, secret_storage = ?14, last_test_at = ?15,
             last_test_outcome = ?16, last_test_phase = ?17, updated_at = ?18
         WHERE id = ?1",
        rusqlite::params![
            columns.id,
            columns.display_name,
            columns.email_label,
            columns.host,
            columns.port,
            columns.security_profile,
            columns.tls_wrapping,
            columns.pinned_fingerprint,
            columns.acknowledged_at,
            columns.username,
            columns.auth_mode,
            columns.oauth_tenant_id,
            columns.oauth_client_id,
            columns.secret_storage,
            test.at,
            test.outcome,
            test.phase,
            now.to_rfc3339(),
        ],
    )
    .map_err(sqlite_error("save the account"))?;
    Ok(AccountRecord {
        account,
        created_at: previous.created_at,
        updated_at: now,
        last_test,
    })
}

/// The account's own columns, as written. Used both to write a row and to
/// check that a row read back is in exactly this form.
#[derive(Debug, PartialEq, Eq)]
struct AccountColumns {
    id: String,
    display_name: String,
    email_label: Option<String>,
    host: String,
    port: i64,
    security_profile: String,
    tls_wrapping: Option<String>,
    pinned_fingerprint: Option<String>,
    acknowledged_at: Option<String>,
    username: String,
    auth_mode: String,
    oauth_tenant_id: Option<String>,
    oauth_client_id: Option<String>,
    secret_storage: String,
}

impl AccountColumns {
    fn of(account: &Account) -> Self {
        let security = account.security();
        let (wrapping, acknowledged_at) = match security {
            SecurityProfile::Strict { wrapping } | SecurityProfile::Pinned { wrapping, .. } => (Some(*wrapping), None),
            SecurityProfile::LegacyTls {
                wrapping,
                acknowledgement,
                ..
            } => (Some(*wrapping), Some(acknowledgement.acknowledged_at())),
            SecurityProfile::Plaintext { acknowledgement } => (None, Some(acknowledgement.acknowledged_at())),
        };
        let pinned_fingerprint = match security.certificate_check() {
            Some(CertificateCheck::Pinned(fingerprint)) => Some(fingerprint.to_hex()),
            _ => None,
        };
        let (auth_mode, oauth_tenant_id, oauth_client_id) = match account.auth() {
            AuthMode::Password => ("password", None, None),
            AuthMode::MicrosoftOAuth { tenant_id, client_id } => {
                ("microsoft_oauth", tenant_id.clone(), client_id.clone())
            }
        };
        Self {
            id: account.id().to_string(),
            display_name: account.display_name().to_owned(),
            email_label: account.email_label().map(str::to_owned),
            host: account.host().as_str().to_owned(),
            port: i64::from(account.port()),
            security_profile: security.kind().as_str().to_owned(),
            tls_wrapping: wrapping.map(|wrapping| wrapping_text(wrapping).to_owned()),
            pinned_fingerprint,
            acknowledged_at: acknowledged_at.map(Timestamp::to_rfc3339),
            username: account.username().to_owned(),
            auth_mode: auth_mode.to_owned(),
            oauth_tenant_id,
            oauth_client_id,
            secret_storage: match account.secret() {
                SecretStorage::CredentialStore => "credential_store",
                SecretStorage::SessionOnly => "session_only",
            }
            .to_owned(),
        }
    }
}

/// The last-test columns, as written.
struct TestColumns {
    at: Option<String>,
    outcome: Option<&'static str>,
    phase: Option<&'static str>,
}

impl TestColumns {
    fn of(test: Option<&ConnectionTestResult>) -> Self {
        match test {
            None => Self {
                at: None,
                outcome: None,
                phase: None,
            },
            Some(test) => {
                let (outcome, phase) = match test.outcome {
                    ConnectionTestOutcome::Succeeded => ("succeeded", None),
                    ConnectionTestOutcome::Failed(phase) => ("failed", Some(phase.as_str())),
                };
                Self {
                    at: Some(test.tested_at.to_rfc3339()),
                    outcome: Some(outcome),
                    phase,
                }
            }
        }
    }
}

fn wrapping_text(wrapping: TlsWrapping) -> &'static str {
    match wrapping {
        TlsWrapping::Implicit => "implicit",
        TlsWrapping::StartTls => "starttls",
    }
}

/// One row exactly as stored, before validation.
struct AccountRow {
    id: String,
    display_name: String,
    email_label: Option<String>,
    host: String,
    port: i64,
    security_profile: String,
    tls_wrapping: Option<String>,
    pinned_fingerprint: Option<String>,
    acknowledged_at: Option<String>,
    username: String,
    auth_mode: String,
    oauth_tenant_id: Option<String>,
    oauth_client_id: Option<String>,
    secret_storage: String,
    last_test_at: Option<String>,
    last_test_outcome: Option<String>,
    last_test_phase: Option<String>,
    created_at: String,
    updated_at: String,
}

impl AccountRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            display_name: row.get(1)?,
            email_label: row.get(2)?,
            host: row.get(3)?,
            port: row.get(4)?,
            security_profile: row.get(5)?,
            tls_wrapping: row.get(6)?,
            pinned_fingerprint: row.get(7)?,
            acknowledged_at: row.get(8)?,
            username: row.get(9)?,
            auth_mode: row.get(10)?,
            oauth_tenant_id: row.get(11)?,
            oauth_client_id: row.get(12)?,
            secret_storage: row.get(13)?,
            last_test_at: row.get(14)?,
            last_test_outcome: row.get(15)?,
            last_test_phase: row.get(16)?,
            created_at: row.get(17)?,
            updated_at: row.get(18)?,
        })
    }

    /// Validates the row through the domain constructors.
    fn into_record(self) -> Result<AccountRecord, PersistenceError> {
        let invalid = |reason: String| PersistenceError::InvalidAccountRow {
            id: self.id.chars().take(64).collect(),
            name: self.display_name.chars().take(80).collect(),
            reason,
        };
        let account = self.account().map_err(&invalid)?;
        // Valid but not as this code writes it (for example a host in
        // capitals): someone edited the row. Report it rather than quietly
        // saving the normalised form back on the next change.
        if AccountColumns::of(&account) != self.columns() {
            return Err(invalid(
                "a value is not in the form MailSave saves (the row was changed outside MailSave)".to_owned(),
            ));
        }
        let timestamp = |field: &str, text: &str| {
            Timestamp::parse_rfc3339(text).map_err(|error| invalid(format!("its {field} is not valid: {error}")))
        };
        let created_at = timestamp("creation time", &self.created_at)?;
        let updated_at = timestamp("change time", &self.updated_at)?;
        let last_test = self.last_test().map_err(&invalid)?;
        Ok(AccountRecord {
            account,
            created_at,
            updated_at,
            last_test,
        })
    }

    fn account(&self) -> Result<Account, String> {
        let id = AccountId::parse(&self.id).map_err(|error| error.to_string())?;
        let port = u16::try_from(self.port).map_err(|_| format!("its port {} is not valid", self.port))?;
        let new = NewAccount {
            id,
            display_name: self.display_name.clone(),
            email_label: self.email_label.clone(),
            host: self.host.clone(),
            port: Some(port),
            security: self.security()?,
            username: self.username.clone(),
            auth: self.auth()?,
            secret: match self.secret_storage.as_str() {
                "credential_store" => SecretStorage::CredentialStore,
                "session_only" => SecretStorage::SessionOnly,
                other => return Err(format!("its secret storage \"{}\" is not known", excerpt(other))),
            },
        };
        Account::new(new).map_err(|error| error.to_string())
    }

    fn security(&self) -> Result<SecurityProfile, String> {
        use SecurityProfileKind as Kind;
        let kind = Kind::parse(&self.security_profile).map_err(|error| error.to_string())?;
        let wrapping = match self.tls_wrapping.as_deref() {
            None => None,
            Some("implicit") => Some(TlsWrapping::Implicit),
            Some("starttls") => Some(TlsWrapping::StartTls),
            Some(other) => return Err(format!("its TLS mode \"{}\" is not known", excerpt(other))),
        };
        let fingerprint = self
            .pinned_fingerprint
            .as_deref()
            .map(Sha256Fingerprint::parse)
            .transpose()
            .map_err(|error| error.to_string())?;
        let acknowledged_at = self
            .acknowledged_at
            .as_deref()
            .map(Timestamp::parse_rfc3339)
            .transpose()
            .map_err(|error| format!("its acknowledgement time is not valid: {error}"))?;
        match (kind, wrapping, fingerprint, acknowledged_at) {
            (Kind::Strict, Some(wrapping), None, None) => Ok(SecurityProfile::Strict { wrapping }),
            (Kind::Pinned, Some(wrapping), Some(fingerprint), None) => {
                Ok(SecurityProfile::Pinned { wrapping, fingerprint })
            }
            (Kind::LegacyTls, Some(wrapping), None, Some(at)) => Ok(SecurityProfile::LegacyTls {
                wrapping,
                certificate: CertificateCheck::TrustStore,
                acknowledgement: LegacyTlsAcknowledgement::restored(at),
            }),
            (Kind::LegacyTlsPinned, Some(wrapping), Some(fingerprint), Some(at)) => Ok(SecurityProfile::LegacyTls {
                wrapping,
                certificate: CertificateCheck::Pinned(fingerprint),
                acknowledgement: LegacyTlsAcknowledgement::restored(at),
            }),
            (Kind::Plaintext, None, None, Some(at)) => Ok(SecurityProfile::Plaintext {
                acknowledgement: PlaintextAcknowledgement::restored(at),
            }),
            _ => Err(format!(
                "its stored security settings do not fit the {kind} profile (a TLS mode, pinned certificate \
                 or acknowledgement is missing or should not be there)"
            )),
        }
    }

    fn auth(&self) -> Result<AuthMode, String> {
        match self.auth_mode.as_str() {
            "password" => {
                if self.oauth_tenant_id.is_some() || self.oauth_client_id.is_some() {
                    return Err("it signs in with a password but records Microsoft sign-in details".to_owned());
                }
                Ok(AuthMode::Password)
            }
            "microsoft_oauth" => Ok(AuthMode::MicrosoftOAuth {
                tenant_id: self.oauth_tenant_id.clone(),
                client_id: self.oauth_client_id.clone(),
            }),
            other => Err(format!("its sign-in method \"{}\" is not known", excerpt(other))),
        }
    }

    fn last_test(&self) -> Result<Option<ConnectionTestResult>, String> {
        let outcome = match (self.last_test_outcome.as_deref(), self.last_test_phase.as_deref()) {
            (None, None) => None,
            (Some("succeeded"), None) => Some(ConnectionTestOutcome::Succeeded),
            (Some("failed"), Some(phase)) => Some(ConnectionTestOutcome::Failed(
                ConnectionPhase::parse(phase)
                    .ok_or_else(|| format!("its last test phase \"{}\" is not known", excerpt(phase)))?,
            )),
            _ => return Err("its last connection test result is not valid".to_owned()),
        };
        match (outcome, self.last_test_at.as_deref()) {
            (None, None) => Ok(None),
            (Some(outcome), Some(at)) => Ok(Some(ConnectionTestResult {
                tested_at: Timestamp::parse_rfc3339(at).map_err(|error| error.to_string())?,
                outcome,
            })),
            _ => Err("its last connection test result is not valid".to_owned()),
        }
    }

    /// The account columns as read, for comparison with [`AccountColumns::of`].
    fn columns(&self) -> AccountColumns {
        AccountColumns {
            id: self.id.clone(),
            display_name: self.display_name.clone(),
            email_label: self.email_label.clone(),
            host: self.host.clone(),
            port: self.port,
            security_profile: self.security_profile.clone(),
            tls_wrapping: self.tls_wrapping.clone(),
            pinned_fingerprint: self.pinned_fingerprint.clone(),
            acknowledged_at: self.acknowledged_at.clone(),
            username: self.username.clone(),
            auth_mode: self.auth_mode.clone(),
            oauth_tenant_id: self.oauth_tenant_id.clone(),
            oauth_client_id: self.oauth_client_id.clone(),
            secret_storage: self.secret_storage.clone(),
        }
    }
}

fn excerpt(text: &str) -> String {
    text.chars().take(40).collect()
}
