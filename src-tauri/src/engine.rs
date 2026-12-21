//! How the shell runs the engine's use cases without blocking the window.
//!
//! # The threading design
//!
//! The engine's account and connection use cases are synchronous or
//! single-threaded on purpose: the account repository holds a SQLite
//! connection, which may not be shared between threads, so the futures of
//! [`ConnectionService`] are not `Send`. The shell therefore never keeps a
//! database handle in its shared state. Instead, every command that needs
//! the engine is a *job*:
//!
//! 1. The async Tauri command calls [`Engine::run`] with a closure.
//! 2. `run` starts one dedicated OS thread for that job. On it the job opens
//!    the application database ([`AppDatabase::open`], in the one data
//!    folder the command line uses too), builds the services it needs and,
//!    for connection jobs, a current-thread Tokio runtime that drives the
//!    engine's future to the end ([`Worker::with_connections`]).
//! 3. The result goes back over a one-shot channel, which the Tauri command
//!    awaits. When the job ends, the thread ends and the database handle is
//!    closed with it.
//!
//! So no SQLite handle ever crosses a thread, nothing the engine does runs
//! on the window's thread, and a credential store call that waits for an
//! operating system unlock prompt waits on the job's own thread. A thread
//! per command is cheap next to a network round trip, and there is no pool
//! to size or to leak. Jobs may run side by side; SQLite serialises their
//! writes (the database waits up to five seconds for a lock, DB-4).
//!
//! What lives for the whole process and is shared by every job is only what
//! is safe to share: the data folder's path, the operating system's
//! credential store, the session-only credential store (the one place a
//! "do not save the password" secret exists until the app closes, AC-5),
//! the clock and the cancel flags of running inventories.
//!
//! A job that panics (a bug) drops its channel; the command then returns an
//! [`ErrorCode::Unexpected`] error instead of hanging.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mailsave_core::accounts::AccountService;
use mailsave_core::backup::{BackupLimits, BackupService};
use mailsave_core::clock::{Clock, SystemClock};
use mailsave_core::connection::{
    CancelFlag, ConnectOptions, ConnectionService, Connector, SecretSource, SystemNetwork,
};
use mailsave_core::credentials::{CredentialStore, SessionCredentialStore};
use mailsave_core::persistence::AppDatabase;
use mailsave_core::tls::TlsBackends;

use crate::error::{AppError, ErrorCode};

/// Makes the clock a job stamps its changes with. A function, because a
/// [`Clock`] is `Send` but not `Sync`: each job gets its own.
pub type ClockSource = Arc<dyn Fn() -> Box<dyn Clock> + Send + Sync>;

/// The real clock, for the running app.
#[must_use]
pub fn system_clock() -> ClockSource {
    Arc::new(|| Box::new(SystemClock))
}

/// Most characters in an operation ID the window chooses.
const MAX_OPERATION_ID: usize = 64;

/// The stack an engine thread gets, in bytes.
///
/// A backup, restore or migration is one large future. A debug build of
/// one needs most of a megabyte, so the thread is given room to spare
/// instead of the platform's default.
const WORK_STACK_BYTES: usize = 8 * 1024 * 1024;

/// What every job shares. Cheap to clone: everything is behind an `Arc`.
#[derive(Clone)]
pub struct Engine {
    data_dir: PathBuf,
    stored: Arc<dyn CredentialStore>,
    session: Arc<SessionCredentialStore>,
    clock: ClockSource,
    inventories: Arc<Mutex<HashMap<String, CancelFlag>>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// The engine over the data folder `data_dir` (see
    /// [`mailsave_core::persistence::resolve_data_dir`]), keeping saved
    /// passwords in `stored` (the operating system's store in the app, an
    /// in-memory one in tests).
    pub fn new(data_dir: PathBuf, stored: Arc<dyn CredentialStore>, clock: ClockSource) -> Self {
        Self {
            data_dir,
            stored,
            session: Arc::new(SessionCredentialStore::new()),
            clock,
            inventories: Arc::default(),
        }
    }

