//! `mailsave update`: replace this program with the newest release.
//!
//! It checks only when asked (spec UP-8): there is no background check in
//! the command line. Every run ends in one line saying what happened, up
//! to date, update available, installed, or why it failed (spec UP-9).
//! With `--check` it only says whether something newer exists.
//!
//! The download is checked against the release's `SHA256SUMS` and its
//! minisign signature inside `mailsave-update`; this file only decides
//! what to say and which exit code goes with it.

use crate::exit::Exit;
use crate::output::Output;
use mailsave_update::{Check, Platform, Release, UpdateError};
use serde_json::{Map, Value};

/// What `mailsave update` needs done for it. The real one is [`Live`]; the
/// tests use a pretend one so they need no network and replace nothing.
pub trait Updates {
    /// Is there a release newer than `current`?
    ///
    /// # Errors
    ///
    /// Why GitHub could not be asked.
    fn check(&self, current: &str) -> Result<Check, UpdateError>;

    /// The checked program for `platform` from `release`.
    ///
    /// # Errors
    ///
    /// Why it could not be downloaded or did not pass its checks.
    fn download(&self, release: &Release, platform: Platform) -> Result<Vec<u8>, UpdateError>;

    /// Puts `program` in place of this one.
    ///
    /// # Errors
    ///
    /// Why it could not be put in place.
    fn swap_in(&self, program: &[u8]) -> Result<(), UpdateError>;
}

/// The real thing: GitHub, MailSave's release key, and this program.
pub struct Live {
    web: mailsave_update::GitHub,
    key: &'static str,
}

impl Live {
    /// The updater as released, with the key built into this program.
    pub fn new() -> Self {
        Self::with_key(mailsave_update::RELEASE_PUBLIC_KEY)
    }

    fn with_key(key: &'static str) -> Self {
        Self {
            web: mailsave_update::GitHub::new(),
            key,
        }
    }
}

impl Updates for Live {
    fn check(&self, current: &str) -> Result<Check, UpdateError> {
        mailsave_update::check(&self.web, current)
    }

    fn download(&self, release: &Release, platform: Platform) -> Result<Vec<u8>, UpdateError> {
        mailsave_update::download_cli(&self.web, release, platform, self.key)
    }

    fn swap_in(&self, program: &[u8]) -> Result<(), UpdateError> {
        use mailsave_update::Swap;
        mailsave_update::RunningProgram.swap_in(program)
    }
}

/// The exit code for a problem: something a person must sort out is 3,
/// anything that may work if tried again is 2.
fn exit_for(error: &UpdateError) -> Exit {
    match error {
        UpdateError::UnsupportedPlatform { .. }
        | UpdateError::NoBuild { .. }
        | UpdateError::KeyNotConfigured
        | UpdateError::Install(_) => Exit::NeedsAttention,
        UpdateError::NotFound
        | UpdateError::Refused
        | UpdateError::Network(_)
        | UpdateError::Unexpected(_)
        | UpdateError::BadChecksum
        | UpdateError::NoSignature { .. }
        | UpdateError::BadSignature(_) => Exit::Failed,
    }
}

fn fields(pairs: &[(&str, &str)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| ((*k).to_string(), Value::from(*v))).collect()
}

