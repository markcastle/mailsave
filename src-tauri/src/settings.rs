//! The person's settings, and the small JSON file that keeps them.
//!
//! For now settings live in `settings.json` in the app's config folder.
//! Milestone M1 moves them into the `settings` table of the application
//! database (spec section 11); this module's [`Settings`] type and the
//! `get_settings` and `update_settings` commands stay the same when that
//! happens, only [`SettingsFile`] is replaced.
//!
//! Three rules shape the file handling:
//!
//! - **A missing file is normal.** First run uses the defaults.
//! - **Never silently overwrite user data.** If the file exists but cannot be
//!   read, MailSave runs on defaults, says so in the log, and copies the
//!   unreadable file aside before it first writes a new one.
//! - **Keep what a newer build wrote.** A rollback (spec RP-7) runs older
//!   code against a newer file. Keys this build does not know are kept on
//!   save rather than dropped.
//!
//! Writes go to a temporary file in the same folder and are then renamed
//! over the old one, so a crash mid-write never leaves half a file. On Unix
//! the folder is made owner-only and the file owner-read/write (SE-4).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// File name inside the app config folder.
pub const FILE_NAME: &str = "settings.json";

/// Light, dark, or whatever the operating system is using.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    /// Always light.
    Light,
    /// Always dark.
    Dark,
    /// Follow the operating system, and change when it changes.
    #[default]
    System,
}

/// Everything the person can set today. More arrives with later milestones
/// (default archive folder, connections per server, timeouts, logging).
///
/// Missing keys in the file take their defaults, so an older file always
/// loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Colour scheme of the window.
    pub theme: Theme,
    /// Whether MailSave asks GitHub Releases for a newer version at all
    /// (UP-4, SE-8). On by default.
    pub check_for_updates: bool,
    /// Whether a newer version is installed without asking, once no job is
    /// running (UP-4, UP-5). Off by default: the default is to offer.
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

/// A change the window asks for. Every field is optional; only the ones
/// present are changed. Unknown fields are refused, so a typo in the window
/// is an error rather than a silently ignored setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsChange {
    /// New theme, if changing.
    pub theme: Option<Theme>,
    /// New value for "Check for updates", if changing.
    pub check_for_updates: Option<bool>,
    /// New value for "Install updates automatically", if changing.
    pub auto_update: Option<bool>,
}

impl Settings {
    /// Returns these settings with `change` applied.
    pub fn with(self, change: SettingsChange) -> Self {
        Self {
            theme: change.theme.unwrap_or(self.theme),
            check_for_updates: change.check_for_updates.unwrap_or(self.check_for_updates),
            auto_update: change.auto_update.unwrap_or(self.auto_update),
        }
    }
}

/// Why the settings file could not be used.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The file exists but is not a JSON object MailSave understands.
    #[error("the settings file at {path} could not be understood: {reason}")]
    Unreadable {
        /// Where the file is.
        path: PathBuf,
        /// What was wrong with it.
        reason: String,
    },
    /// Reading or writing failed at the operating-system level.
    #[error("the settings file at {path} could not be {action}: {source}")]
    Io {
        /// Where the file is.
        path: PathBuf,
        /// "read", "written", and so on.
        action: &'static str,
        /// The underlying error.
        source: std::io::Error,
    },
}

/// The settings file on disk, plus what is needed to rewrite it safely.
#[derive(Debug)]
pub struct SettingsFile {
    path: PathBuf,
    /// Keys found in the file that this build does not know, kept on save.
    unknown: Map<String, Value>,
    /// Set when the file on disk was unreadable: it is copied aside before
    /// the first save so nothing the person had is lost.
    preserve_before_save: bool,
}

/// The result of opening the settings file.
#[derive(Debug)]
pub struct Opened {
    /// The file handle to save through later.
    pub file: SettingsFile,
    /// The settings to run with.
    pub settings: Settings,
    /// Set when the file existed but could not be used, so the defaults are
    /// in force. The caller logs it; the file is preserved on next save.
    pub problem: Option<SettingsError>,
}

