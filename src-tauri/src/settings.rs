//! The person's settings: the change the window asks for, and the one-time
//! move from the old settings file into the application database.
//!
//! The settings themselves are [`mailsave_core::persistence::Settings`],
//! kept in the `settings` table of the application database the command
//! line uses too (spec section 11, DB-4). This module adds only what is the
//! shell's own:
//!
//! - [`SettingsChange`], what the window sends to `update_settings`, and
//!   [`apply`].
//! - [`import_legacy_file`]. Builds before this one kept the same three
//!   settings in `settings.json` in the app's config folder. On the first
//!   start with an empty settings table, that file is read once, its values
//!   are saved to the database, and the file is renamed with an
//!   `.imported` suffix, never deleted (never silently remove user data).
//!   A file that cannot be read is left exactly where it is, and the
//!   defaults are used.

use std::fs;
use std::path::{Path, PathBuf};

use mailsave_core::persistence::{PersistenceError, Settings, SettingsStore, Theme};
use serde::Deserialize;

/// The old settings file's name inside the app config folder.
pub const LEGACY_FILE_NAME: &str = "settings.json";

/// What an imported settings file is renamed to, after its name.
pub const IMPORTED_SUFFIX: &str = ".imported";

/// Most renames tried when an earlier `.imported` copy is in the way.
const MAX_RENAME_ATTEMPTS: u32 = 100;

/// A change the window asks for. Every field is optional; only the ones
/// present are changed. Unknown fields are refused, so a typo in the window
/// is an error rather than a silently ignored setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SettingsChange {
    /// New theme, if changing.
    #[cfg_attr(test, ts(optional))]
    pub theme: Option<Theme>,
    /// New value for "Check for updates", if changing.
    #[cfg_attr(test, ts(optional))]
    pub check_for_updates: Option<bool>,
    /// New value for "Install updates automatically", if changing.
    #[cfg_attr(test, ts(optional))]
    pub auto_update: Option<bool>,
}

/// `settings` with `change` applied.
#[must_use]
pub fn apply(settings: Settings, change: SettingsChange) -> Settings {
    Settings {
        theme: change.theme.unwrap_or(settings.theme),
        check_for_updates: change.check_for_updates.unwrap_or(settings.check_for_updates),
        auto_update: change.auto_update.unwrap_or(settings.auto_update),
    }
}

/// What [`import_legacy_file`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Import {
    /// There is no old file.
    NoFile,
    /// The database already has settings; the old file was left alone.
    AlreadyInDatabase,
    /// The old file could not be understood; it was left alone and nothing
    /// was imported.
    Unreadable {
        /// Why.
        reason: String,
    },
    /// The old file's settings are now in the database.
    Imported {
        /// The settings imported.
        settings: Settings,
        /// Where the old file is now, or why it could not be renamed (it is
        /// then still in its old place, and is not imported again because
        /// the database now has settings).
        kept_as: Result<PathBuf, String>,
    },
}

/// Imports `settings.json` from `config_dir` into `store` once. See the
/// module documentation.
///
/// # Errors
///
/// A database error from checking or saving the settings; the old file is
/// then left where it is.
pub fn import_legacy_file(config_dir: &Path, store: &SettingsStore<'_>) -> Result<Import, PersistenceError> {
    let path = config_dir.join(LEGACY_FILE_NAME);
    if !path.is_file() {
        return Ok(Import::NoFile);
    }
    if !store.is_unsaved()? {
        return Ok(Import::AlreadyInDatabase);
    }
    let settings = match read(&path) {
        Ok(settings) => settings,
        Err(reason) => return Ok(Import::Unreadable { reason }),
    };
    store.save(&settings)?;
    Ok(Import::Imported {
        settings,
        kept_as: rename_aside(&path),
    })
}

fn read(path: &Path) -> Result<Settings, String> {
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    serde_json::from_str::<Settings>(&text).map_err(|error| error.to_string())
}

