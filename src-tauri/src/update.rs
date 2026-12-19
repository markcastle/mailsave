//! Keeping MailSave current (spec section 14.3).
//!
//! The policy, in the words of the specification:
//!
//! - Check 20 seconds after start, then every hour (UP-3). The check is a
//!   plain request for `latest.json` on the latest GitHub Release (UP-2).
//! - By default, offer and do not install (UP-4). "Install updates
//!   automatically" is a setting, off by default; "Check for updates" can be
//!   turned off entirely.
//! - Never interrupt a job (UP-5). Automatic install waits for no job to be
//!   running; a person pressing Install while one runs can wait or pause it.
//! - Release held locks before the installer runs (UP-6).
//! - Only ever move up (UP-7).
//! - Log every check in one line (UP-9).
//! - On Linux only the AppImage updates itself; a DEB is updated by its
//!   package manager, and the app says so (UP-10).
//!
//! The file has two halves. The top half is the policy as small pure
//! functions with no I/O, which is where the unit tests are. The bottom half
//! is the thin glue to `tauri-plugin-updater`, which downloads, verifies
//! the signature against the public key in `tauri.conf.json` (UP-1) and
//! installs. Anything that does not verify is refused by the plugin.

use std::time::Duration;

use serde::Serialize;
use tauri::utils::config::BundleType;

use crate::error::{AppError, ErrorCode};
use mailsave_core::persistence::Settings;

/// Name of the event sent to the window when a newer release is found.
pub const UPDATE_AVAILABLE_EVENT: &str = "update_available";

/// How long after start the first check waits, to stay out of the way of
/// startup (UP-3).
pub const FIRST_CHECK_AFTER: Duration = Duration::from_secs(20);

/// How often to check after the first one (UP-3). Hourly means a release
/// reaches people the same working day.
pub const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);

/// The GitHub repository releases come from.
pub const RELEASES: &str = "https://github.com/markcastle/mailsave/releases";

/// How long "pause the job and update now" waits for the job to stop.
pub const PAUSE_TIMEOUT: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// Policy: pure functions, no I/O.
// ---------------------------------------------------------------------------

/// How this copy of MailSave gets new versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum InstallRoute {
    /// The app installs updates itself: Windows NSIS, macOS app, Linux
    /// AppImage.
    InApp,
    /// A package manager owns this install (DEB or RPM). The app checks and
    /// tells the person, but does not offer Install (UP-10).
    PackageManager,
    /// A development build run from source. It can check, but there is
    /// nothing installed to replace.
    Development,
}

/// Works out the install route from the bundle type the Tauri bundler
/// stamped into this binary (`None` for a build that was never bundled).
pub fn install_route(bundle: Option<BundleType>) -> InstallRoute {
    match bundle {
        Some(BundleType::Nsis | BundleType::Msi | BundleType::App | BundleType::Dmg) => InstallRoute::InApp,
        Some(BundleType::AppImage) => InstallRoute::InApp,
        Some(BundleType::Deb | BundleType::Rpm) => InstallRoute::PackageManager,
        None => InstallRoute::Development,
    }
}

/// What pressing Install does, given whether a job is running and whether
/// the person chose "pause the job and update now".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallDecision {
    /// Nothing is running: install now.
    Now,
    /// Pause the running job at a safe boundary, then install.
    PauseFirst,
    /// Wait for the running job to finish. Installing closes the app, which
    /// would cut the job short.
    Wait,
}

/// Pure: whether to install now. Mirrors Keevoro's rule.
pub fn may_install(busy: bool, pause_first: bool) -> InstallDecision {
    match (busy, pause_first) {
        (false, _) => InstallDecision::Now,
        (true, true) => InstallDecision::PauseFirst,
        (true, false) => InstallDecision::Wait,
    }
}

/// What the background check does once it has an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterCheck {
    /// Nothing newer: do nothing.
    Nothing,
    /// Tell the window, which shows the banner.
    Offer,
    /// Install without asking (the person turned that on, the app can
    /// update itself, and no job is running).
    Install,
}