impl SettingsFile {
    /// Opens `settings.json` in `dir`. Never fails: a missing file gives the
    /// defaults, and an unreadable one gives the defaults plus a `problem`.
    pub fn open(dir: &Path) -> Opened {
        let path = dir.join(FILE_NAME);
        let mut file = Self {
            path,
            unknown: Map::new(),
            preserve_before_save: false,
        };
        match file.read() {
            Ok(Some(settings)) => Opened {
                file,
                settings,
                problem: None,
            },
            Ok(None) => Opened {
                file,
                settings: Settings::default(),
                problem: None,
            },
            Err(problem) => {
                file.preserve_before_save = true;
                Opened {
                    file,
                    settings: Settings::default(),
                    problem: Some(problem),
                }
            }
        }
    }

    /// Where the file lives.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read(&mut self) -> Result<Option<Settings>, SettingsError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(SettingsError::Io {
                    path: self.path.clone(),
                    action: "read",
                    source,
                });
            }
        };
        let unreadable = |reason: String| SettingsError::Unreadable {
            path: self.path.clone(),
            reason,
        };
        let value: Value = serde_json::from_str(&text).map_err(|e| unreadable(e.to_string()))?;
        let Value::Object(mut map) = value else {
            return Err(unreadable("it is not a JSON object".into()));
        };
        let settings: Settings =
            serde_json::from_value(Value::Object(map.clone())).map_err(|e| unreadable(e.to_string()))?;
        for known in Self::known_keys() {
            map.remove(&known);
        }
        self.unknown = map;
        Ok(Some(settings))
    }

    fn known_keys() -> Vec<String> {
        match serde_json::to_value(Settings::default()) {
            Ok(Value::Object(map)) => map.keys().cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// Writes `settings` to disk atomically, keeping unknown keys.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Io`] if the folder cannot be created, the unreadable
    /// old file cannot be copied aside, or the new file cannot be written.
    /// On error the old file is untouched.
    pub fn save(&mut self, settings: &Settings) -> Result<(), SettingsError> {
        let io = |path: &Path, action: &'static str| {
            let path = path.to_path_buf();
            move |source| SettingsError::Io { path, action, source }
        };
        let dir = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(io(dir, "given a folder"))?;
        owner_only(dir, 0o700).map_err(io(dir, "made private"))?;

        if self.preserve_before_save && self.path.exists() {
            let aside = self.path.with_extension(format!("unreadable-{}.json", unix_seconds()));
            fs::copy(&self.path, &aside).map_err(io(&aside, "copied aside"))?;
            log::warn!("the unreadable settings file was kept as {}", aside.display());
        }

        let mut map = self.unknown.clone();
        if let Ok(Value::Object(known)) = serde_json::to_value(settings) {
            map.extend(known);
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| SettingsError::Io {
            path: self.path.clone(),
            action: "encoded",
            source: std::io::Error::other(e),
        })?;
        text.push('\n');

        let temporary = self.path.with_extension("json.tmp");
        {
            let mut out = fs::File::create(&temporary).map_err(io(&temporary, "written"))?;
            out.write_all(text.as_bytes())
                .and_then(|()| out.sync_all())
                .map_err(io(&temporary, "written"))?;
        }
        owner_only(&temporary, 0o600).map_err(io(&temporary, "made private"))?;
        fs::rename(&temporary, &self.path).map_err(io(&self.path, "replaced"))?;
        self.preserve_before_save = false;
        Ok(())
    }
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(unix)]
fn owner_only(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn owner_only(_path: &Path, _mode: u32) -> std::io::Result<()> {
    // Per-user app-data folders on Windows are already private to the user.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_offer_updates_but_never_install_them_unasked() {
        let defaults = Settings::default();
        assert!(defaults.check_for_updates);
        assert!(!defaults.auto_update);
        assert_eq!(defaults.theme, Theme::System);
    }

    #[test]
    fn a_missing_file_gives_defaults_and_no_problem() {
        let dir = tempfile::tempdir().unwrap();
        let opened = SettingsFile::open(dir.path());
        assert_eq!(opened.settings, Settings::default());
        assert!(opened.problem.is_none());
    }

    #[test]
    fn settings_survive_a_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut opened = SettingsFile::open(dir.path());
        let chosen = Settings {
            theme: Theme::Dark,
            check_for_updates: false,
            auto_update: true,
        };
        opened.file.save(&chosen).unwrap();
        let reopened = SettingsFile::open(dir.path());
        assert_eq!(reopened.settings, chosen);
        assert!(reopened.problem.is_none());
        assert_eq!(reopened.file.path(), dir.path().join(FILE_NAME));
    }

    #[test]
    fn the_file_is_camel_case_json() {
        let dir = tempfile::tempdir().unwrap();
        let mut opened = SettingsFile::open(dir.path());
        opened.file.save(&Settings::default()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["theme"], "system");
        assert_eq!(value["checkForUpdates"], true);
        assert_eq!(value["autoUpdate"], false);
    }

    #[test]
    fn missing_keys_take_their_defaults() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE_NAME), r#"{"theme":"light"}"#).unwrap();
        let opened = SettingsFile::open(dir.path());
        assert_eq!(opened.settings.theme, Theme::Light);
        assert!(opened.settings.check_for_updates);
        assert!(!opened.settings.auto_update);
    }

    #[test]
    fn keys_from_a_newer_build_are_kept_on_save() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(FILE_NAME),
            r#"{"theme":"dark","connectionsPerServer":4}"#,
        )
        .unwrap();
        let mut opened = SettingsFile::open(dir.path());
        let changed = opened.settings.with(SettingsChange {
            auto_update: Some(true),
            ..SettingsChange::default()
        });
        opened.file.save(&changed).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["connectionsPerServer"], 4);
        assert_eq!(value["autoUpdate"], true);
        assert_eq!(value["theme"], "dark");
    }

    #[test]
    fn an_unreadable_file_gives_defaults_and_is_kept_aside_before_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, "{ not json").unwrap();
        let mut opened = SettingsFile::open(dir.path());
        assert_eq!(opened.settings, Settings::default());
        assert!(matches!(opened.problem, Some(SettingsError::Unreadable { .. })));
        // Nothing is written until the person saves.
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");

        opened.file.save(&Settings::default()).unwrap();
        let kept: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("unreadable-"))
            .collect();
        assert_eq!(kept.len(), 1, "the old file is kept exactly once");
        let kept_text = fs::read_to_string(dir.path().join(&kept[0])).unwrap();
        assert_eq!(kept_text, "{ not json");
        assert!(SettingsFile::open(dir.path()).problem.is_none());
    }

    #[test]
    fn a_json_value_that_is_not_an_object_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE_NAME), "[1,2]").unwrap();
        let opened = SettingsFile::open(dir.path());
        let problem = opened.problem.unwrap().to_string();
        assert!(problem.contains("not a JSON object"), "{problem}");
    }

    #[test]
    fn a_wrongly_typed_value_is_unreadable_not_guessed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE_NAME), r#"{"theme":"purple"}"#).unwrap();
        let opened = SettingsFile::open(dir.path());
        assert!(matches!(opened.problem, Some(SettingsError::Unreadable { .. })));
    }

    #[test]
    fn a_change_touches_only_the_fields_it_names() {
        let before = Settings::default();
        let after = before.with(SettingsChange {
            theme: Some(Theme::Light),
            ..SettingsChange::default()
        });
        assert_eq!(after.theme, Theme::Light);
        assert_eq!(after.check_for_updates, before.check_for_updates);
        assert_eq!(after.auto_update, before.auto_update);
    }

    #[test]
    fn a_change_with_an_unknown_field_is_refused() {
        let parsed: Result<SettingsChange, _> = serde_json::from_str(r#"{"autoUpdates":true}"#);
        assert!(parsed.is_err());
        let parsed: SettingsChange = serde_json::from_str(r#"{"autoUpdate":true}"#).unwrap();
        assert_eq!(parsed.auto_update, Some(true));
    }

    #[test]
    fn saving_into_a_missing_folder_creates_it() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        let mut opened = SettingsFile::open(&nested);
        opened.file.save(&Settings::default()).unwrap();
        assert!(nested.join(FILE_NAME).exists());
        assert!(!nested.join("settings.json.tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_and_file_are_private_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("config");
        let mut opened = SettingsFile::open(&folder);
        opened.file.save(&Settings::default()).unwrap();
        let folder_mode = fs::metadata(&folder).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(folder.join(FILE_NAME)).unwrap().permissions().mode() & 0o777;
        assert_eq!(folder_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    #[test]
    fn a_save_that_cannot_write_reports_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the folder should be makes the folder impossible.
        let blocker = dir.path().join("blocked");
        fs::write(&blocker, "").unwrap();
        let mut opened = SettingsFile::open(&blocker.join("inner"));
        let error = opened.file.save(&Settings::default()).unwrap_err();
        assert!(matches!(error, SettingsError::Io { .. }), "{error}");
    }
}
