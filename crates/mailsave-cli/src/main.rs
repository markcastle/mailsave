//! `mailsave`: MailSave from the command line.
//!
//! A thin front end (spec section 6.2). It turns what was typed into a call
//! on the library that does the work and turns the answer into sentences,
//! or into one JSON object with `--json`. It holds no logic of its own, so
//! the command line and the desktop app cannot disagree.
//!
//! For now it has one command, `mailsave update`; the backup, restore and
//! migration commands arrive with the core (milestones M1 to M4). Each new
//! command is a variant of [`cli::Command`] and a module like [`update`],
//! dispatched in [`run`], and reports through [`output::Output`] so that
//! `--json` and the exit codes ([`exit::Exit`]) behave the same everywhere.
//!
//! Secrets are never read from arguments or environment variables (spec
//! CLI-1); the commands that need one will ask at the keyboard, read it
//! from standard input, or use the system keyring.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod cli;
mod exit;
mod output;
mod update;

use clap::Parser;
use exit::Exit;
use output::Output;
use std::ffi::OsString;
use std::io::Write;

/// This program's version, as `mailsave --version` prints it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the commands need from the world outside this program, so a test
/// can be the world instead.
pub struct World<'a> {
    /// Does the updating for `mailsave update`.
    pub updates: &'a dyn update::Updates,
    /// The computer this runs on, or `None` for one MailSave has no build for.
    pub platform: Option<mailsave_update::Platform>,
}

/// Runs one command line (`args` includes the program name) and returns
/// how it ended.
pub fn run(args: Vec<OsString>, world: &World<'_>, out: &mut dyn Write, err: &mut dyn Write) -> Exit {
    let typed = match cli::Cli::try_parse_from(args) {
        Ok(typed) => typed,
        Err(e) => {
            // Help and the version were asked for; anything else is a
            // mistake, explained by clap on standard error.
            let asked = matches!(
                e.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            );
            let stream: &mut dyn Write = if asked { out } else { err };
            let _ = write!(stream, "{}", e.render());
            return if asked { Exit::Success } else { Exit::Failed };
        }
    };
    let mut output = Output::new(out, err, typed.json);
    match typed.command {
        cli::Command::Update(args) => update::run(world.updates, VERSION, world.platform, args.check, &mut output),
    }
}

fn main() -> std::process::ExitCode {
    let live = update::Live::new();
    let world = World {
        updates: &live,
        platform: mailsave_update::Platform::current(),
    };
    let exit = run(
        std::env::args_os().collect(),
        &world,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    );
    std::process::ExitCode::from(exit.code())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailsave_update::{Check, Platform, Release, UpdateError};

    struct NothingNewer;

    impl update::Updates for NothingNewer {
        fn check(&self, current: &str) -> Result<Check, UpdateError> {
            Ok(Check::UpToDate { latest: current.into() })
        }
        fn download(&self, _: &Release, _: Platform) -> Result<Vec<u8>, UpdateError> {
            unreachable!("nothing newer to download")
        }
        fn swap_in(&self, _: &[u8]) -> Result<(), UpdateError> {
            unreachable!("nothing newer to install")
        }
    }

    fn mailsave(args: &[&str]) -> (Exit, String, String) {
        let world = World {
            updates: &NothingNewer,
            platform: Some(Platform::LinuxX64),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = std::iter::once("mailsave")
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect();
        let exit = run(args, &world, &mut out, &mut err);
        (exit, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn the_version_is_exactly_what_the_release_workflow_checks_for() {
        let (exit, out, err) = mailsave(&["--version"]);
        assert_eq!(exit, Exit::Success);
        assert_eq!(out, format!("mailsave {VERSION}\n"));
        assert!(err.is_empty());
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn help_is_on_standard_output_and_mistakes_are_on_standard_error() {
        let (exit, out, _) = mailsave(&["--help"]);
        assert_eq!(exit, Exit::Success);
        assert!(out.contains("update"), "{out}");
        assert!(out.contains("--json"), "{out}");

        for wrong in [&["frobnicate"][..], &["update", "--nonsense"], &[]] {
            let (exit, out, err) = mailsave(wrong);
            assert_eq!(exit, Exit::Failed, "{wrong:?}");
            assert!(out.is_empty(), "{wrong:?}");
            assert!(!err.is_empty(), "{wrong:?}");
        }
    }

    #[test]
    fn update_runs_and_json_can_come_before_or_after_it() {
        let (exit, out, _) = mailsave(&["update"]);
        assert_eq!(exit, Exit::Success);
        assert_eq!(
            out,
            format!("MailSave {VERSION} is up to date (the latest release is {VERSION}).\n")
        );
        for args in [&["--json", "update"][..], &["update", "--json", "--check"]] {
            let (exit, out, _) = mailsave(args);
            assert_eq!(exit, Exit::Success);
            let value: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(value["command"], "update", "{args:?}");
        }
    }
}