/// Pure: what to do after a background check.
///
/// Automatic install needs all three of: the setting on, an install route
/// the app controls, and no job running. Anything less is an offer, so the
/// person always hears about a newer version.
pub fn after_check(newer: bool, settings: &Settings, route: InstallRoute, busy: bool) -> AfterCheck {
    if !newer {
        return AfterCheck::Nothing;
    }
    let automatic =
        settings.auto_update && route == InstallRoute::InApp && may_install(busy, false) == InstallDecision::Now;
    if automatic {
        AfterCheck::Install
    } else {
        AfterCheck::Offer
    }
}

/// Pure: whether `candidate` is strictly higher than `current` (UP-7).
/// A version that does not parse as semver is never newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (
        semver::Version::parse(candidate.trim_start_matches('v')),
        semver::Version::parse(current.trim_start_matches('v')),
    ) {
        (Ok(candidate), Ok(current)) => candidate > current,
        _ => false,
    }
}

/// Pure: the release page for `version`, which holds its changelog section.
///
/// # Errors
///
/// [`ErrorCode::InvalidRequest`] if `version` is not a semver version, so
/// nothing but a MailSave release page can ever be opened this way.
pub fn release_notes_url(version: &str) -> Result<String, AppError> {
    let version = version.trim_start_matches('v');
    semver::Version::parse(version)
        .map(|parsed| format!("{RELEASES}/tag/v{parsed}"))
        .map_err(|_| {
            AppError::new(
                ErrorCode::InvalidRequest,
                format!("\"{version}\" is not a MailSave version number."),
            )
        })
}

/// The outcome of one check, for the log line UP-9 asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// No newer release.
    UpToDate,
    /// A newer release exists.
    Available(String),
    /// The check could not be made, and why.
    Failed(String),
    /// The person turned checks off, so none was made.
    TurnedOff,
}

impl CheckOutcome {
    /// One line for the log. When someone says the app is not updating,
    /// this line answers it.
    pub fn log_line(&self, trigger: Trigger) -> String {
        let who = match trigger {
            Trigger::Background => "scheduled",
            Trigger::Person => "requested",
        };
        match self {
            Self::UpToDate => format!("update check ({who}): up to date"),
            Self::Available(version) => {
                format!("update check ({who}): update {version} available")
            }
            Self::Failed(reason) => format!("update check ({who}) failed: {reason}"),
            Self::TurnedOff => format!("update check ({who}) skipped: turned off in Settings"),
        }
    }
}

/// Who started a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The 20-second or hourly timer.
    Background,
    /// The person pressed "Check for updates".
    Person,
}

// ---------------------------------------------------------------------------
// Contract types the window receives.
// ---------------------------------------------------------------------------

/// A newer release, as the window shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AvailableUpdate {
    /// The newer version, for example `0.2.0`.
    pub version: String,
    /// The release page with its notes.
    pub notes_url: String,
    /// When it was published, RFC 3339, if the feed says.
    pub published_at: Option<String>,
}

/// The answer to "Check for updates".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UpdateStatus {
    /// The running version.
    pub current_version: String,
    /// How this copy gets updates.
    pub install_route: InstallRoute,
    /// The newer release, or `null` when up to date.
    pub available: Option<AvailableUpdate>,
}

/// The `update_available` event payload.
///
/// Like every event it carries an ID and an increasing revision (spec 12).
/// The ID is the release version, so the window can tell a repeat of the
/// same offer from a new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UpdateAvailableEvent {
    /// The release this event is about.
    pub id: String,
    /// Increases with every event the shell sends.
    pub revision: u64,
    /// The running version.
    pub current_version: String,
    /// How this copy gets updates.
    pub install_route: InstallRoute,
    /// The newer release.
    pub update: AvailableUpdate,
}

/// What `install_update` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum InstallOutcome {
    /// The update is installing; the app restarts into the new version.
    Installing {
        /// The version being installed.
        version: String,
    },
    /// A job is running; the update waits for it to finish.
    WaitingForJob {
        /// What to tell the person.
        message: String,
    },
}

/// What is said while an update waits for a running job.
pub const WAITING_FOR_JOB: &str = "MailSave will update once the running job finishes, so nothing is cut short. You can pause the job and update now instead.";

