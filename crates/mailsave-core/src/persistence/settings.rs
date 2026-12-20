//! The person's settings, in the `settings` table.
//!
//! The desktop shell reads and writes its settings here, and sends
//! [`Settings`] to its window as camelCase JSON (specification section 12).
//! Settings are stored one row per key with a plain text value (`theme` =
//! `dark`, `auto_update` = `false`), so they read well in `sqlite3`.
//!
//! Three rules, matching the shell's file handling:
//!
//! - **A missing key takes its default.** A new database has no rows.
//! - **A value that cannot be read is reported, not replaced**
//!   ([`PersistenceError::InvalidSetting`]). Saving the settings again
//!   overwrites it with a valid value, which is the person's choice.
//! - **Keys this build does not know are left alone.** A newer build may
//!   have written them, and a rollback must not lose them (RP-7).

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::database::AppDatabase;
use super::error::{PersistenceError, sqlite_error};

/// Light, dark, or whatever the operating system is using.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Theme {
    /// Always light.
    Light,
    /// Always dark.
    Dark,
    /// Follow the operating system.
    #[default]
    System,
}

impl Theme {
    /// The stored value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Light, Self::Dark, Self::System]
            .into_iter()
            .find(|theme| theme.as_str() == text)
    }
}

/// Everything the person can set today. More arrives with later milestones
/// (default archive folder, connections per server, timeouts, logging).
///
/// As JSON, missing keys take their defaults, so an older settings file
/// always loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Settings {
    /// Colour scheme of the window.
    pub theme: Theme,
    /// Whether MailSave asks GitHub Releases for a newer version at all
    /// (UP-4, SE-8). On by default.
    pub check_for_updates: bool,
    /// Whether a newer version is installed without asking once no job is
    /// running. Off by default.
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            check_for_updates: true,
            auto_update: false,
        }
    }
}

const THEME: &str = "theme";
const CHECK_FOR_UPDATES: &str = "check_for_updates";
const AUTO_UPDATE: &str = "auto_update";

/// Reads and writes [`Settings`]. Get one from [`AppDatabase::settings`].
#[derive(Debug)]
pub struct SettingsStore<'db> {
    db: &'db AppDatabase,
}

impl<'db> SettingsStore<'db> {
    pub(crate) fn new(db: &'db AppDatabase) -> Self {
        Self { db }
    }

    /// The saved settings, with defaults for anything not saved.
    ///
    /// # Errors
    ///
    /// [`PersistenceError::InvalidSetting`] naming a key whose value cannot
    /// be read, or a storage error.
    pub fn load(&self) -> Result<Settings, PersistenceError> {
        let defaults = Settings::default();
        Ok(Settings {
            theme: self.read(THEME, Theme::parse)?.unwrap_or(defaults.theme),
            check_for_updates: self
                .read(CHECK_FOR_UPDATES, parse_bool)?
                .unwrap_or(defaults.check_for_updates),
            auto_update: self.read(AUTO_UPDATE, parse_bool)?.unwrap_or(defaults.auto_update),
        })
    }

    /// True if no setting this build knows has been saved yet: a new
    /// database, or one only the command line has used. The desktop uses it
    /// to decide whether to import its older settings file once.
    ///
    /// # Errors
    ///
    /// A storage error.
    pub fn is_unsaved(&self) -> Result<bool, PersistenceError> {
        let count: i64 = self
            .db
            .conn()
            .query_row(
                "SELECT count(*) FROM settings WHERE key IN (?1, ?2, ?3)",
                [THEME, CHECK_FOR_UPDATES, AUTO_UPDATE],
                |row| row.get(0),
            )
            .map_err(sqlite_error("read the settings"))?;
        Ok(count == 0)
    }

    /// Saves every setting in one transaction. Unknown keys are kept.
    ///
    /// # Errors
    ///
    /// A storage error; nothing was saved.
    pub fn save(&self, settings: &Settings) -> Result<(), PersistenceError> {
        let failed = || sqlite_error("save the settings");
        let tx = self.db.conn().unchecked_transaction().map_err(failed())?;
        let now = self.db.now().to_rfc3339();
        for (key, value) in [
            (THEME, settings.theme.as_str()),
            (CHECK_FOR_UPDATES, bool_text(settings.check_for_updates)),
            (AUTO_UPDATE, bool_text(settings.auto_update)),
        ] {
            tx.execute(
                "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                (key, value, &now),
            )
            .map_err(failed())?;
        }
        tx.commit().map_err(failed())
    }

    fn read<T>(&self, key: &str, parse: fn(&str) -> Option<T>) -> Result<Option<T>, PersistenceError> {
        let value: Option<String> = self
            .db
            .conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0))
            .optional()
            .map_err(sqlite_error("read the settings"))?;
        value
            .map(|text| {
                parse(&text).ok_or_else(|| PersistenceError::InvalidSetting {
                    key: key.to_owned(),
                    reason: format!(
                        "\"{}\" is not one of the allowed values",
                        text.chars().take(40).collect::<String>()
                    ),
                })
            })
            .transpose()
    }
}

fn bool_text(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn parse_bool(text: &str) -> Option<bool> {
    match text {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}