/// Runs `mailsave update`: checks, and unless `check_only`, downloads and
/// installs. `current` is this program's version and `platform` the
/// computer it runs on, or `None` for one MailSave does not build for.
pub fn run(
    updates: &dyn Updates,
    current: &str,
    platform: Option<Platform>,
    check_only: bool,
    output: &mut Output<'_>,
) -> Exit {
    let failed = |output: &mut Output<'_>, error: UpdateError, pairs: &[(&str, &str)]| {
        output.finish(
            "update",
            exit_for(&error),
            &format!("Update failed: {error}."),
            fields(pairs),
        )
    };
    let release = match updates.check(current) {
        Ok(Check::UpToDate { latest }) => {
            return output.finish(
                "update",
                Exit::Success,
                &format!("MailSave {current} is up to date (the latest release is {latest})."),
                fields(&[("result", "up_to_date"), ("current", current), ("latest", &latest)]),
            );
        }
        Ok(Check::Available(release)) => release,
        Err(error) => return failed(output, error, &[("current", current)]),
    };
    let about = [
        ("current", current),
        ("latest", release.version.as_str()),
        ("page", release.page.as_str()),
    ];
    if check_only {
        let mut pairs = vec![("result", "available")];
        pairs.extend(about);
        return output.finish(
            "update",
            Exit::Success,
            &format!(
                "MailSave {} is available (this is {current}). Run `mailsave update` to install it. What's new: {}",
                release.version, release.page
            ),
            fields(&pairs),
        );
    }
    let Some(platform) = platform else {
        let error = UpdateError::UnsupportedPlatform {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
        };
        return failed(output, error, &about);
    };
    output.progress(&format!("Updating MailSave {current} to {}...", release.version));
    let installed = updates
        .download(&release, platform)
        .and_then(|program| updates.swap_in(&program));
    match installed {
        Ok(()) => {
            let mut pairs = vec![("result", "installed")];
            pairs.extend(about);
            output.finish(
                "update",
                Exit::Success,
                &format!(
                    "MailSave {} is installed. What's new: {}",
                    release.version, release.page
                ),
                fields(&pairs),
            )
        }
        Err(error) => failed(output, error, &about),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A pretend updater: answers from a script and records what was done.
    struct Pretend {
        check: fn() -> Result<Check, UpdateError>,
        download: fn() -> Result<Vec<u8>, UpdateError>,
        swap: fn() -> Result<(), UpdateError>,
        swapped: RefCell<Option<Vec<u8>>>,
    }

    fn release() -> Release {
        Release {
            version: "0.3.0".into(),
            page: "https://github.com/markcastle/mailsave/releases/tag/v0.3.0".into(),
            assets: Vec::new(),
        }
    }

    impl Pretend {
        fn new() -> Self {
            Self {
                check: || Ok(Check::Available(release())),
                download: || Ok(b"new program".to_vec()),
                swap: || Ok(()),
                swapped: RefCell::default(),
            }
        }
    }

    impl Updates for Pretend {
        fn check(&self, current: &str) -> Result<Check, UpdateError> {
            assert_eq!(current, "0.2.0");
            (self.check)()
        }
        fn download(&self, release: &Release, platform: Platform) -> Result<Vec<u8>, UpdateError> {
            assert_eq!((release.version.as_str(), platform), ("0.3.0", Platform::LinuxX64));
            (self.download)()
        }
        fn swap_in(&self, program: &[u8]) -> Result<(), UpdateError> {
            (self.swap)()?;
            *self.swapped.borrow_mut() = Some(program.to_vec());
            Ok(())
        }
    }

    fn update(pretend: &Pretend, platform: Option<Platform>, check_only: bool, json: bool) -> (Exit, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exit = run(
            pretend,
            "0.2.0",
            platform,
            check_only,
            &mut Output::new(&mut out, &mut err, json),
        );
        (exit, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn a_newer_release_is_installed_and_said_in_one_line() {
        let pretend = Pretend::new();
        let (exit, out, err) = update(&pretend, Some(Platform::LinuxX64), false, false);
        assert_eq!(exit, Exit::Success);
        assert_eq!(
            out,
            "Updating MailSave 0.2.0 to 0.3.0...\nMailSave 0.3.0 is installed. What's new: https://github.com/markcastle/mailsave/releases/tag/v0.3.0\n"
        );
        assert!(err.is_empty());
        assert_eq!(pretend.swapped.borrow().as_deref(), Some(&b"new program"[..]));

        let (_, out, _) = update(&Pretend::new(), Some(Platform::LinuxX64), false, true);
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["status"], "ok");
        assert_eq!(value["result"], "installed");
        assert_eq!(value["latest"], "0.3.0");
    }

    #[test]
    fn check_only_changes_nothing() {
        let pretend = Pretend::new();
        let (exit, out, _) = update(&pretend, Some(Platform::LinuxX64), true, false);
        assert_eq!(exit, Exit::Success);
        assert!(
            out.starts_with("MailSave 0.3.0 is available (this is 0.2.0). Run `mailsave update`"),
            "{out}"
        );
        assert!(pretend.swapped.borrow().is_none());
        // Even on a computer MailSave does not build for.
        let (exit, out, _) = update(&pretend, None, true, true);
        assert_eq!(exit, Exit::Success);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["result"], "available");
    }

    #[test]
    fn up_to_date_is_one_line_too() {
        let mut pretend = Pretend::new();
        pretend.check = || Ok(Check::UpToDate { latest: "0.2.0".into() });
        let (exit, out, _) = update(&pretend, Some(Platform::LinuxX64), false, false);
        assert_eq!(exit, Exit::Success);
        assert_eq!(out, "MailSave 0.2.0 is up to date (the latest release is 0.2.0).\n");
        let (_, out, _) = update(&pretend, Some(Platform::LinuxX64), false, true);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["result"], "up_to_date");
    }

    #[test]
    fn failures_say_why_and_pick_the_right_exit_code() {
        let mut offline = Pretend::new();
        offline.check = || Err(UpdateError::Network("no route".into()));
        let (exit, out, err) = update(&offline, Some(Platform::LinuxX64), false, false);
        assert_eq!(exit, Exit::Failed);
        assert!(out.is_empty());
        assert!(
            err.starts_with("Update failed: Couldn't reach GitHub (no route)."),
            "{err}"
        );

        let mut tampered = Pretend::new();
        tampered.download = || Err(UpdateError::BadChecksum);
        let (exit, out, _) = update(&tampered, Some(Platform::LinuxX64), false, true);
        assert_eq!(exit, Exit::Failed);
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["status"], "failed");
        assert!(value["error"].as_str().unwrap().contains("checksum"));
        assert!(tampered.swapped.borrow().is_none());

        let mut no_key = Pretend::new();
        no_key.download = || Err(UpdateError::KeyNotConfigured);
        assert_eq!(
            update(&no_key, Some(Platform::LinuxX64), false, false).0,
            Exit::NeedsAttention
        );

        let mut read_only = Pretend::new();
        read_only.swap = || Err(UpdateError::Install("permission denied".into()));
        let (exit, _, err) = update(&read_only, Some(Platform::LinuxX64), false, false);
        assert_eq!(exit, Exit::NeedsAttention);
        assert!(err.contains("permission denied"), "{err}");

        let (exit, _, err) = update(&Pretend::new(), None, false, false);
        assert_eq!(exit, Exit::NeedsAttention);
        assert!(err.contains("no MailSave program for this kind of computer"), "{err}");
    }

    #[test]
    fn every_problem_has_an_exit_code() {
        let attention = [
            UpdateError::UnsupportedPlatform {
                os: "x".into(),
                arch: "y".into(),
            },
            UpdateError::NoBuild {
                version: "0.3.0".into(),
                platform: Platform::LinuxX64,
            },
            UpdateError::KeyNotConfigured,
            UpdateError::Install(String::new()),
        ];
        let failed = [
            UpdateError::NotFound,
            UpdateError::Refused,
            UpdateError::Network(String::new()),
            UpdateError::Unexpected(String::new()),
            UpdateError::BadChecksum,
            UpdateError::NoSignature {
                version: "0.3.0".into(),
                asset: "x".into(),
            },
            UpdateError::BadSignature(String::new()),
        ];
        assert!(attention.iter().all(|e| exit_for(e) == Exit::NeedsAttention));
        assert!(failed.iter().all(|e| exit_for(e) == Exit::Failed));
    }

    #[test]
    fn the_released_updater_will_not_install_without_its_key() {
        // The placeholder key refuses before any download is attempted, so
        // this needs no network.
        let live = Live::with_key(mailsave_update::signature::PLACEHOLDER);
        let err = live.download(&release(), Platform::LinuxX64).unwrap_err();
        assert!(matches!(err, UpdateError::KeyNotConfigured));
        let _ = Live::new();
    }
}