// ---------------------------------------------------------------------------
// Glue to tauri-plugin-updater. Thin on purpose: every decision is above.
// ---------------------------------------------------------------------------

mod glue {
    use tauri::{AppHandle, Emitter, Manager};
    use tauri_plugin_updater::{Update, UpdaterExt};

    use super::*;
    use crate::state::AppState;

    /// The install route of this running binary.
    pub fn this_route() -> InstallRoute {
        install_route(tauri::utils::platform::bundle_type())
    }

    fn current_version(app: &AppHandle) -> String {
        app.package_info().version.to_string()
    }

    fn describe(update: &Update) -> Result<AvailableUpdate, AppError> {
        Ok(AvailableUpdate {
            version: update.version.clone(),
            notes_url: release_notes_url(&update.version)?,
            published_at: update.date.map(|date| date.to_string()),
        })
    }

    /// Asks the feed once and logs the outcome in one line.
    ///
    /// Returns the plugin's handle to the newer release, if there is one.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::UpdatesTurnedOff`] when checks are off, and
    /// [`ErrorCode::UpdateCheckFailed`] when the feed cannot be read.
    pub async fn check_once(app: &AppHandle, trigger: Trigger) -> Result<Option<Update>, AppError> {
        let state = app.state::<AppState>();
        if !state.settings().check_for_updates {
            // A refusal the person chose, not a failure: info, one line.
            log::info!("{}", CheckOutcome::TurnedOff.log_line(trigger));
            return Err(AppError::unlogged(
                ErrorCode::UpdatesTurnedOff,
                "Checking for updates is turned off.",
            ));
        }
        let current = current_version(app);
        let found = async {
            let updater = app.updater().map_err(|e| e.to_string())?;
            updater.check().await.map_err(|e| e.to_string())
        }
        .await;
        match found {
            Ok(Some(update)) if is_newer(&update.version, &current) => {
                log::info!("{}", CheckOutcome::Available(update.version.clone()).log_line(trigger));
                Ok(Some(update))
            }
            Ok(_) => {
                log::info!("{}", CheckOutcome::UpToDate.log_line(trigger));
                Ok(None)
            }
            Err(reason) => {
                let error = AppError::unlogged(
                    ErrorCode::UpdateCheckFailed,
                    format!("MailSave could not check for updates: {reason}."),
                );
                log::warn!(
                    "{} (correlation {})",
                    CheckOutcome::Failed(reason).log_line(trigger),
                    error.correlation_id
                );
                Err(error)
            }
        }
    }

    /// The `check_update` command's work.
    pub async fn status(app: &AppHandle) -> Result<UpdateStatus, AppError> {
        let found = check_once(app, Trigger::Person).await?;
        Ok(UpdateStatus {
            current_version: current_version(app),
            install_route: this_route(),
            available: found.as_ref().map(describe).transpose()?,
        })
    }

    fn offer(app: &AppHandle, update: &Update) -> Result<(), AppError> {
        let state = app.state::<AppState>();
        let event = UpdateAvailableEvent {
            id: update.version.clone(),
            revision: state.next_revision(),
            current_version: current_version(app),
            install_route: this_route(),
            update: describe(update)?,
        };
        app.emit(UPDATE_AVAILABLE_EVENT, &event).map_err(|e| {
            AppError::new(
                ErrorCode::UpdateCheckFailed,
                format!("MailSave found an update but could not show it: {e}."),
            )
        })
    }