    /// The data folder shared with the command line.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Runs `job` on its own thread with the application database open and
    /// returns what it returned. See the module documentation.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::DatabaseFailed`] if the database cannot be opened (it
    /// is never replaced by an empty one, DB-5), the job's own error, or
    /// [`ErrorCode::Unexpected`] if the thread could not start or the job
    /// panicked.
    pub async fn run<T, F>(&self, job: F) -> Result<T, AppError>
    where
        T: Send + 'static,
        F: FnOnce(&Worker<'_>) -> Result<T, AppError> + Send + 'static,
    {
        let engine = self.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("mailsave-engine".into())
            .stack_size(WORK_STACK_BYTES)
            .spawn(move || {
                let result = AppDatabase::open(&engine.data_dir, (engine.clock)())
                    .map_err(|error| {
                        AppError::new(
                            ErrorCode::DatabaseFailed,
                            format!("MailSave could not open its database: {error}."),
                        )
                    })
                    .and_then(|database| {
                        job(&Worker {
                            engine: &engine,
                            database,
                        })
                    });
                // The command may have stopped waiting; nothing to do then.
                let _ = send.send(result);
            })
            .map_err(|error| {
                AppError::new(
                    ErrorCode::Unexpected,
                    format!("MailSave could not start a worker thread: {error}."),
                )
            })?;
        receive.await.unwrap_or_else(|_| {
            Err(AppError::new(
                ErrorCode::Unexpected,
                "MailSave stopped the work because of an internal error. Nothing was changed on the server.",
            ))
        })
    }

    /// Starts `job` on its own thread with the application database open,
    /// and returns at once: for work that outlives the command that started
    /// it, such as a backup. The job is handed the open database, or the
    /// reason it could not be opened, and reports back through channels of
    /// its own.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Unexpected`] if the thread could not start. Nothing ran.
    pub fn detach<F>(&self, job: F) -> Result<(), AppError>
    where
        F: FnOnce(Result<&Worker<'_>, AppError>) + Send + 'static,
    {
        let engine = self.clone();
        std::thread::Builder::new()
            .name("mailsave-job".into())
            .spawn(move || match AppDatabase::open(&engine.data_dir, (engine.clock)()) {
                Ok(database) => job(Ok(&Worker {
                    engine: &engine,
                    database,
                })),
                Err(error) => job(Err(AppError::new(
                    ErrorCode::DatabaseFailed,
                    format!("MailSave could not open its database: {error}."),
                ))),
            })
            .map(drop)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::Unexpected,
                    format!("MailSave could not start a worker thread: {error}."),
                )
            })
    }

    fn inventories(&self) -> MutexGuard<'_, HashMap<String, CancelFlag>> {
        // Inserts and removes only: a panic elsewhere cannot leave the map
        // half-changed.
        self.inventories.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers an inventory the window may cancel by `operation_id`, and
    /// returns its flag and a guard that unregisters it when dropped.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidRequest`] for an ID that is empty, too long, not
    /// letters, digits and hyphens, or already in use.
    pub fn register_inventory(&self, operation_id: &str) -> Result<InventoryGuard, AppError> {
        check_operation_id(operation_id)?;
        let mut running = self.inventories();
        if running.contains_key(operation_id) {
            return Err(AppError::new(
                ErrorCode::InvalidRequest,
                "An operation with this ID is already running.",
            ));
        }
        let flag = CancelFlag::new();
        running.insert(operation_id.to_owned(), flag.clone());
        Ok(InventoryGuard {
            engine: self.clone(),
            operation_id: operation_id.to_owned(),
            flag,
        })
    }

    /// Asks the inventory `operation_id` to stop after the folder it is
    /// counting. Returns false if no such inventory is running (it may have
    /// just finished).
    pub fn cancel_inventory(&self, operation_id: &str) -> bool {
        match self.inventories().get(operation_id) {
            Some(flag) => {
                flag.cancel();
                true
            }
            None => false,
        }
    }
}

/// Checks an ID the window chose for an operation whose progress events it
/// wants to tell apart.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] for an ID that is empty, too long, or not
/// letters, digits and hyphens.
pub fn check_operation_id(operation_id: &str) -> Result<(), AppError> {
    let valid = !operation_id.is_empty()
        && operation_id.len() <= MAX_OPERATION_ID
        && operation_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if valid {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::InvalidRequest,
            "The operation ID must be 1 to 64 letters, digits or hyphens.",
        ))
    }
}

