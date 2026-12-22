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
    /// Back up an account into an archive. Only what the archive does not
    /// hold yet is fetched, so running it again is quick. The mail server
    /// is only read: nothing on it is changed, deleted or marked as read.
    Backup(BackupArgs),
    /// Put the mail of an archive into an account. The archive is only
    /// read, and the account it was made from is not contacted. At the
    /// destination nothing is deleted or changed: messages that are
    /// already there are found by their content and not added again.
    Restore(RestoreArgs),
    /// Move a mailbox to another account by way of an archive: back up
    /// the source, check the archive, restore it into the destination.
    /// The archive is kept. Running it again copies only what is new.
    Migrate(MigrateArgs),
    /// Check an archive: read every stored message and compare it with the
    /// hash it is stored under. Changes nothing.
    Verify(VerifyArgs),
    /// List, show, pause, resume and cancel jobs.
    #[command(subcommand)]
    Jobs(JobsCommand),
    /// Show the report of a job.
    Report(ReportArgs),
    /// List the archives MailSave has written, or show what one holds.
    #[command(subcommand)]
    Archives(ArchivesCommand),
    /// Replace this program with the newest release, after checking its
    /// checksum and signature. Checks only when you run it.
    Update(UpdateArgs),
}

/// Options for `mailsave backup`.
#[derive(Debug, Args)]
pub struct BackupArgs {
    /// The account, and how its password is given.
    #[command(flatten)]
    pub connect: ConnectArgs,

    /// The archive folder to back up into. An existing archive is added
    /// to; a new one must have a name ending in .mailarc. An archive is
    /// not encrypted: keep it on a disk you trust.
    #[arg(long, value_name = "FOLDER")]
    pub archive: PathBuf,

    /// Back up only this mail folder (may be given several times). Left
    /// out: every folder, including Trash and Junk.
    #[arg(long = "folder", value_name = "NAME")]
    pub folders: Vec<String>,

    /// Show what a backup would do and stop: the folders, how many messages
    /// and roughly how many bytes. Reads the account, writes nothing.
    #[arg(long)]
    pub dry_run: bool,

    /// The largest message to fetch, for example 64M or 200M (default 64M).
    /// A larger message is reported as failed with its size, never cut
    /// short. MailSave holds about twice this much in memory while it
    /// fetches a message of this size.
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    pub max_message_size: Option<u64>,
}

/// What a restore takes along and where it puts it. Shared by `restore`
/// and `migrate`.
#[derive(Debug, Args)]
pub struct RestoreChoices {
    /// Restore only this archived folder (may be given several times).
    /// Left out: every folder except Trash and Junk.
    #[arg(long = "folder", value_name = "NAME")]
    pub folders: Vec<String>,

    /// Send an archived folder to a destination folder of another name:
    /// "Old name=New name" (may be given several times). A rule for a
    /// folder also moves the folders inside it.
    #[arg(long = "map", value_name = "FOLDER=FOLDER")]
    pub map: Vec<String>,

    /// Put everything under this new top-level folder, for example
    /// "Restored Mail", instead of into the folders of the same name.
    #[arg(long, value_name = "NAME")]
    pub root: Option<String>,

    /// Do not send Sent, Drafts, Trash, Junk and Archive to the
    /// destination's own folders for those roles; use the same names.
    #[arg(long)]
    pub no_role_mapping: bool,

    /// Also restore the Trash folder.
    #[arg(long)]
    pub include_trash: bool,

    /// Also restore the Junk folder.
    #[arg(long)]
    pub include_junk: bool,

    /// Also restore messages that were marked as deleted when they were
    /// backed up. They arrive without that mark.
    #[arg(long)]
    pub include_deleted: bool,

    /// Restore only messages that were still on the source at the last
    /// backup. Left out: everything the archive preserved.
    #[arg(long)]
    pub only_present: bool,

    /// On a rerun, make the read, answered, flagged and draft state and
    /// the labels of messages MailSave added follow the archive. Messages
    /// that were already at the destination, and messages whose flags
    /// somebody changed there, are left alone. `migrate` does this unless
    /// told not to; `restore` only when asked.
    #[arg(long, conflicts_with = "no_flag_sync")]
    pub sync_flags: bool,

    /// Never change a flag at the destination, not even on messages
    /// MailSave added.
    #[arg(long)]
    pub no_flag_sync: bool,

    /// Show what would happen and stop: where each folder goes, how many
    /// messages, what needs a decision. Nothing is created or added.
    #[arg(long)]
    pub dry_run: bool,

    /// The largest message to handle, for example 64M or 200M (default
    /// 64M). A larger message is reported as failed, never cut short.
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    pub max_message_size: Option<u64>,
}

/// Options for `mailsave restore`.
#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// The archive folder to restore from.
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,

    /// The account to restore into: its name or ID.
    #[arg(long = "to", value_name = "ACCOUNT")]
    pub to: String,

    /// Which account of the archive to restore, for an archive that holds
    /// more than one: its name or user name.
    #[arg(long = "account", value_name = "NAME")]
    pub archived_account: Option<String>,

    /// Read the destination's password from the first line of standard
    /// input instead of the system credential store or the keyboard.
    #[arg(long)]
    pub password_stdin: bool,

    /// What to restore and where to.
    #[command(flatten)]
    pub choices: RestoreChoices,
}

