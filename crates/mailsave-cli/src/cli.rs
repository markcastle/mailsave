//! The command line as typed: commands, flags and their help text.
//!
//! Only the shape lives here. What a command does is in its own module.
//!
//! No option takes a password or a token (spec CLI-1). The two options that
//! weaken a connection's security each need a second flag whose help text
//! says what is then exposed (spec SEC-5).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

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

    /// Keep MailSave's accounts and settings in this folder instead of the
    /// usual one. The MAILSAVE_DATA_DIR environment variable does the same;
    /// this option wins. The desktop app and this program share the usual
    /// folder.
    #[arg(long, global = true, value_name = "FOLDER")]
    pub data_dir: Option<PathBuf>,

    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// The commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Add, list, test and remove mail accounts.
    #[command(subcommand)]
    Accounts(AccountsCommand),
    /// List an account's folders, read-only.
    Folders(FoldersArgs),
    /// Replace this program with the newest release, after checking its
    /// checksum and signature. Checks only when you run it.
    Update(UpdateArgs),
}

/// `mailsave accounts ...`
#[derive(Debug, Subcommand)]
pub enum AccountsCommand {
    /// Save a new account. The password is asked for at the keyboard, or
    /// read from standard input with --password-stdin; it is kept in the
    /// system credential store, never in MailSave's own files.
    Add(AddArgs),
    /// Show the saved accounts with their security profile and last test.
    List,
    /// Test an account's connection step by step, read-only: find the
    /// server, connect, secure the connection, sign in, list folders.
    Test(ConnectArgs),
    /// Change an account's settings. Options you leave out stay as they are.
    Edit(EditArgs),
    /// Remove an account and its saved password. Archives, mail on servers
    /// and reports are not touched.
    Remove(AccountArg),
    /// Show the certificate the server presents and, after you agree, accept
    /// exactly that certificate for this account. For servers whose
    /// certificate is self-signed, expired, for another name or from a
    /// private authority.
    Pin(PinArgs),
    /// Find out what an old server supports by making one connection with
    /// the Legacy TLS settings. Sends no password and changes nothing; it
    /// only runs when you ask for it.
    Diagnose(AccountArg),
}

/// How a connection is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SecurityChoice {
    /// TLS 1.2 or 1.3 with a certificate this computer trusts. The default.
    Strict,
    /// Also allow TLS 1.0 and 1.1 and obsolete ciphers, for old servers.
    /// Needs --accept-legacy-tls-risk.
    LegacyTls,
    /// No encryption at all. Needs --accept-plaintext-risk.
    Plaintext,
}

/// When encryption starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ConnectionChoice {
    /// TLS from the first byte (usually port 993). The default.
    ImplicitTls,
    /// Start unencrypted, then upgrade with STARTTLS (usually port 143).
    /// The upgrade is required: without it the connection fails.
    Starttls,
}

/// How an account signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AuthChoice {
    /// A password or app password. The default.
    Password,
    /// Microsoft 365 sign-in. The account can be saved, but this version
    /// cannot sign in with it yet.
    Microsoft,
}

/// The options that choose a security profile.
#[derive(Debug, Args)]
pub struct SecurityArgs {
    /// The security profile.
    #[arg(long, value_enum, value_name = "PROFILE")]
    pub security: Option<SecurityChoice>,

    /// When encryption starts (not used with --security plaintext).
    #[arg(long, value_enum, value_name = "TYPE")]
    pub connection: Option<ConnectionChoice>,

    /// Required with --security legacy-tls. You accept that the connection
    /// uses old encryption (TLS 1.0 or 1.1) that is known to be breakable:
    /// someone on the network between you and the server may be able to
    /// read your password and your mail. Change the password afterwards.
    #[arg(long)]
    pub accept_legacy_tls_risk: bool,

    /// Required with --security plaintext. You accept that the connection
    /// is not encrypted: your password and all of your mail cross the
    /// network in a form anyone on the path can read. Change the password
    /// afterwards.
    #[arg(long)]
    pub accept_plaintext_risk: bool,
}

/// Options for `mailsave accounts add`.
#[derive(Debug, Args)]
pub struct AddArgs {
    /// The name the account is listed under.
    #[arg(long)]
    pub name: String,

    /// The mail server's host name or IP address.
    #[arg(long)]
    pub host: String,

    /// The port. Left out: 993 for implicit TLS, 143 for STARTTLS and
    /// plaintext.
    #[arg(long)]
    pub port: Option<u16>,