    /// Starts the timer: first check after 20 seconds, then hourly.
    pub fn start(app: AppHandle) {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(FIRST_CHECK_AFTER).await;
            loop {
                background_check(&app).await;
                tokio::time::sleep(CHECK_EVERY).await;
            }
        });
    }

    async fn background_check(app: &AppHandle) {
        // Errors were already logged in one line by check_once.
        let Ok(Some(update)) = check_once(app, Trigger::Background).await else {
            return;
        };
        let state = app.state::<AppState>();
        let decision = after_check(true, &state.settings(), this_route(), state.work().busy());
        let result = match decision {
            AfterCheck::Nothing => Ok(()),
            AfterCheck::Offer => offer(app, &update),
            AfterCheck::Install => {
                log::info!("installing update {} automatically", update.version);
                install(app, update).await.map(|_| ())
            }
        };
        if let Err(error) = result {
            log::warn!("after the update check: {error}");
        }
    }

    /// The `install_update` command's work.
    pub async fn install_requested(app: &AppHandle, pause_first: bool) -> Result<InstallOutcome, AppError> {
        match this_route() {
            InstallRoute::InApp => {}
            InstallRoute::PackageManager => {
                return Err(AppError::new(
                    ErrorCode::UpdateNeedsPackageManager,
                    "This copy of MailSave was installed as a package, so it is updated by installing the new package.",
                ));
            }
            InstallRoute::Development => {
                return Err(AppError::new(
                    ErrorCode::NotAnInstalledRelease,
                    "This is a development build, so there is no installed copy to update.",
                ));
            }
        }
        let state = app.state::<AppState>();
        let work = state.work();
        match may_install(work.busy(), pause_first) {
            InstallDecision::Wait => {
                return Ok(InstallOutcome::WaitingForJob {
                    message: WAITING_FOR_JOB.into(),
                });
            }
            InstallDecision::PauseFirst => {
                let paused = tauri::async_runtime::spawn_blocking(move || work.pause_at_safe_boundary(PAUSE_TIMEOUT))
                    .await
                    .unwrap_or(false);
                if !paused {
                    return Err(AppError::new(
                        ErrorCode::JobDidNotPause,
                        "The running job did not reach a safe point in time, so MailSave has not updated yet.",
                    ));
                }
            }
            InstallDecision::Now => {}
        }
        let Some(update) = check_once(app, Trigger::Person).await? else {
            return Err(AppError::new(
                ErrorCode::AlreadyUpToDate,
                "MailSave is already up to date.",
            ));
        };
        install(app, update).await
    }

    async fn install(app: &AppHandle, update: Update) -> Result<InstallOutcome, AppError> {
        let failed = |e: tauri_plugin_updater::Error| {
            AppError::new(
                ErrorCode::UpdateInstallFailed,
                format!("MailSave could not install the update: {e}."),
            )
        };
        let version = update.version.clone();
        log::info!("downloading update {version}");
        // `download` verifies the signature against the public key in
        // tauri.conf.json and refuses anything that does not match (UP-1).
        let bytes = update.download(|_, _| {}, || {}).await.map_err(failed)?;
        let state = app.state::<AppState>();
        // A job may have started while the download ran.
        if state.work().busy() {
            return Ok(InstallOutcome::WaitingForJob {
                message: WAITING_FOR_JOB.into(),
            });
        }
        state.locks().release_before_install();
        log::info!("installing update {version}");
        update.install(bytes).map_err(failed)?;
        log::info!("update {version} installed, restarting");
        app.restart();
    }
}

