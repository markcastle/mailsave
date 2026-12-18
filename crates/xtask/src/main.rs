//! `cargo xtask`: MailSave's own project tooling.
//!
//! ```text
//! cargo xtask release                     cut a release; the changelog decides the number
//! cargo xtask release 0.3.0               or you do
//! cargo xtask version                     print the version in Cargo.toml
//! cargo xtask changelog section 0.2.0     print that version's notes
//! cargo xtask changelog next 0.2.0        print what should follow 0.2.0
//! cargo xtask changelog release 0.3.0     turn Unreleased into 0.3.0, dated today
//! cargo xtask changelog note "text"       add a line under Unreleased's Changed
//! cargo xtask latest-json 0.3.0 <folder>  write the desktop updater's feed from the .sig files there
//! cargo xtask licences                    write the list of open source licences the app shows
//! cargo xtask licences --check            fail if that list is out of date
//! ```
//!
//! It is Rust rather than a shell script so that it runs the same on
//! Windows, macOS and Linux with nothing extra installed, and so the rule
//! that picks a version number is covered by `cargo test` like everything
//! else. The Release workflow on GitHub runs these same commands, so the
//! button and the terminal cannot drift apart. `docs/developing.md` says
//! when to use each.
//!
//! The pieces:
//!
//! - [`version`]: what a release number is;
//! - [`changelog`]: reading and stamping `CHANGELOG.md`, and the numbering rule;
//! - [`manifest`]: the version in `Cargo.toml`, `package.json` and `tauri.conf.json`;
//! - [`release`]: cutting a release with git;
//! - [`updater_feed`]: the desktop updater's `latest.json`;
//! - [`licences`]: the list of open source licences;
//! - [`project`]: the files and programs all of the above touch, behind traits;
//! - [`date`]: dates in UTC without a date library.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod changelog;
mod date;
mod licences;
mod manifest;
mod project;
mod release;
mod updater_feed;
mod version;

use project::{Disk, Files, ProjectError, Tools};
use std::collections::BTreeMap;
use std::io::Write;
use version::{NotAVersion, Version};

const USAGE: &str = "Usage:
  cargo xtask release [<major.minor.patch>]
  cargo xtask version
  cargo xtask changelog section <version>
  cargo xtask changelog next <current version>
  cargo xtask changelog release <version>
  cargo xtask changelog note \"what changed\"
  cargo xtask latest-json <version> <folder with the .sig files>
  cargo xtask licences [--check]";

