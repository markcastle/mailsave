//! `mailsave`: MailSave from the command line.
//!
//! A thin front end (spec section 6.2). It turns what was typed into a call
//! on the library that does the work and turns the answer into sentences,
//! or into one JSON object with `--json`. It holds no logic of its own, so
//! the command line and the desktop app cannot disagree.
//!
//! Today it has `mailsave accounts ...` and `mailsave folders` (milestone
//! M1: accounts and inventory), `mailsave backup`, `verify`, `jobs`,
//! `report` and `archives` (milestone M2: backup), and `mailsave update`.
//! Restore and migration arrive with the engine (milestones M3 and M4).
//! Each command is
//! a variant of [`cli::Command`] and a function in a module like
//! [`accounts`], dispatched in [`run`], and reports through
//! [`output::Output`] so that `--json` and the exit codes ([`exit::Exit`])
//! behave the same everywhere.
//!
//! | Module | Job |
//! |---|---|
//! | [`cli`] | The commands and options as typed. |
//! | [`accounts`], [`folders`], [`backup`], [`jobs`], [`update`] | One function per command. |
//! | [`app`] | Opens the shared application database and wires the engine's services. |
//! | [`terminal`] | The keyboard and standard input, the only two ways a password gets in. |
//! | [`render`], [`show`] | The engine's reports laid out as text. |
//! | [`output`], [`exit`] | Sentences or one JSON object, and the exit codes. |
//!
//! Secrets are never read from arguments or environment variables (spec
//! CLI-1): a password is typed at the keyboard without being shown, read
//! from standard input with `--password-stdin`, or taken from the system
//! credential store.
//!
//! The async runtime is started here, in [`app::Storage::with_connections`],
//! and nowhere in the engine.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod accounts;
mod app;
mod backup;
mod cli;
mod direct;
mod exit;
mod folders;
mod jobs;
mod output;
mod render;
mod restore;
mod show;
mod terminal;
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
    /// Where saved passwords are kept: the operating system's credential
    /// store.
    pub credentials: &'a dyn mailsave_core::credentials::CredentialStore,
    /// The keyboard and standard input.
    pub terminal: &'a dyn terminal::Terminal,
    /// The value of the `MAILSAVE_DATA_DIR` environment variable, if set.
    pub data_dir_from_environment: Option<OsString>,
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
    let (name, command) = match typed.command {
        cli::Command::Update(args) => {
            return update::run(world.updates, VERSION, world.platform, args.check, &mut output);
        }
        // These two read an archive folder and need nothing else.
        cli::Command::Verify(args) => {
            let reply = jobs::verify(&args, &mut output);
            return output.reply("verify", reply);
        }
        cli::Command::Archives(cli::ArchivesCommand::Show(args)) => {
            return output.reply("archives show", jobs::archive(&args.archive));
        }
        cli::Command::Accounts(command) => (accounts_name(&command), Stored::Accounts(command)),
        cli::Command::Folders(args) => ("folders", Stored::Folders(args)),
        cli::Command::Backup(args) => ("backup", Stored::Backup(args)),
        cli::Command::Restore(args) => ("restore", Stored::Restore(args)),
        cli::Command::Migrate(args) => ("migrate", Stored::Migrate(args)),
        cli::Command::Jobs(command) => (jobs_name(&command), Stored::Jobs(command)),
        cli::Command::Report(args) => ("report", Stored::Report(args)),
        cli::Command::Archives(cli::ArchivesCommand::List) => ("archives list", Stored::Archives),
    };
    // Every other command works on the saved accounts and jobs.
    let storage = match app::Storage::open(world, typed.data_dir.as_deref()) {
        Ok(storage) => storage,
        Err(message) => return output.reply(name, output::Reply::failed(capitalised(&message))),
    };
    use cli::AccountsCommand as A;
    use cli::JobsCommand as J;
    use mailsave_core::jobs::RequestedAction;
    let reply = match command {
        Stored::Accounts(A::Add(args)) => accounts::add(world, &storage, &args),
        Stored::Accounts(A::List) => accounts::list(world, &storage),
        Stored::Accounts(A::Test(args)) => accounts::test(world, &storage, &args, &mut output),
        Stored::Accounts(A::Edit(args)) => accounts::edit(world, &storage, &args),
        Stored::Accounts(A::Remove(args)) => accounts::remove(world, &storage, &args.account),
        Stored::Accounts(A::Pin(args)) => accounts::pin(world, &storage, &args, &mut output),
        Stored::Accounts(A::Diagnose(args)) => accounts::diagnose(world, &storage, &args.account, &mut output),
        Stored::Folders(args) => folders::run(world, &storage, &args),
        Stored::Backup(args) => backup::run(world, &storage, &args, &mut output),
        Stored::Restore(args) => restore::run(world, &storage, &args, &mut output),
        Stored::Migrate(args) => restore::migrate(world, &storage, &args, &mut output),
        Stored::Jobs(J::List) => jobs::list(&storage),
        Stored::Jobs(J::Show(args)) => jobs::show_job(&storage, &args.job),
        Stored::Jobs(J::Pause(args)) => jobs::stop(&storage, &args.job, RequestedAction::Pause),
        Stored::Jobs(J::Cancel(args)) => jobs::stop(&storage, &args.job, RequestedAction::Cancel),
        Stored::Jobs(J::Resume(args)) => backup::resume(world, &storage, &args, &mut output),
        Stored::Report(args) => jobs::report(&storage, &args, &mut output),
        Stored::Archives => jobs::archives(&storage),
    };
    output.reply(name, reply)
}

