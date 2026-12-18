//! `cargo xtask release`: cutting a release.
//!
//! This is the one place a release is cut. The Release workflow on GitHub
//! runs it, and so can a person at a terminal, so the two routes cannot
//! drift apart. In order, it:
//!
//! 1. fetches tags, so it counts from releases cut on GitHub and not from
//!    the last one this checkout happens to know about;
//! 2. works out the version from the changelog, unless one was given;
//! 3. refuses a version that already exists or is not higher than every
//!    tag (installed copies only ever move up), and refuses a working tree
//!    with uncommitted changes (a release commit carries only the version);
//! 4. dates the changelog, which refuses when Unreleased is empty, before
//!    any version number has moved;
//! 5. sets the version in `Cargo.toml`, `package.json` and
//!    `src-tauri/tauri.conf.json` (each only if it exists and carries one;
//!    see [`crate::manifest`]) and brings `Cargo.lock` in step;
//! 6. commits exactly those files as `Release vX.Y.Z` and makes the
//!    annotated tag `vX.Y.Z`.
//!
//! Pushing is left to the caller: `git push --follow-tags` from a terminal,
//! or the workflow's own push step.

use crate::changelog::{self, ChangelogError};
use crate::manifest::{self, ManifestError};
use crate::project::{Files, ProjectError, Tools};
use crate::version::Version;
use std::io::Write;

/// The changelog.
pub const CHANGELOG: &str = "CHANGELOG.md";
/// The workspace manifest, whose `[workspace.package]` version every crate
/// inherits.
pub const MANIFEST: &str = "Cargo.toml";
/// The lock file, which records the workspace crates' versions too.
pub const LOCK: &str = "Cargo.lock";
/// The screens' npm package.
pub const PACKAGE_JSON: &str = "package.json";
/// The desktop app's Tauri configuration.
pub const TAURI_CONF: &str = "src-tauri/tauri.conf.json";

/// Why a release was not cut. Each says what to do about it.
#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    /// The changelog refused (nothing to release, already released).
    #[error(transparent)]
    Changelog(#[from] ChangelogError),
    /// A file's version could not be read or set.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A file or a program let us down.
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// There is already a tag for this version.
    #[error("v{0} already exists. Pick a higher version, or leave it out and the changelog decides.")]
    Exists(Version),
    /// The version would not be an update for anyone.
    #[error(
        "{version} is not higher than {highest}, the newest release. Installed copies only ever move to a higher version, so a release must go up."
    )]
    NotHigher {
        /// The version asked for.
        version: Version,
        /// The highest tag there is.
        highest: Version,
    },
    /// The working tree has changes that are not committed.
    #[error("Commit or stash your changes first; a release commit should carry only the version. Uncommitted:\n{0}")]
    Dirty(String),
    /// The files were changed but `Cargo.lock` could not follow.
    #[error(
        "Couldn't update Cargo.lock for the new version ({0}). The changelog and manifests were already changed: undo with `git checkout -- .` and try again."
    )]
    Lock(ProjectError),
}

/// Cuts a release in the project behind `files` and `tools`, dated `today`
/// (`2026-12-18`). With `asked`, that version; otherwise the changelog
/// decides. Progress is told to `log`, for a person. Returns the version
/// cut.
///
/// # Errors
///
/// Any [`ReleaseError`]. Nothing is committed or tagged unless every step
/// before it worked.
pub fn cut(
    files: &dyn Files,
    tools: &dyn Tools,
    asked: Option<Version>,
    today: &str,
    log: &mut dyn Write,
) -> Result<Version, ReleaseError> {
    // Releases cut from the button are tagged on GitHub, not here. Without
    // them this would count up from a stale number.
    if tools.git(&["fetch", "--tags", "--quiet"]).is_err() {
        say(log, "Could not fetch tags; working from the ones already here.");
    }
    let highest = Version::highest_tag(&tools.git(&["tag", "-l", "v*"])?);
    let text = files.require(CHANGELOG)?;
    let version = match asked {
        Some(version) => version,
        None => {
            let next = changelog::next_version(&text, highest)?;
            say(log, &format!("Releasing {}: {}.", next.version, next.why));
            next.version
        }
    };
    if !tools.git(&["tag", "-l", &format!("v{version}")])?.trim().is_empty() {
        return Err(ReleaseError::Exists(version));
    }
    if version <= highest && highest != Version::ZERO {
        return Err(ReleaseError::NotHigher { version, highest });
    }
    let dirty = tools.git(&["status", "--porcelain"])?;
    if !dirty.trim().is_empty() {
        return Err(ReleaseError::Dirty(dirty.trim_end().to_string()));
    }

    // Everything is worked out before anything is written, so a refusal
    // (an empty changelog above all) leaves the tree as it was.
    let mut changes = vec![
        (CHANGELOG, changelog::release(&text, version, today)?),
        (
            MANIFEST,
            manifest::set_cargo_version(&files.require(MANIFEST)?, version)?,
        ),
    ];
    for json in [PACKAGE_JSON, TAURI_CONF] {
        if let Some(text) = files.read(json)? {
            match manifest::set_json_version(json, &text, version)? {
                Some(bumped) => changes.push((json, bumped)),
                None => say(
                    log,
                    &format!("{json} has no version of its own; it follows Cargo.toml."),
                ),
            }
        }
    }
    for (path, text) in &changes {
        files.write(path, text)?;
    }
    tools
        .cargo(&["update", "--workspace", "--quiet"])
        .map_err(ReleaseError::Lock)?;

    let mut staged: Vec<&str> = changes.iter().map(|(path, _)| *path).collect();
    if files.read(LOCK)?.is_some() {
        staged.push(LOCK);
    }
    let mut add = vec!["add", "--"];
    add.extend(&staged);
    tools.git(&add)?;
    tools.git(&["commit", "--quiet", "-m", &format!("Release v{version}")])?;
    tools.git(&[
        "tag",
        "-a",
        &format!("v{version}"),
        "-m",
        &format!("MailSave v{version}"),
    ])?;
    say(
        log,
        &format!(
            "\nTagged v{version} ({}). Now push it to build and publish:\n\n  git push --follow-tags\n",
            staged.join(", ")
        ),
    );
    Ok(version)
}