/// Why a command did not do what was asked. Every variant's message is a
/// sentence for the person who typed the command.
#[derive(Debug, thiserror::Error)]
enum XtaskError {
    /// The command was not understood.
    #[error("{USAGE}")]
    Usage,
    #[error(transparent)]
    Version(#[from] NotAVersion),
    #[error(transparent)]
    Changelog(#[from] changelog::ChangelogError),
    #[error(transparent)]
    Manifest(#[from] manifest::ManifestError),
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Release(#[from] release::ReleaseError),
    #[error(transparent)]
    Licences(#[from] licences::LicenceError),
    #[error(transparent)]
    Feed(#[from] updater_feed::FeedError),
    /// The kept list of licences does not match the lock files.
    #[error(
        "{} is out of date with Cargo.lock or package-lock.json. Run `cargo xtask licences` and commit it.",
        licences::DATA
    )]
    LicencesOutOfDate,
}

/// What `run` needs from the world: the project's files and its programs.
trait Project: Files + Tools {}
impl<T: Files + Tools> Project for T {}

/// Runs one command. Results for scripts go to `out`; words for people go
/// to `err`, so `version=$(cargo xtask changelog next 0.2.0)` captures only
/// the number. `now` is seconds since 1970, for dating.
fn run(
    args: &[&str],
    project: &dyn Project,
    now: i64,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), XtaskError> {
    let changelog_text = || project.require(release::CHANGELOG);
    // Lines for people and scripts are best effort: a closed pipe is not a
    // reason to fail a command whose work is done.
    let mut print = |line: &str| {
        let _ = writeln!(out, "{line}");
    };
    match args {
        ["version"] => print(&manifest::cargo_version(&project.require(release::MANIFEST)?)?.to_string()),
        ["changelog", "section", version] => {
            let version: Version = version.parse()?;
            print(&changelog::section(&changelog_text()?, &version.to_string())?);
        }
        ["changelog", "next", current] => {
            let next = changelog::next_version(&changelog_text()?, current.parse()?)?;
            let _ = writeln!(err, "After {current} comes {}: {}.", next.version, next.why);
            print(&next.version.to_string());
        }
        ["changelog", "release", version] => {
            let version: Version = version.parse()?;
            let today = date::date(now);
            project.write(
                release::CHANGELOG,
                &changelog::release(&changelog_text()?, version, &today)?,
            )?;
            let _ = writeln!(err, "CHANGELOG.md: Unreleased is now {version} ({today}).");
        }
        ["changelog", "note", line] if !line.trim().is_empty() => {
            project.write(release::CHANGELOG, &changelog::note(&changelog_text()?, line.trim())?)?;
            let _ = writeln!(err, "CHANGELOG.md: noted under Unreleased.");
        }
        ["release"] => {
            release::cut(project, project, None, &date::date(now), err)?;
        }
        ["release", version] => {
            release::cut(project, project, Some(version.parse()?), &date::date(now), err)?;
        }
        ["latest-json", version, folder] => {
            let version: Version = version.parse()?;
            let mut signatures = BTreeMap::new();
            for bundle in updater_feed::BUNDLES {
                if let Some(text) = project.read(&format!("{folder}/{}.sig", bundle.asset))? {
                    signatures.insert(bundle.asset.to_string(), text);
                }
            }
            let notes = changelog::section(&changelog_text()?, &version.to_string())?;
            let feed = updater_feed::render(version, &notes, &date::timestamp(now), &signatures)?;
            let path = format!("{folder}/{}", updater_feed::FILE);
            project.write(&path, &feed)?;
            let _ = writeln!(err, "{path}: the desktop updater's feed for {version}.");
        }
        ["licences"] => {
            project.write(licences::DATA, &licences::generate(project, project)?)?;
            let _ = writeln!(
                err,
                "{}: the open source licences, as the build uses them now.",
                licences::DATA
            );
        }
        ["licences", "--check"] => {
            if !licences::is_up_to_date(project, project)? {
                return Err(XtaskError::LicencesOutOfDate);
            }
            let _ = writeln!(err, "{} is up to date.", licences::DATA);
        }
        _ => return Err(XtaskError::Usage),
    }
    Ok(())
}

/// The repository `cargo xtask` was typed in: the nearest folder at or
/// above `here` that holds this tool's own crate.
///
/// Worked out from where the command runs, never from where xtask was
/// compiled: cargo reuses a build across copies of the repository (a
/// scratch clone sharing a target folder), and a path baked in at compile
/// time would then point a release at the wrong repository.
fn project_root(here: &std::path::Path) -> Option<std::path::PathBuf> {
    here.ancestors()
        .find(|dir| dir.join("Cargo.toml").is_file() && dir.join("crates/xtask/Cargo.toml").is_file())
        .map(std::path::Path::to_path_buf)
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let here = std::env::current_dir().unwrap_or_default();
    let Some(root) = project_root(&here) else {
        let _ = writeln!(err, "Run cargo xtask from inside the MailSave repository.");
        return std::process::ExitCode::FAILURE;
    };
    match run(&args, &Disk::new(root), date::now(), &mut out, &mut err) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(err, "{e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// A real git repository in a temporary folder, shaped like MailSave.
    fn repo(unreleased: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |path: &str, text: &str| std::fs::write(root.join(path), text).unwrap();
        write(
            "Cargo.toml",
            "[workspace]\nmembers = [\".\"]\n\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[package]\nname = \"demo\"\nversion.workspace = true\nedition.workspace = true\n",
        );
        std::fs::create_dir(root.join("src")).unwrap();
        write("src/lib.rs", "");
        write(
            "CHANGELOG.md",
            &format!("# Changelog\n\n## [Unreleased]\n\n{unreleased}\n"),
        );
        write(
            "package.json",
            "{\n  \"name\": \"demo\",\n  \"version\": \"0.1.0\"\n}\n",
        );
        write(".gitignore", "target\n");
        let disk = Disk::new(root);
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.invalid"],
            &["config", "commit.gpgsign", "false"],
            &["config", "tag.gpgsign", "false"],
        ] {
            disk.git(args).unwrap();
        }
        // The lock file is part of a real repository and of the release commit.
        assert!(
            Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
                .args(["generate-lockfile", "--quiet", "--offline"])
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
        disk.git(&["add", "-A"]).unwrap();
        disk.git(&["commit", "-qm", "Start"]).unwrap();
        dir
    }

    /// Runs a command, returning what it printed for scripts and for people.
    fn xtask(args: &[&str], project: &dyn Project) -> Result<(String, String), XtaskError> {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        // 2026-12-18 16:05:09 UTC.
        run(args, project, 1_797_609_909, &mut out, &mut err)?;
        Ok((String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap()))
    }

    #[test]
    fn a_real_release_is_one_tidy_commit_and_a_tag() {
        let dir = repo("### Added\n\n- The first thing.");
        let disk = Disk::new(dir.path());
        let (_, said) = xtask(&["release"], &disk).unwrap();
        assert!(said.contains("Releasing 0.1.0"), "{said}");

        assert_eq!(disk.git(&["tag", "-l"]).unwrap().trim(), "v0.1.0");
        assert_eq!(
            disk.git(&["log", "-1", "--format=%s"]).unwrap().trim(),
            "Release v0.1.0"
        );
        assert_eq!(
            disk.git(&["tag", "-l", "-n1", "v0.1.0"])
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>(),
            ["v0.1.0", "MailSave", "v0.1.0"]
        );
        assert!(disk.git(&["status", "--porcelain"]).unwrap().trim().is_empty());
        let changed = disk.git(&["show", "--stat", "--format=", "HEAD"]).unwrap();
        assert!(changed.contains("CHANGELOG.md"), "{changed}");

        // A chosen version is set everywhere, the lock file included.
        std::fs::write(dir.path().join("src/lib.rs"), "// fixed\n").unwrap();
        xtask(&["changelog", "note", "Tidied."], &disk).unwrap();
        disk.git(&["commit", "-qam", "Tidy"]).unwrap();
        xtask(&["release", "0.4.0"], &disk).unwrap();
        let (version, _) = xtask(&["version"], &disk).unwrap();
        assert_eq!(version, "0.4.0\n");
        let lock = std::fs::read_to_string(dir.path().join("Cargo.lock")).unwrap();
        assert!(lock.contains("name = \"demo\"\nversion = \"0.4.0\""), "{lock}");
        let package = std::fs::read_to_string(dir.path().join("package.json")).unwrap();
        assert!(package.contains("\"version\": \"0.4.0\""), "{package}");
        let changed = disk.git(&["show", "--stat", "--format=", "HEAD"]).unwrap();
        for file in ["CHANGELOG.md", "Cargo.toml", "Cargo.lock", "package.json"] {
            assert!(changed.contains(file), "{changed}");
        }

        // Nothing new to say, so nothing to release.
        let err = xtask(&["release"], &disk).unwrap_err().to_string();
        assert!(err.contains("nothing to release"), "{err}");
        assert!(xtask(&["release", "next"], &disk).is_err());
        assert_eq!(disk.git(&["tag", "-l"]).unwrap(), "v0.1.0\nv0.4.0\n");
    }

    #[test]
    fn the_project_is_found_from_where_the_command_runs() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("crates/xtask/src");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(project_root(&deep), None, "no Cargo.toml at the top yet");
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        std::fs::write(dir.path().join("crates/xtask/Cargo.toml"), "").unwrap();
        assert_eq!(project_root(&deep).as_deref(), Some(dir.path()));
        assert_eq!(project_root(dir.path()).as_deref(), Some(dir.path()));
    }

    #[test]
    fn the_small_commands_work_and_mistakes_show_the_usage() {
        let dir = repo("### Fixed\n\n- A thing.");
        let disk = Disk::new(dir.path());
        assert_eq!(xtask(&["version"], &disk).unwrap().0, "0.1.0\n");
        let (next, why) = xtask(&["changelog", "next", "0.1.0"], &disk).unwrap();
        assert_eq!(next, "0.1.1\n");
        assert_eq!(
            why,
            "After 0.1.0 comes 0.1.1: a patch, because the changelog lists only changes and fixes.\n"
        );
        let (_, said) = xtask(&["changelog", "release", "0.1.1"], &disk).unwrap();
        assert_eq!(said, "CHANGELOG.md: Unreleased is now 0.1.1 (2026-12-18).\n");
        assert_eq!(
            xtask(&["changelog", "section", "0.1.1"], &disk).unwrap().0,
            "### Fixed\n\n- A thing.\n"
        );
        let (_, said) = xtask(&["changelog", "note", "  Noted.  "], &disk).unwrap();
        assert_eq!(said, "CHANGELOG.md: noted under Unreleased.\n");
        let log = std::fs::read_to_string(dir.path().join("CHANGELOG.md")).unwrap();
        assert!(log.contains("## [0.1.1] - 2026-12-18"), "{log}");
        assert!(log.contains("### Changed\n\n- Noted.\n"), "{log}");

        for bad in [
            &["changelog", "section", "latest"][..],
            &["changelog", "next", "one"],
            &["changelog", "note", " "],
            &["latest-json", "x", "y"],
            &["publish"],
            &[],
        ] {
            assert!(xtask(bad, &disk).is_err(), "{bad:?}");
        }
        assert!(
            xtask(&["frobnicate"], &disk)
                .unwrap_err()
                .to_string()
                .starts_with("Usage:")
        );
        assert!(xtask(&["version"], &Disk::new("/definitely/not/here")).is_err());
    }

    #[test]
    fn the_updater_feed_is_written_from_the_signatures_beside_it() {
        let dir = repo("### Added\n\n- Everything.");
        let disk = Disk::new(dir.path());
        xtask(&["changelog", "release", "0.1.0"], &disk).unwrap();
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        for (i, bundle) in updater_feed::BUNDLES.iter().enumerate() {
            std::fs::write(
                dir.path().join("assets").join(format!("{}.sig", bundle.asset)),
                format!("c2lnbmF0dXJl{i}\n"),
            )
            .unwrap();
        }
        let (_, said) = xtask(&["latest-json", "0.1.0", "assets"], &disk).unwrap();
        assert_eq!(said, "assets/latest.json: the desktop updater's feed for 0.1.0.\n");
        let feed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("assets/latest.json")).unwrap()).unwrap();
        assert_eq!(feed["notes"], "### Added\n\n- Everything.");
        assert_eq!(feed["pub_date"], "2026-12-18T16:05:09Z");
        assert_eq!(feed["platforms"]["linux-x86_64"]["signature"], "c2lnbmF0dXJl2");

        std::fs::remove_file(dir.path().join("assets/MailSave-windows-x64-setup.exe.sig")).unwrap();
        let err = xtask(&["latest-json", "0.1.0", "assets"], &disk)
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("There is no MailSave-windows-x64-setup.exe.sig"),
            "{err}"
        );
    }

    #[test]
    fn the_licence_list_is_written_and_checked() {
        let dir = repo("### Added\n\n- Everything.");
        let disk = Disk::new(dir.path());
        std::fs::write(dir.path().join("package-lock.json"), r#"{"packages": {}}"#).unwrap();
        // This little repository ships no mailsave-app, so the list cannot be made.
        let err = xtask(&["licences"], &disk).unwrap_err().to_string();
        assert!(err.contains("does not list all of mailsave-app, mailsave-cli"), "{err}");

        /// The same project, with a `cargo metadata` that lists both shipped packages.
        struct Shipped(Disk);
        impl Files for Shipped {
            fn read(&self, path: &str) -> Result<Option<String>, ProjectError> {
                self.0.read(path)
            }
            fn write(&self, path: &str, text: &str) -> Result<(), ProjectError> {
                self.0.write(path, text)
            }
        }
        impl Tools for Shipped {
            fn git(&self, args: &[&str]) -> Result<String, ProjectError> {
                self.0.git(args)
            }
            fn cargo(&self, _: &[&str]) -> Result<String, ProjectError> {
                Ok(serde_json::json!({
                    "packages": [{"id": "a", "name": "mailsave-app"}, {"id": "c", "name": "mailsave-cli"}],
                    "workspace_members": ["a", "c"],
                    "resolve": {"nodes": []}
                })
                .to_string())
            }
        }
        let shipped = Shipped(Disk::new(dir.path()));
        std::fs::create_dir_all(dir.path().join("ui/src")).unwrap();
        let err = xtask(&["licences", "--check"], &shipped).unwrap_err();
        assert!(matches!(err, XtaskError::LicencesOutOfDate));
        assert!(err.to_string().contains("Run `cargo xtask licences` and commit it"));
        let (_, said) = xtask(&["licences"], &shipped).unwrap();
        assert!(
            said.starts_with("ui/src/licences.json: the open source licences"),
            "{said}"
        );
        let (_, said) = xtask(&["licences", "--check"], &shipped).unwrap();
        assert_eq!(said, "ui/src/licences.json is up to date.\n");
    }
}