/// Renames `path` to `<name>.imported`, or `<name>.imported-2` and so on
/// when an earlier copy is there. Never replaces a file.
fn rename_aside(path: &Path) -> Result<PathBuf, String> {
    for attempt in 1..=MAX_RENAME_ATTEMPTS {
        let suffix = if attempt == 1 {
            IMPORTED_SUFFIX.to_owned()
        } else {
            format!("{IMPORTED_SUFFIX}-{attempt}")
        };
        let mut name = path.as_os_str().to_owned();
        name.push(&suffix);
        let target = PathBuf::from(name);
        if target.exists() {
            continue;
        }
        return fs::rename(path, &target)
            .map(|()| target)
            .map_err(|error| error.to_string());
    }
    Err("too many earlier imported copies are in the way".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailsave_core::clock::SystemClock;
    use mailsave_core::persistence::AppDatabase;

    fn database(dir: &Path) -> AppDatabase {
        AppDatabase::open(&dir.join("data"), Box::new(SystemClock)).unwrap()
    }

    #[test]
    fn a_change_touches_only_the_fields_it_names() {
        let start = Settings::default();
        let next = apply(
            start,
            SettingsChange {
                theme: Some(Theme::Dark),
                ..SettingsChange::default()
            },
        );
        assert_eq!(next.theme, Theme::Dark);
        assert_eq!(next.check_for_updates, start.check_for_updates);
        assert_eq!(next.auto_update, start.auto_update);
        let all = apply(
            start,
            SettingsChange {
                theme: Some(Theme::Light),
                check_for_updates: Some(false),
                auto_update: Some(true),
            },
        );
        assert_eq!(
            all,
            Settings {
                theme: Theme::Light,
                check_for_updates: false,
                auto_update: true
            }
        );
    }

    #[test]
    fn a_change_refuses_unknown_fields() {
        let error = serde_json::from_str::<SettingsChange>(r#"{"thme":"dark"}"#).unwrap_err();
        assert!(error.to_string().contains("unknown field"));
        let change: SettingsChange = serde_json::from_str(r#"{"autoUpdate":true}"#).unwrap();
        assert_eq!(change.auto_update, Some(true));
    }

    #[test]
    fn the_old_file_is_imported_once_and_kept_beside_with_a_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        let old = r#"{"theme":"dark","checkForUpdates":false,"autoUpdate":true,"fromANewerBuild":1}"#;
        fs::write(dir.path().join(LEGACY_FILE_NAME), old).unwrap();

        let Import::Imported { settings, kept_as } = import_legacy_file(dir.path(), &db.settings()).unwrap() else {
            panic!("the file should be imported");
        };
        let expected = Settings {
            theme: Theme::Dark,
            check_for_updates: false,
            auto_update: true,
        };
        assert_eq!(settings, expected);
        assert_eq!(db.settings().load().unwrap(), expected);
        let kept = kept_as.unwrap();
        assert_eq!(kept, dir.path().join("settings.json.imported"));
        assert_eq!(
            fs::read_to_string(&kept).unwrap(),
            old,
            "the old file is kept byte for byte"
        );
        assert!(!dir.path().join(LEGACY_FILE_NAME).exists());

        // A second start finds nothing to import.
        assert_eq!(import_legacy_file(dir.path(), &db.settings()).unwrap(), Import::NoFile);
    }

    #[test]
    fn settings_already_in_the_database_win_and_the_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        db.settings().save(&Settings::default()).unwrap();
        fs::write(dir.path().join(LEGACY_FILE_NAME), r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(
            import_legacy_file(dir.path(), &db.settings()).unwrap(),
            Import::AlreadyInDatabase
        );
        assert_eq!(db.settings().load().unwrap(), Settings::default());
        assert!(dir.path().join(LEGACY_FILE_NAME).exists());
    }

    #[test]
    fn an_unreadable_old_file_is_left_where_it_is_and_nothing_is_imported() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        fs::write(dir.path().join(LEGACY_FILE_NAME), "{ not json").unwrap();
        let Import::Unreadable { reason } = import_legacy_file(dir.path(), &db.settings()).unwrap() else {
            panic!("the file cannot be read");
        };
        assert!(!reason.is_empty());
        assert_eq!(
            fs::read_to_string(dir.path().join(LEGACY_FILE_NAME)).unwrap(),
            "{ not json"
        );
        assert!(db.settings().is_unsaved().unwrap());
    }

    #[test]
    fn an_earlier_imported_copy_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        fs::write(dir.path().join("settings.json.imported"), "first").unwrap();
        fs::write(dir.path().join(LEGACY_FILE_NAME), r#"{"theme":"light"}"#).unwrap();
        let Import::Imported { kept_as, .. } = import_legacy_file(dir.path(), &db.settings()).unwrap() else {
            panic!("imported");
        };
        assert_eq!(kept_as.unwrap(), dir.path().join("settings.json.imported-2"));
        assert_eq!(
            fs::read_to_string(dir.path().join("settings.json.imported")).unwrap(),
            "first"
        );
    }

    #[test]
    fn a_missing_folder_has_nothing_to_import() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        assert_eq!(
            import_legacy_file(&dir.path().join("nowhere"), &db.settings()).unwrap(),
            Import::NoFile
        );
    }
}
