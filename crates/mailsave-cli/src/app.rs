//! What every account and folder command starts from: the application
//! database, the account service, and where passwords come from.
//!
//! This is wiring only. The data folder is the one the desktop app uses
//! (`mailsave_core::persistence::resolve_data_dir`, spec DB-4), so the two
//! programs see the same accounts.

use std::path::{Path, PathBuf};

use mailsave_core::accounts::{Account, AccountService, AccountServiceError};
use mailsave_core::backup::{BackupLimits, BackupService};
use mailsave_core::clock::SystemClock;
use mailsave_core::connection::{ConnectOptions, ConnectionService, Connector, SecretSource, SystemNetwork};
use mailsave_core::credentials::{Secret, SessionCredentialStore};
use mailsave_core::persistence::{AppDatabase, resolve_data_dir};
use mailsave_core::restore::RestoreService;
use mailsave_core::tls::TlsBackends;

use crate::World;
use crate::terminal::Terminal;

/// The open application database and this run's in-memory secrets.
pub struct Storage {
    database: AppDatabase,
    data_dir: PathBuf,
    session: SessionCredentialStore,
}

impl Storage {
    /// Opens the application database in `data_dir`, or in the folder the
    /// environment or the platform names.
    ///
    /// # Errors
    ///
    /// Why it could not be opened, as a sentence for the person. A database
    /// that cannot be opened is never replaced by an empty one (spec DB-5).
    pub fn open(world: &World<'_>, data_dir: Option<&Path>) -> Result<Self, String> {
        let folder = resolve_data_dir(data_dir, world.data_dir_from_environment.as_deref())
            .map_err(|error| error.to_string())?;
        let database = AppDatabase::open(&folder, Box::new(SystemClock)).map_err(|error| error.to_string())?;
        Ok(Self {
            database,
            data_dir: folder,
            session: SessionCredentialStore::new(),
        })
    }

    /// The job use cases: list, show, pause, cancel, report. None of them
    /// connects to a mail server.
    pub fn jobs(&self) -> BackupService<'_> {
        BackupService::new(&self.database, &self.data_dir, &SystemClock)
    }

    /// The restore use case. It shares the job list and the queue with
    /// [`Storage::jobs`].
    pub fn restores(&self) -> RestoreService<'_> {
        RestoreService::new(&self.database, &self.data_dir, &SystemClock)
    }

    /// The record of what was copied where, which a direct migration
    /// reads to know what may leave its spool.
    pub fn transfers(&self) -> mailsave_core::persistence::TransferStore<'_> {
        self.database.transfers()
    }

    /// The folder MailSave keeps its own data in.
    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    /// Runs `work`, a backup or a resume, to completion on a runtime
    /// started here. `work` gets the job use cases, the connection
    /// pipeline (with the per-message limit already set on its sessions)
    /// and the place passwords come from.
    ///
    /// # Errors
    ///
    /// A sentence for the person if the operating system's certificate
    /// authorities or the runtime cannot be set up.
    pub fn with_backup<T>(
        &self,
        world: &World<'_>,
        password_from_stdin: bool,
        limits: BackupLimits,
        work: impl AsyncFnOnce(&BackupService<'_>, &Connector<'_, SystemNetwork>, &dyn SecretSource) -> T,
    ) -> Result<T, String> {
        let tls = TlsBackends::new().map_err(|error| format!("MailSave could not start: {error}."))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("MailSave could not start: {error}."))?;
        let mut options = ConnectOptions::default();
        // The session refuses, without storing it, any message over the
        // limit the backup was asked to keep (RL-4).
        options.session.max_message_bytes = limits.effective_max_message_bytes();
        Ok(self.with_accounts(world, |accounts| {
            let secrets = Secrets {
                accounts,
                terminal: world.terminal,
                from_stdin: password_from_stdin,
            };
            let connector = Connector::new(&SystemNetwork, &tls, options);
            let service = self.jobs();
            runtime.block_on(work(&service, &connector, &secrets))
        }))
    }

    /// Runs `work` with the account service.
    pub fn with_accounts<T>(&self, world: &World<'_>, work: impl FnOnce(AccountService<'_>) -> T) -> T {
        let repository = self.database.accounts();
        // The job store says which jobs use an account, so that removing
        // an account with a running job is refused (AC-6).
        let jobs = self.database.jobs();
        work(AccountService::new(
            &repository,
            world.credentials,
            &self.session,
            &jobs,
        ))
    }

    /// Runs `work`, one of the connection use cases, to completion on a
    /// runtime started here: the command line owns the only async runtime.
    ///
    /// # Errors
    ///
    /// A sentence for the person if the operating system's certificate
    /// authorities or the runtime cannot be set up.
    pub fn with_connections<T>(
        &self,
        world: &World<'_>,
        password_from_stdin: bool,
        work: impl AsyncFnOnce(&ConnectionService<'_, SystemNetwork>) -> T,
    ) -> Result<T, String> {
        let tls = TlsBackends::new().map_err(|error| format!("MailSave could not start: {error}."))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("MailSave could not start: {error}."))?;
        Ok(self.with_accounts(world, |accounts| {
            let secrets = Secrets {
                accounts,
                terminal: world.terminal,
                from_stdin: password_from_stdin,
            };
            let connector = Connector::new(&SystemNetwork, &tls, ConnectOptions::default());
            let service = ConnectionService::new(accounts, &secrets, connector, &SystemClock);
            runtime.block_on(work(&service))
        }))
    }
}

/// Where a connection's password comes from, in this order: standard input
/// when `--password-stdin` was given; else wherever the account keeps it;
/// else, when it is not kept or the store cannot be used, the keyboard.
struct Secrets<'a> {
    accounts: AccountService<'a>,
    terminal: &'a dyn Terminal,
    from_stdin: bool,
}

impl SecretSource for Secrets<'_> {
    fn secret_for(&self, account: &Account) -> Result<Secret, AccountServiceError> {
        let missing = || AccountServiceError::SecretMissing {
            name: account.display_name().to_owned(),
            kind: "password",
            session_only: false,
        };
        if self.from_stdin {
            return match self.terminal.read_stdin_line() {
                Ok(line) if !line.is_empty() => Ok(Secret::new(line)),
                _ => Err(missing()),
            };
        }
        let why = match self.accounts.secret_for_connection(account.id()) {
            Ok(secret) => return Ok(secret),
            Err(AccountServiceError::SecretMissing { session_only: true, .. }) => {
                "its password is not saved".to_owned()
            }
            Err(AccountServiceError::SecretMissing { .. }) => {
                "no password for it is in the system credential store".to_owned()
            }
            Err(AccountServiceError::Credentials(error)) if error.offers_session_only() => {
                format!("{error}")
            }
            Err(other) => return Err(other),
        };
        if !self.terminal.interactive() {
            return Err(missing());
        }
        let prompt = format!(
            "MailSave asks for the password of \"{}\" because {why}.\nPassword for {}: ",
            account.display_name(),
            account.username()
        );
        match self.terminal.ask_password(&prompt) {
            Ok(password) if !password.is_empty() => Ok(Secret::new(password)),
            _ => Err(missing()),
        }
    }
}

/// What to add to a "password is missing" failure so the person knows how
/// to give one to a program that cannot ask.
pub const HOW_TO_GIVE_A_PASSWORD: &str = "Run the command in a terminal to be asked for the password, or pass it \
     on standard input with --password-stdin.";
