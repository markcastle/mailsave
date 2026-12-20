//! The application database: saved accounts and settings, kept on this
//! machine and separate from any archive (specification section 11).
//!
//! An archive is the person's mail and must be portable and readable
//! without MailSave. The application database is the opposite: MailSave's
//! own working state on one machine (which accounts exist, how to reach
//! them, the settings, and from a later milestone the jobs). Keeping the two
//! apart means an archive can be copied, opened read-only or moved to a
//! new machine without dragging account settings with it, and the app's
//! state can be rebuilt without touching mail.
//!
//! # Map of the module
//!
//! | File | Job |
//! |---|---|
//! | [`location`] | Where the database lives by default, and owner-only file creation (SE-4). |
//! | `database` | [`AppDatabase::open`]: refuse what cannot be used, copy aside, migrate (DB-5, RP-7). |
//! | `schema` | The numbered, additive migrations and the two version numbers. |
//! | `lock` | [`AppLock`]: one process runs jobs at a time (DB-4, CLI-3). |
//! | `accounts` | [`SqliteAccountRepository`]: accounts in and out, only through their validating constructors. |
//! | `settings` | [`SettingsStore`]: typed settings with defaults. |
//! | `error` | [`PersistenceError`]. |
//!
//! # What is deliberately not here
//!
//! - **Secrets.** No password or token is ever written to this database
//!   (SE-2). See [`crate::credentials`].
//! - **Jobs.** The job tables arrive with the job runner.
//!
//! Everything is synchronous and does not use Tokio, like the archive.
//! Async callers use a blocking thread.

mod accounts;
mod database;
mod error;
pub mod location;
mod lock;
mod schema;
mod settings;

pub use accounts::SqliteAccountRepository;
pub use database::AppDatabase;
pub use error::PersistenceError;
pub use location::{DATA_DIR_ENV, DATABASE_FILE, LOCK_FILE, default_data_dir, resolve_data_dir};
pub use lock::AppLock;
pub use schema::{LATEST_SCHEMA_VERSION, SCHEMA_MAJOR};
pub use settings::{Settings, SettingsStore, Theme};