/// The commands that need the application database.
enum Stored {
    Accounts(cli::AccountsCommand),
    Folders(cli::FoldersArgs),
    Backup(cli::BackupArgs),
    Restore(cli::RestoreArgs),
    Migrate(cli::MigrateArgs),
    Jobs(cli::JobsCommand),
    Report(cli::ReportArgs),
    Archives,
}

/// The command's name in `--json` output.
fn jobs_name(command: &cli::JobsCommand) -> &'static str {
    use cli::JobsCommand as J;
    match command {
        J::List => "jobs list",
        J::Show(_) => "jobs show",
        J::Pause(_) => "jobs pause",
        J::Resume(_) => "jobs resume",
        J::Cancel(_) => "jobs cancel",
    }
}

/// The command's name in `--json` output.
fn accounts_name(command: &cli::AccountsCommand) -> &'static str {
    use cli::AccountsCommand as A;
    match command {
        A::Add(_) => "accounts add",
        A::List => "accounts list",
        A::Test(_) => "accounts test",
        A::Edit(_) => "accounts edit",
        A::Remove(_) => "accounts remove",
        A::Pin(_) => "accounts pin",
        A::Diagnose(_) => "accounts diagnose",
    }
}

/// The engine's storage errors start in lower case; a line on its own
/// starts with a capital.
fn capitalised(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

/// The stack the commands run on, in bytes.
///
/// A backup, restore or migration is one large future, and a debug build
/// of one came within a few hundred kilobytes of the 1 MB a Windows main
/// thread gets. The work runs on a thread with room to spare instead, the
/// same on every platform.
const WORK_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> std::process::ExitCode {
    let work = std::thread::Builder::new()
        .name("mailsave".into())
        .stack_size(WORK_STACK_BYTES)
        .spawn(work);
    match work.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        // The thread could not be started, or it died. Its own message, if
        // it had one, is already on standard error.
        Ok(Err(_)) | Err(_) => {
            eprintln!("mailsave stopped unexpectedly. Nothing more was done.");
            std::process::ExitCode::from(exit::Exit::Failed.code())
        }
    }
}

/// Runs the command line and gives the exit code.
fn work() -> std::process::ExitCode {
    let live = update::Live::new();
    let world = World {
        updates: &live,
        platform: mailsave_update::Platform::current(),
        credentials: &mailsave_core::credentials::OsCredentialStore::new(),
        terminal: &terminal::RealTerminal,
        data_dir_from_environment: std::env::var_os(mailsave_core::persistence::DATA_DIR_ENV),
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
mod account_tests;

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
            credentials: &mailsave_core::credentials::SessionCredentialStore::new(),
            terminal: &terminal::testing::Scripted::default(),
            data_dir_from_environment: None,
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