    /// The user name to sign in with.
    #[arg(long)]
    pub username: String,

    /// An email address shown next to the account. It is only a label.
    #[arg(long)]
    pub email: Option<String>,

    /// How the connection is secured.
    #[command(flatten)]
    pub security: SecurityArgs,

    /// How the account signs in.
    #[arg(long, value_enum, default_value = "password", value_name = "METHOD")]
    pub auth: AuthChoice,

    /// With --auth microsoft: the Entra tenant to sign in to.
    #[arg(long)]
    pub tenant_id: Option<String>,

    /// With --auth microsoft: the app registration's client ID.
    #[arg(long)]
    pub client_id: Option<String>,

    /// Read the password from the first line of standard input instead of
    /// asking at the keyboard.
    #[arg(long)]
    pub password_stdin: bool,

    /// Do not keep the password anywhere. MailSave then asks for it every
    /// time it connects to this account.
    #[arg(long, conflicts_with = "password_stdin")]
    pub do_not_save_password: bool,
}

/// Options for `mailsave accounts edit`.
#[derive(Debug, Args)]
pub struct EditArgs {
    /// The account's name or ID.
    pub account: String,

    /// A new name.
    #[arg(long)]
    pub name: Option<String>,

    /// A new host name or IP address.
    #[arg(long)]
    pub host: Option<String>,

    /// A new port. The port does not follow a change of connection type by
    /// itself: give it when it changes (993 or 143 are usual).
    #[arg(long)]
    pub port: Option<u16>,

    /// A new user name.
    #[arg(long)]
    pub username: Option<String>,

    /// A new security profile. Choosing strict forgets a pinned
    /// certificate; choosing legacy-tls keeps it.
    #[command(flatten)]
    pub security: SecurityArgs,
}

/// A command that takes only an account.
#[derive(Debug, Args)]
pub struct AccountArg {
    /// The account's name or ID.
    pub account: String,
}

/// Options for commands that sign in.
#[derive(Debug, Args)]
pub struct ConnectArgs {
    /// The account's name or ID.
    pub account: String,

    /// Read the password from the first line of standard input instead of
    /// the system credential store or the keyboard.
    #[arg(long)]
    pub password_stdin: bool,
}

/// Options for `mailsave folders`.
#[derive(Debug, Args)]
pub struct FoldersArgs {
    /// Which account, and where its password comes from.
    #[command(flatten)]
    pub connect: ConnectArgs,

    /// Also open every folder read-only and count its messages and their
    /// announced size. Ctrl-C stops after the folder being counted.
    #[arg(long)]
    pub inventory: bool,
}

/// Options for `mailsave accounts pin`.
#[derive(Debug, Args)]
pub struct PinArgs {
    /// The account's name or ID.
    pub account: String,

    /// Pin without asking at the keyboard. Needs --fingerprint, so that a
    /// script can only accept a certificate it already knows.
    #[arg(long, requires = "fingerprint")]
    pub yes: bool,

    /// The SHA-256 fingerprint you expect the certificate to have. Pinning
    /// is refused if the server presents a different one.
    #[arg(long, value_name = "SHA256")]
    pub fingerprint: Option<String>,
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

    #[test]
    fn no_option_can_carry_a_password() {
        // CLI-1: secrets never come from arguments. Walk every command and
        // check that no option's name suggests a secret value.
        fn check(command: &clap::Command) {
            for argument in command.get_arguments() {
                let name = argument.get_id().as_str();
                assert!(
                    !(name.contains("password") && argument.get_action().takes_values())
                        && !name.contains("token")
                        && !name.contains("secret"),
                    "{} {name} could carry a secret",
                    command.get_name()
                );
            }
            for sub in command.get_subcommands() {
                check(sub);
            }
        }
        check(&Cli::command());
    }

    #[test]
    fn the_weak_profile_flags_say_what_is_exposed() {
        let mut command = Cli::command();
        let help = command
            .find_subcommand_mut("accounts")
            .unwrap()
            .find_subcommand_mut("add")
            .unwrap()
            .render_long_help()
            .to_string();
        let collapsed = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(collapsed.contains("known to be breakable"), "{help}");
        assert!(collapsed.contains("read your password and your mail"), "{help}");
        assert!(collapsed.contains("is not encrypted"), "{help}");
        assert!(
            collapsed.contains("your password and all of your mail cross the network"),
            "{help}"
        );
    }
}