pub use glue::{install_requested, start, status, this_route};

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(auto_update: bool) -> Settings {
        Settings {
            auto_update,
            ..Settings::default()
        }
    }

    #[test]
    fn checks_twenty_seconds_after_start_then_hourly() {
        assert_eq!(FIRST_CHECK_AFTER, Duration::from_secs(20));
        assert_eq!(CHECK_EVERY, Duration::from_secs(3600));
    }

    #[test]
    fn an_update_never_cuts_short_a_running_job() {
        assert_eq!(may_install(false, false), InstallDecision::Now);
        assert_eq!(may_install(false, true), InstallDecision::Now);
        assert_eq!(may_install(true, false), InstallDecision::Wait);
        assert_eq!(may_install(true, true), InstallDecision::PauseFirst);
    }

    #[test]
    fn the_default_is_to_offer_not_install() {
        let decision = after_check(true, &Settings::default(), InstallRoute::InApp, false);
        assert_eq!(decision, AfterCheck::Offer);
    }

    #[test]
    fn automatic_install_needs_the_setting_the_route_and_no_job() {
        assert_eq!(
            after_check(true, &settings(true), InstallRoute::InApp, false),
            AfterCheck::Install
        );
        assert_eq!(
            after_check(true, &settings(true), InstallRoute::InApp, true),
            AfterCheck::Offer,
            "a running job turns automatic install into an offer"
        );
        assert_eq!(
            after_check(true, &settings(true), InstallRoute::PackageManager, false),
            AfterCheck::Offer
        );
        assert_eq!(
            after_check(true, &settings(true), InstallRoute::Development, false),
            AfterCheck::Offer
        );
    }

    #[test]
    fn nothing_newer_means_nothing_happens() {
        assert_eq!(
            after_check(false, &settings(true), InstallRoute::InApp, false),
            AfterCheck::Nothing
        );
    }

    #[test]
    fn only_ever_moves_up() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("not a version", "0.1.0"));
        assert!(!is_newer("0.2.0", "garbage"));
    }

    #[test]
    fn bundles_map_to_how_they_update() {
        assert_eq!(install_route(Some(BundleType::Nsis)), InstallRoute::InApp);
        assert_eq!(install_route(Some(BundleType::App)), InstallRoute::InApp);
        assert_eq!(install_route(Some(BundleType::AppImage)), InstallRoute::InApp);
        assert_eq!(install_route(Some(BundleType::Deb)), InstallRoute::PackageManager);
        assert_eq!(install_route(Some(BundleType::Rpm)), InstallRoute::PackageManager);
        assert_eq!(install_route(None), InstallRoute::Development);
    }

    #[test]
    fn release_notes_link_only_to_mailsave_release_pages() {
        assert_eq!(
            release_notes_url("0.2.0").unwrap(),
            "https://github.com/markcastle/mailsave/releases/tag/v0.2.0"
        );
        assert_eq!(
            release_notes_url("v1.2.3").unwrap(),
            "https://github.com/markcastle/mailsave/releases/tag/v1.2.3"
        );
        let refused = release_notes_url("../../evil").unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert!(release_notes_url("0.2.0?x=https://example.com").is_err());
    }

    #[test]
    fn every_check_is_one_log_line() {
        let lines = [
            CheckOutcome::UpToDate.log_line(Trigger::Background),
            CheckOutcome::Available("0.2.0".into()).log_line(Trigger::Person),
            CheckOutcome::Failed("timed out".into()).log_line(Trigger::Background),
            CheckOutcome::TurnedOff.log_line(Trigger::Background),
        ];
        assert_eq!(lines[0], "update check (scheduled): up to date");
        assert_eq!(lines[1], "update check (requested): update 0.2.0 available");
        assert_eq!(lines[2], "update check (scheduled) failed: timed out");
        assert_eq!(lines[3], "update check (scheduled) skipped: turned off in Settings");
        assert!(lines.iter().all(|line| !line.contains('\n')));
    }

    #[test]
    fn the_event_and_status_are_camel_case() {
        let update = AvailableUpdate {
            version: "0.2.0".into(),
            notes_url: release_notes_url("0.2.0").unwrap(),
            published_at: None,
        };
        let event = UpdateAvailableEvent {
            id: "0.2.0".into(),
            revision: 3,
            current_version: "0.1.0".into(),
            install_route: InstallRoute::PackageManager,
            update: update.clone(),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["currentVersion"], "0.1.0");
        assert_eq!(json["installRoute"], "packageManager");
        assert_eq!(json["revision"], 3);
        assert_eq!(json["update"]["notesUrl"], update.notes_url);
        assert!(json["update"]["publishedAt"].is_null());

        let status = UpdateStatus {
            current_version: "0.1.0".into(),
            install_route: InstallRoute::InApp,
            available: None,
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["installRoute"], "inApp");
        assert!(json["available"].is_null());
    }

    #[test]
    fn install_outcomes_are_tagged_by_state() {
        let installing = serde_json::to_value(InstallOutcome::Installing {
            version: "0.2.0".into(),
        })
        .unwrap();
        assert_eq!(installing["state"], "installing");
        assert_eq!(installing["version"], "0.2.0");
        let waiting = serde_json::to_value(InstallOutcome::WaitingForJob {
            message: WAITING_FOR_JOB.into(),
        })
        .unwrap();
        assert_eq!(waiting["state"], "waitingForJob");
    }
}