/// A running inventory's registration. Dropping it unregisters the
/// operation, so a finished inventory can no longer be cancelled.
#[derive(Debug)]
pub struct InventoryGuard {
    engine: Engine,
    operation_id: String,
    flag: CancelFlag,
}

impl InventoryGuard {
    /// The flag the engine looks at before each folder.
    pub fn flag(&self) -> &CancelFlag {
        &self.flag
    }
}

impl Drop for InventoryGuard {
    fn drop(&mut self) {
        self.engine.inventories().remove(&self.operation_id);
    }
}

/// What one job has: the open database and the shared parts. Lives on the
/// job's thread only.
pub struct Worker<'e> {
    engine: &'e Engine,
    database: AppDatabase,
}

impl Worker<'_> {
    /// The open application database.
    pub fn database(&self) -> &AppDatabase {
        &self.database
    }

    /// A fresh clock, for stamping a person's decision (an
    /// acknowledgement).
    pub fn clock(&self) -> Box<dyn Clock> {
        (self.engine.clock)()
    }

    /// The data folder, which holds the application lock and the spool of
    /// a direct migration.
    pub fn data_dir(&self) -> &Path {
        &self.engine.data_dir
    }

    /// Runs `work` with the account service. The service asks the job
    /// records whether an account is in use, so an account with a running
    /// job cannot be removed (AC-6).
    pub fn with_accounts<T>(&self, work: impl FnOnce(AccountService<'_>) -> T) -> T {
        let repository = self.database.accounts();
        let jobs = self.database.jobs();
        work(AccountService::new(
            &repository,
            self.engine.stored.as_ref(),
            self.engine.session.as_ref(),
            &jobs,
        ))
    }

    /// Runs `work` with the backup use case, for the calls that do not
    /// connect to a mail server: jobs, reports, stop requests, archives.
    pub fn with_jobs<T>(&self, work: impl FnOnce(&BackupService<'_>) -> T) -> T {
        let clock = self.clock();
        work(&BackupService::new(
            &self.database,
            &self.engine.data_dir,
            clock.as_ref(),
        ))
    }

    /// Runs `work`, a backup plan, run or resume, to the end on a
    /// current-thread runtime started on this job's thread, as the command
    /// line does. `work` gets the backup use case, the connection pipeline
    /// with the per-message limit of `limits` already set on its sessions
    /// (RL-4), and the account service as the place passwords come from.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Unexpected`] if the operating system's certificate
    /// authorities or the runtime cannot be set up.
    pub fn with_backup<T>(
        &self,
        limits: BackupLimits,
        work: impl AsyncFnOnce(&BackupService<'_>, &Connector<'_, SystemNetwork>, &dyn SecretSource) -> T,
    ) -> Result<T, AppError> {
        let failed = |error: &dyn std::fmt::Display| {
            AppError::new(
                ErrorCode::Unexpected,
                format!("MailSave could not prepare the connection: {error}."),
            )
        };
        let tls = TlsBackends::new().map_err(|error| failed(&error))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| failed(&error))?;
        let mut options = ConnectOptions::default();
        // The session refuses, without storing it, any message over the
        // limit the backup keeps.
        options.session.max_message_bytes = limits.effective_max_message_bytes();
        let clock = self.clock();
        Ok(self.with_accounts(|accounts| {
            let connector = Connector::new(&SystemNetwork, &tls, options);
            let service = BackupService::new(&self.database, &self.engine.data_dir, clock.as_ref());
            runtime.block_on(work(&service, &connector, &accounts))
        }))
    }

    /// Runs `work`, one of the connection use cases, to the end on a
    /// current-thread runtime started on this job's thread.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Unexpected`] if the operating system's certificate
    /// authorities or the runtime cannot be set up.
    pub fn with_connections<T>(
        &self,
        work: impl AsyncFnOnce(&ConnectionService<'_, SystemNetwork>) -> T,
    ) -> Result<T, AppError> {
        let failed = |error: &dyn std::fmt::Display| {
            AppError::new(
                ErrorCode::Unexpected,
                format!("MailSave could not prepare the connection: {error}."),
            )
        };
        let tls = TlsBackends::new().map_err(|error| failed(&error))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| failed(&error))?;
        let clock = self.clock();
        Ok(self.with_accounts(|accounts| {
            let connector = Connector::new(&SystemNetwork, &tls, ConnectOptions::default());
            let service = ConnectionService::new(accounts, &accounts, connector, clock.as_ref());
            runtime.block_on(work(&service))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(dir: &Path) -> Engine {
        Engine::new(
            dir.to_path_buf(),
            Arc::new(SessionCredentialStore::new()),
            system_clock(),
        )
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn a_job_runs_on_its_own_thread_with_the_database_open() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let caller = std::thread::current().id();
        let (thread, path) = block_on(
            engine.run(move |worker| Ok((std::thread::current().id(), worker.database().path().to_path_buf()))),
        )
        .unwrap();
        assert_ne!(thread, caller, "the job must not run on the caller's thread");
        assert_eq!(path, dir.path().join("app.sqlite"));
        assert_eq!(engine.data_dir(), dir.path());
        assert!(format!("{engine:?}").contains("data_dir"));
    }

    #[test]
    fn a_job_error_and_a_panic_both_come_back_as_errors() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let refused =
            block_on(engine.run(|_| -> Result<(), AppError> { Err(AppError::new(ErrorCode::InvalidRequest, "no")) }))
                .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        let crashed = block_on(engine.run(|_| -> Result<(), AppError> { panic!("a bug") })).unwrap_err();
        assert_eq!(crashed.code, ErrorCode::Unexpected);
    }

    #[test]
    fn a_detached_job_runs_on_its_own_thread_and_hears_of_a_bad_database() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let (send, receive) = std::sync::mpsc::channel();
        let caller = std::thread::current().id();
        engine
            .detach(move |worker| {
                let worker = worker.unwrap();
                let jobs = worker.with_jobs(|service| service.jobs().unwrap().len());
                send.send((std::thread::current().id(), jobs)).unwrap();
            })
            .unwrap();
        let (thread, jobs) = receive.recv().unwrap();
        assert_ne!(thread, caller);
        assert_eq!(jobs, 0);

        let broken = tempfile::tempdir().unwrap();
        std::fs::write(
            broken.path().join("app.sqlite"),
            b"not a database at all, not even close",
        )
        .unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        self::engine(broken.path())
            .detach(move |worker| send.send(worker.err().map(|error| error.code)).unwrap())
            .unwrap();
        assert_eq!(receive.recv().unwrap(), Some(ErrorCode::DatabaseFailed));
    }

    #[test]
    fn a_database_that_cannot_be_opened_is_an_error_not_an_empty_database() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.sqlite"), b"not a database at all, not even close").unwrap();
        let error = block_on(engine(dir.path()).run(|_| Ok(()))).unwrap_err();
        assert_eq!(error.code, ErrorCode::DatabaseFailed);
        assert_eq!(
            std::fs::read(dir.path().join("app.sqlite")).unwrap(),
            b"not a database at all, not even close"
        );
    }

    #[test]
    fn an_inventory_can_be_cancelled_only_while_it_is_registered() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let guard = engine.register_inventory("count-1").unwrap();
        assert_eq!(
            engine.register_inventory("count-1").unwrap_err().code,
            ErrorCode::InvalidRequest
        );
        assert!(!guard.flag().is_cancelled());
        assert!(engine.cancel_inventory("count-1"));
        assert!(guard.flag().is_cancelled());
        drop(guard);
        assert!(!engine.cancel_inventory("count-1"), "a finished inventory is gone");
        for bad in ["", "has space", "ü", &"x".repeat(65)] {
            assert_eq!(
                engine.register_inventory(bad).unwrap_err().code,
                ErrorCode::InvalidRequest
            );
            assert!(check_operation_id(bad).is_err());
        }
        assert!(check_operation_id("verify-1").is_ok());
    }
}