/// Options for `mailsave migrate`.
#[derive(Debug, Args)]
pub struct MigrateArgs {
    /// The account to copy from: its name or ID. It is only read.
    #[arg(value_name = "SOURCE")]
    pub source: String,

    /// The account to copy to: its name or ID.
    #[arg(value_name = "DESTINATION")]
    pub destination: String,

    /// The archive folder the migration goes through. A new one must have
    /// a name ending in .mailarc; an existing one is added to. It is kept
    /// afterwards: it is your backup of the source.
    #[arg(long, value_name = "FOLDER")]
    pub archive: Option<PathBuf>,

    /// Copy directly, without keeping an archive: the mail passes through
    /// a small temporary store on this computer and is removed from it
    /// once it is safely at the destination. No backup results.
    #[arg(long)]
    pub direct: bool,

    /// With --direct: the most mail held on this computer at once, such
    /// as 500M or 4G. The default is 2G.
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    pub spool_size: Option<u64>,

    /// With --direct: forget what earlier direct migrations between these
    /// two accounts fetched, and look at everything again. Mail that is
    /// already at the destination is found by its content and not added
    /// twice. Use it to copy again a message that was deleted at the
    /// destination after it was migrated.
    #[arg(long)]
    pub start_over: bool,

    /// Read the passwords from standard input instead of the system
    /// credential store or the keyboard: the source's on the first line,
    /// the destination's on the second.
    #[arg(long)]
    pub password_stdin: bool,

    /// What to migrate and where to.
    #[command(flatten)]
    pub choices: RestoreChoices,
}

/// Parses a size such as `1048576`, `64M`, `200MB` or `1G` into bytes.
/// The units are powers of 1024.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let lower = text.trim().to_ascii_lowercase();
    let digits_end = lower.find(|c: char| !c.is_ascii_digit()).unwrap_or(lower.len());
    let (digits, unit) = lower.split_at(digits_end);
    let number: u64 = digits
        .parse()
        .map_err(|_| format!("\"{text}\" is not a size. Write a number of bytes, or a number with K, M or G"))?;
    let factor: u64 = match unit.trim() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        other => return Err(format!("\"{other}\" is not a unit MailSave knows. Use K, M or G")),
    };
    let bytes = number
        .checked_mul(factor)
        .ok_or_else(|| format!("\"{text}\" is too large"))?;
    if bytes == 0 {
        return Err("the size must be more than zero".to_owned());
    }
    Ok(bytes)
}

/// Options for `mailsave verify`.
#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// The archive folder.
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,

    /// First rebuild the archive's index from its journals, for an archive
    /// whose index.sqlite is lost or damaged. The old index is kept beside
    /// the new one, and no message file is touched.
    #[arg(long)]
    pub rebuild_index: bool,
}

/// `mailsave jobs ...`
#[derive(Debug, Subcommand)]
pub enum JobsCommand {
    /// Show every job with its state, newest first.
    List,
    /// Show one job: its state, plan and folders.
    Show(JobArg),
    /// Ask a running job to pause after the message it is working on. It
    /// can be continued later with `jobs resume`.
    Pause(JobArg),
    /// Continue a paused or interrupted backup. Only what the archive
    /// does not hold yet is fetched. (A restore that stopped is finished
    /// by running it again; it adds nothing twice.)
    Resume(ResumeArgs),
    /// Stop a job for good. Mail already archived stays in the archive.
    Cancel(JobArg),
}

/// A job, by its ID or the first characters of its ID.
#[derive(Debug, Args)]
pub struct JobArg {
    /// The job's ID, or enough of its start to tell it from the others.
    #[arg(value_name = "JOB")]
    pub job: String,
}

/// Options for `mailsave jobs resume`.
#[derive(Debug, Args)]
pub struct ResumeArgs {
    /// The job's ID, or enough of its start to tell it from the others.
    #[arg(value_name = "JOB")]
    pub job: String,

    /// Read the account's password from the first line of standard input
    /// instead of the credential store or the keyboard.
    #[arg(long)]
    pub password_stdin: bool,
}

/// The form of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReportFormat {
    /// The report as one JSON document.
    Json,
    /// The report as comma-separated rows: a summary, one row per folder,
    /// one per failed or vanished message.
    Csv,
}

/// Options for `mailsave report`.
#[derive(Debug, Args)]
pub struct ReportArgs {
    /// The job's ID, or enough of its start to tell it from the others.
    #[arg(value_name = "JOB")]
    pub job: String,

    /// Print the report as JSON or CSV instead of as text.
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub format: Option<ReportFormat>,
}

/// `mailsave archives ...`
#[derive(Debug, Subcommand)]
pub enum ArchivesCommand {
    /// The archives MailSave's backups on this computer have written to.
    List,
    /// What one archive holds: accounts, folders, sizes, the last run and
    /// whether it is complete. Works on any archive folder, also one
    /// copied from another computer.
    Show(ArchiveArg),
}

/// An archive folder.
#[derive(Debug, Args)]
pub struct ArchiveArg {
    /// The archive folder.
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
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
