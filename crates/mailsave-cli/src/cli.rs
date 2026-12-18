//! The command line as typed: commands, flags and their help text.
//!
//! Only the shape lives here. What a command does is in its own module.

use clap::{Args, Parser, Subcommand};

/// MailSave backs up, restores and migrates IMAP mailboxes.
#[derive(Debug, Parser)]
#[command(
    name = "mailsave",
    version,
    about = "Back up, restore and migrate IMAP mailboxes.",
    long_about = None,
    arg_required_else_help = true,
)]
pub struct Cli {
    /// Print one JSON object instead of sentences, for scripts.
    #[arg(long, global = true)]
    pub json: bool,

    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// The commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Replace this program with the newest release, after checking its
    /// checksum and signature. Checks only when you run it.
    Update(UpdateArgs),
}

/// Options for `mailsave update`.
#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Only say whether a newer release exists; change nothing.
    #[arg(long)]
    pub check: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }
}