/// Tells the person something. A closed standard error is no reason to
/// stop a release half way, so a failed write is ignored.
fn say(log: &mut dyn Write, line: &str) {
    let _ = writeln!(log, "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// A project held in memory, with a git that answers from a script and
    /// records what it was asked.
    #[derive(Default)]
    struct Fake {
        files: RefCell<BTreeMap<String, String>>,
        tags: String,
        status: String,
        fetch_fails: bool,
        cargo_fails: bool,
        asked: RefCell<Vec<String>>,
    }

    impl Files for Fake {
        fn read(&self, path: &str) -> Result<Option<String>, ProjectError> {
            Ok(self.files.borrow().get(path).cloned())
        }
        fn write(&self, path: &str, text: &str) -> Result<(), ProjectError> {
            self.files.borrow_mut().insert(path.into(), text.into());
            Ok(())
        }
    }

    impl Tools for Fake {
        fn git(&self, args: &[&str]) -> Result<String, ProjectError> {
            self.asked.borrow_mut().push(format!("git {}", args.join(" ")));
            let fail = || ProjectError::Tool {
                command: "git fetch".into(),
                message: "no remote".into(),
            };
            match args {
                ["fetch", ..] if self.fetch_fails => Err(fail()),
                ["tag", "-l", "v*"] => Ok(self.tags.clone()),
                ["tag", "-l", tag] => Ok(self
                    .tags
                    .lines()
                    .filter(|t| t == tag)
                    .map(|t| format!("{t}\n"))
                    .collect()),
                ["status", ..] => Ok(self.status.clone()),
                _ => Ok(String::new()),
            }
        }
        fn cargo(&self, args: &[&str]) -> Result<String, ProjectError> {
            self.asked.borrow_mut().push(format!("cargo {}", args.join(" ")));
            if self.cargo_fails {
                return Err(ProjectError::Tool {
                    command: "cargo update".into(),
                    message: "offline".into(),
                });
            }
            self.files.borrow_mut().insert(LOCK.into(), "# lock\n".into());
            Ok(String::new())
        }
    }

    const CARGO: &str = "[workspace.package]\nversion = \"0.1.0\"\n";

    fn project(unreleased: &str) -> Fake {
        let fake = Fake::default();
        fake.write(CHANGELOG, &format!("# Changelog\n\n## [Unreleased]\n\n{unreleased}\n"))
            .unwrap();
        fake.write(MANIFEST, CARGO).unwrap();
        fake
    }

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    fn file(fake: &Fake, path: &str) -> String {
        fake.files.borrow().get(path).cloned().unwrap_or_default()
    }

    fn cut_quietly(fake: &Fake, asked: Option<&str>) -> Result<Version, ReleaseError> {
        cut(fake, fake, asked.map(v), "2026-12-18", &mut Vec::new())
    }

    #[test]
    fn the_changelog_picks_the_number_and_everything_agrees() {
        let fake = project("### Added\n\n- The first thing.");
        fake.write(
            PACKAGE_JSON,
            "{\n  \"name\": \"mailsave\",\n  \"version\": \"0.0.0\"\n}\n",
        )
        .unwrap();
        fake.write(TAURI_CONF, "{\"productName\": \"MailSave\", \"version\": \"0.0.0\"}")
            .unwrap();
        let mut log = Vec::new();
        assert_eq!(cut(&fake, &fake, None, "2026-12-18", &mut log).unwrap(), v("0.1.0"));

        let said = String::from_utf8(log).unwrap();
        assert!(said.contains("Releasing 0.1.0: a minor release"), "{said}");
        assert!(said.contains("git push --follow-tags"), "{said}");
        assert!(file(&fake, CHANGELOG).contains("## [0.1.0] - 2026-12-18"));
        assert!(file(&fake, MANIFEST).contains("version = \"0.1.0\""));
        assert!(file(&fake, PACKAGE_JSON).contains("\"version\": \"0.1.0\""));
        assert!(file(&fake, TAURI_CONF).contains("\"version\": \"0.1.0\""));

        let asked = fake.asked.borrow().join("\n");
        assert!(asked.contains("cargo update --workspace --quiet"), "{asked}");
        assert!(
            asked.contains("git add -- CHANGELOG.md Cargo.toml package.json src-tauri/tauri.conf.json Cargo.lock"),
            "{asked}"
        );
        assert!(asked.contains("git commit --quiet -m Release v0.1.0"), "{asked}");
        assert!(asked.contains("git tag -a v0.1.0 -m MailSave v0.1.0"), "{asked}");
    }

    #[test]
    fn a_tauri_config_without_a_version_follows_cargo() {
        let fake = project("### Fixed\n\n- A thing.");
        let tauri = "{\"productName\": \"MailSave\"}";
        fake.write(TAURI_CONF, tauri).unwrap();
        let mut log = Vec::new();
        cut(&fake, &fake, Some(v("0.2.0")), "2026-12-18", &mut log).unwrap();
        assert_eq!(file(&fake, TAURI_CONF), tauri);
        let said = String::from_utf8(log).unwrap();
        assert!(
            said.contains("src-tauri/tauri.conf.json has no version of its own"),
            "{said}"
        );
        assert!(
            fake.asked
                .borrow()
                .iter()
                .any(|a| a == "git add -- CHANGELOG.md Cargo.toml Cargo.lock")
        );
    }

    #[test]
    fn it_counts_on_from_the_highest_tag_even_when_fetching_fails() {
        let mut fake = project("### Fixed\n\n- A thing.");
        fake.tags = "v0.3.0\nv0.10.0\nv0.9.1\n".into();
        fake.fetch_fails = true;
        let mut log = Vec::new();
        assert_eq!(cut(&fake, &fake, None, "2026-12-18", &mut log).unwrap(), v("0.10.1"));
        assert!(String::from_utf8(log).unwrap().contains("Could not fetch tags"));
    }

    #[test]
    fn a_release_refuses_rather_than_do_half_a_job() {
        let empty = project("Nothing yet.");
        let err = cut_quietly(&empty, None).unwrap_err().to_string();
        assert!(err.contains("nothing to release"), "{err}");
        let err = cut_quietly(&empty, Some("0.2.0")).unwrap_err().to_string();
        assert!(err.contains("Say what changed in 0.2.0"), "{err}");
        assert_eq!(file(&empty, MANIFEST), CARGO, "no number moved");

        let mut dirty = project("### Fixed\n\n- A thing.");
        dirty.status = " M src/lib.rs\n".into();
        let err = cut_quietly(&dirty, Some("0.2.0")).unwrap_err().to_string();
        assert!(err.starts_with("Commit or stash your changes first"), "{err}");
        assert!(err.ends_with("M src/lib.rs"), "{err}");

        let mut exists = project("### Fixed\n\n- A thing.");
        exists.tags = "v0.1.0\n".into();
        let err = cut_quietly(&exists, Some("0.1.0")).unwrap_err();
        assert!(matches!(err, ReleaseError::Exists(_)));
        assert!(err.to_string().starts_with("v0.1.0 already exists."));

        let mut lower = project("### Fixed\n\n- A thing.");
        lower.tags = "v0.5.0\n".into();
        let err = cut_quietly(&lower, Some("0.4.9")).unwrap_err();
        assert!(matches!(err, ReleaseError::NotHigher { .. }), "{err}");
        assert!(err.to_string().contains("only ever move to a higher version"));

        for fake in [&empty, &dirty, &exists, &lower] {
            let asked = fake.asked.borrow().join("\n");
            assert!(!asked.contains("commit"), "{asked}");
            assert!(!asked.contains("tag -a"), "{asked}");
        }
    }

    #[test]
    fn a_lock_file_that_will_not_update_says_how_to_undo() {
        let mut fake = project("### Fixed\n\n- A thing.");
        fake.cargo_fails = true;
        let err = cut_quietly(&fake, Some("0.2.0")).unwrap_err();
        assert!(matches!(err, ReleaseError::Lock(_)));
        assert!(err.to_string().contains("git checkout -- ."), "{err}");
        assert!(!fake.asked.borrow().iter().any(|a| a.contains("commit")));
    }

    #[test]
    fn broken_files_stop_the_release_before_anything_is_written() {
        let fake = project("### Fixed\n\n- A thing.");
        fake.write(PACKAGE_JSON, "{ broken").unwrap();
        let err = cut_quietly(&fake, Some("0.2.0")).unwrap_err();
        assert!(matches!(err, ReleaseError::Manifest(_)), "{err}");
        assert!(!file(&fake, CHANGELOG).contains("0.2.0"), "nothing was written");

        let no_changelog = Fake::default();
        let err = cut_quietly(&no_changelog, Some("0.2.0")).unwrap_err();
        assert!(matches!(err, ReleaseError::Project(_)), "{err}");
    }
}
