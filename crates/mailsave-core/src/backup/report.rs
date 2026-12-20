//! The report of a backup job, as JSON and as CSV (J-5).
//!
//! A [`BackupReport`] is what a job leaves behind for the person: what was
//! found, stored, skipped and failed, folder by folder; which server
//! oddities were worked around; how the connection was secured; and the
//! commands that were sent, with the check that none of them could change
//! the source (A22).
//!
//! # What the report promises
//!
//! - **Every count is a real count.** Nothing in a report is an estimate.
//!   `stored` and `bytesStored` are taken from the archive's own record of
//!   the run where there is one (DB-3), not from what the engine believed.
//! - **Nothing is hidden.** A message that could not be fetched is in
//!   `failures` with a reason. The list is capped at
//!   [`MAX_LISTED_MESSAGES`] entries; `failuresNotListed` says how many
//!   more there were. A failed job still has a report, with `error` set.
//! - **Verification says what was checked.** `verification` names its level
//!   (`exact`: every byte re-read and hashed) and its scope (`this_run`:
//!   the messages this run stored). It never claims more (VF-5).
//! - **No secrets and no mail.** Folder names, UIDs, counts and server
//!   texts only. Never a password, never message content.
//!
//! The JSON form is versioned by `reportVersion`. Field names are
//! camelCase and enum-like fields are stable lower-case words.

use serde::{Deserialize, Serialize};

use super::plan::{AccountSnapshot, SecurityUsed};
use super::progress::MessageCounts;

/// The version of the report's JSON form.
pub const REPORT_VERSION: u32 = 1;

/// The most failed or vanished messages listed one by one in a report.
pub const MAX_LISTED_MESSAGES: usize = 500;

/// The advice a report carries after a transfer over a weak profile
/// (SEC-6).
pub const PASSWORD_ADVICE: &str = "This backup ran over a connection that does not protect the password well \
                                   (Legacy TLS or Plaintext). Change this account's password when you no longer \
                                   need the old server.";

/// The message counts of one folder or of the whole job. All real.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FolderCounts {
    /// Messages the server listed.
    pub discovered: u64,
    /// New messages stored by this run.
    pub stored: u64,
    /// Messages the archive already had.
    pub already_present: u64,
    /// Messages matched by content to an archived copy after the server
    /// renumbered the folder.
    pub rebound: u64,
    /// Archived messages whose flags were brought up to date.
    pub flags_updated: u64,
    /// Planned messages that were gone when asked for (`source_vanished`).
    pub vanished: u64,
    /// Messages that could not be fetched or stored.
    pub failed: u64,
    /// Messages left for the next run.
    pub skipped: u64,
    /// Bytes of the new messages stored.
    pub bytes_stored: u64,
}

impl FolderCounts {
    /// Adds another folder's counts to these.
    pub fn add(&mut self, other: &Self) {
        self.discovered += other.discovered;
        self.stored += other.stored;
        self.already_present += other.already_present;
        self.rebound += other.rebound;
        self.flags_updated += other.flags_updated;
        self.vanished += other.vanished;
        self.failed += other.failed;
        self.skipped += other.skipped;
        self.bytes_stored += other.bytes_stored;
    }

    /// The counts as a progress snapshot shows them.
    #[must_use]
    pub fn as_progress(&self) -> MessageCounts {
        MessageCounts {
            discovered: self.discovered,
            stored: self.stored,
            already_present: self.already_present,
            rebound: self.rebound,
            flags_updated: self.flags_updated,
            vanished: self.vanished,
            failed: self.failed,
            skipped: self.skipped,
        }
    }
}

/// One folder of the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(rename = "BackupFolderReport"))]
pub struct FolderReport {
    /// The folder's name for people.
    pub display_name: String,
    /// The folder's exact name on the server, as lowercase hex.
    pub wire_name_hex: String,
    /// `completed` (read in full), `failed`, `stopped` (the run was paused,
    /// cancelled or ended while in it), `skipped` (not read, see `error`)
    /// or `not_reached`.
    pub state: String,
    /// The source's UIDVALIDITY when the folder was read.
    pub epoch: Option<u32>,
    /// True if the server had renumbered the folder since the last backup,
    /// so every message was fetched again and matched by content.
    pub epoch_changed: bool,
    /// The folder's counts.
    pub counts: FolderCounts,
    /// Messages that arrived after the plan was made. They are part of
    /// `skipped` and belong to the next run.
    pub arrived_after_plan: u64,
    /// Archived messages of this folder that the server no longer has.
    /// Their bytes are kept (RR-3). Only known after a completed scan.
    pub archived_but_gone_from_server: Option<u64>,
    /// Whether the server left the read state alone when a message was
    /// fetched (LG-8): `passed`, `failed`, or `not_checked` when no unread
    /// message was fetched.
    pub read_state_check: String,
    /// Why the folder failed or was skipped.
    pub error: Option<String>,
}

/// One message that was not stored, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MessageNote {
    /// The folder's name for people.
    pub folder: String,
    /// The message's UID on the server.
    pub uid: u32,
    /// A stable identifier: `too_large`, `source_vanished`,
    /// `server_refused`, `unreadable`, `body_missing`, `identity_conflict`
    /// and so on.
    pub code: String,
    /// The reason in words.
    pub reason: String,
    /// The size the server announced, when it is known.
    pub announced_bytes: Option<u64>,
}

/// How often a server oddity of one kind was worked around.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct QuirkSeen {
    /// The kind, for example `size_mismatch`.
    pub kind: String,
    /// How often.
    pub count: u64,
}

/// One command name and how often it was sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommandSent {
    /// The command, for example `UID FETCH`. Never its arguments.
    pub command: String,
    /// How often.
    pub count: u64,
}

/// The commands the job sent to the source (A22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommandsUsed {
    /// Every command name with its count, over all connections of the job.
    pub sent: Vec<CommandSent>,
    /// True if every command was one that cannot change a mailbox.
    pub read_only: bool,
    /// The commands that broke the rule. Always empty unless MailSave has
    /// a bug, in which case the job is reported as failed.
    pub violations: Vec<String>,
}

impl From<&crate::connection::CommandReport> for CommandsUsed {
    fn from(report: &crate::connection::CommandReport) -> Self {
        Self {
            sent: report
                .sent
                .iter()
                .map(|entry| CommandSent {
                    command: entry.command.clone(),
                    count: entry.count,
                })
                .collect(),
            read_only: report.read_only,
            violations: report.violations.clone(),
        }
    }
}

/// What the link to the server had to do to keep the job going.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ConnectionStats {
    /// Connections opened, the first one included.
    pub connections: u64,
    /// Reads repeated after a lost connection.
    pub retries: u64,
    /// Times the server asked for less and the pace was lowered.
    pub throttled: u64,
    /// `NOOP`s sent to keep an idle session alive.
    pub keepalives: u64,
}

/// One stored message that did not pass verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VerificationProblem {
    /// The folder's name for people.
    pub folder: String,
    /// The message's hash, which names its file.
    pub object_hash: String,
    /// What is wrong.
    pub problem: String,
}

/// What was checked after the run (specification 4.2 step 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VerificationReport {
    /// `exact`: each message was read back from disk and its SHA-256
    /// compared with the hash it is stored under (V4).
    pub level: String,
    /// `this_run`: the messages this run stored. `mailsave verify` checks
    /// the whole archive.
    pub scope: String,
    /// Messages checked.
    pub messages_checked: u64,
    /// Of those, how many matched.
    pub messages_intact: u64,
    /// The ones that did not, up to [`MAX_LISTED_MESSAGES`].
    pub problems: Vec<VerificationProblem>,
    /// True if every folder in scope was read in full, as the archive
    /// itself recorded it.
    pub inventory_complete: bool,
}

/// Why the job stopped, when it did not complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReportError {
    /// The class of the failure (RL-7): `auth`, `certificate`,
    /// `tls_version`, `quota`, `permission`, `protocol`, `throttling`,
    /// `network` or `storage`.
    pub class: String,
    /// A stable identifier.
    pub code: String,
    /// What happened.
    pub message: String,
    /// What the person can do.
    pub remedy: String,
}

/// The report of a backup job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BackupReport {
    /// The version of this JSON form.
    pub report_version: u32,
    /// The job.
    pub job_id: String,
    /// How the run ended: `completed`, `completed_with_warnings`, `failed`,
    /// `paused`, `cancelled`, `needs_attention` or `interrupted`.
    pub outcome: String,
    /// The account, without secrets.
    pub account: AccountSnapshot,
    /// The archive directory.
    pub archive_path: String,
    /// The archive's own ID.
    pub archive_id: Option<String>,
    /// The archive's ID for this run, which is also its journal's name.
    pub archive_run_id: Option<String>,
    /// When the run started, UTC.
    pub started_at: String,
    /// When it ended, UTC.
    pub finished_at: String,
    /// How long it took.
    pub seconds_elapsed: u64,
    /// The security profile the account is set to (SEC-5).
    pub security_profile: String,
    /// The security the connection actually used, if one was made.
    pub security: Option<SecurityUsed>,
    /// True for Legacy TLS and Plaintext.
    pub weak_security: bool,
    /// Advice that follows from the run; after a weak profile, to change
    /// the password (SEC-6).
    pub recommendations: Vec<String>,
    /// The counts over all folders.
    pub totals: FolderCounts,
    /// Folder by folder, in plan order.
    pub folders: Vec<FolderReport>,
    /// Messages that could not be fetched or stored, with reasons.
    pub failures: Vec<MessageNote>,
    /// Failed messages beyond the ones listed.
    pub failures_not_listed: u64,
    /// Messages that were in the plan and gone when asked for.
    pub vanished: Vec<MessageNote>,
    /// Vanished messages beyond the ones listed.
    pub vanished_not_listed: u64,
    /// Server oddities that were worked around, by kind.
    pub quirks: Vec<QuirkSeen>,
    /// The commands sent, and the read-only check.
    pub commands: CommandsUsed,
    /// Reconnects, retries and throttling.
    pub connection: ConnectionStats,
    /// What was verified after the run. Absent when the run did not get
    /// that far.
    pub verification: Option<VerificationReport>,
    /// True if the archive's latest run for this account read every folder
    /// in full. Until then the archive is usable but incomplete.
    pub archive_complete: bool,
    /// Things the person should read.
    pub warnings: Vec<String>,
    /// Why the job stopped, when it did not complete.
    pub error: Option<ReportError>,
}

impl BackupReport {
    /// The report as JSON text.
    ///
    /// # Errors
    ///
    /// Only if serialisation fails, which plain data does not.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Reads a stored report.
    ///
    /// # Errors
    ///
    /// If the text is not a report of a version this build reads.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let report: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if report.report_version == REPORT_VERSION {
            Ok(report)
        } else {
            Err(format!(
                "it is in report form {} and this version reads form {REPORT_VERSION}",
                report.report_version
            ))
        }
    }

    /// The report as CSV: a header, one `summary` row, one `folder` row
    /// per folder, then one `failed` or `vanished` row per listed message.
    ///
    /// Fields follow RFC 4180 (quoted when they hold a comma, quote or line
    /// break). A text field that starts with `=`, `+`, `-` or `@` gets a
    /// leading apostrophe, so that a folder name chosen by someone else
    /// cannot run as a formula when the file is opened in a spreadsheet.
    #[must_use]
    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "record,folder,state,discovered,stored,already_present,rebound,flags_updated,vanished,failed,skipped,\
             bytes_stored,uid,code,detail\r\n",
        );
        let counts = |c: &FolderCounts| {
            [
                c.discovered,
                c.stored,
                c.already_present,
                c.rebound,
                c.flags_updated,
                c.vanished,
                c.failed,
                c.skipped,
                c.bytes_stored,
            ]
            .map(|n| n.to_string())
            .join(",")
        };
        let summary_detail = self.error.as_ref().map_or(String::new(), |error| error.message.clone());
        out.push_str(&format!(
            "summary,,{},{},,,{}\r\n",
            csv_text(&self.outcome),
            counts(&self.totals),
            csv_text(&summary_detail)
        ));
        for folder in &self.folders {
            out.push_str(&format!(
                "folder,{},{},{},,,{}\r\n",
                csv_text(&folder.display_name),
                csv_text(&folder.state),
                counts(&folder.counts),
                csv_text(folder.error.as_deref().unwrap_or_default())
            ));
        }
        for (record, notes) in [("failed", &self.failures), ("vanished", &self.vanished)] {
            for note in notes {
                out.push_str(&format!(
                    "{record},{},,,,,,,,,,,{},{},{}\r\n",
                    csv_text(&note.folder),
                    note.uid,
                    csv_text(&note.code),
                    csv_text(&note.reason)
                ));
            }
        }
        out
    }
}

/// One text field of a CSV row.
pub(crate) fn csv_text(text: &str) -> String {
    let guarded = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if guarded.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> BackupReport {
        let counts = FolderCounts {
            discovered: 5,
            stored: 3,
            already_present: 1,
            rebound: 0,
            flags_updated: 1,
            vanished: 0,
            failed: 1,
            skipped: 0,
            bytes_stored: 3000,
        };
        BackupReport {
            report_version: REPORT_VERSION,
            job_id: "job-1".into(),
            outcome: "completed_with_warnings".into(),
            account: AccountSnapshot {
                id: "a".into(),
                name: "Anna".into(),
                host: "mail.example.test".into(),
                port: 143,
                username: "anna".into(),
                security_profile: "plaintext".into(),
            },
            archive_path: "/tmp/a.mailarc".into(),
            archive_id: Some("arch".into()),
            archive_run_id: Some("run".into()),
            started_at: "2026-12-19T10:00:00Z".into(),
            finished_at: "2026-12-19T10:00:09Z".into(),
            seconds_elapsed: 9,
            security_profile: "plaintext".into(),
            security: None,
            weak_security: true,
            recommendations: vec![PASSWORD_ADVICE.into()],
            totals: counts,
            folders: vec![FolderReport {
                display_name: "=cmd|' /C calc'!A0, \"x\"".into(),
                wire_name_hex: "00".into(),
                state: "completed".into(),
                epoch: Some(7),
                epoch_changed: false,
                counts,
                arrived_after_plan: 0,
                archived_but_gone_from_server: Some(0),
                read_state_check: "passed".into(),
                error: None,
            }],
            failures: vec![MessageNote {
                folder: "INBOX".into(),
                uid: 9,
                code: "too_large".into(),
                reason: "It is 70000000 bytes and the limit is 1000.".into(),
                announced_bytes: Some(70_000_000),
            }],
            failures_not_listed: 0,
            vanished: vec![],
            vanished_not_listed: 0,
            quirks: vec![QuirkSeen {
                kind: "size_mismatch".into(),
                count: 2,
            }],
            commands: CommandsUsed {
                sent: vec![CommandSent {
                    command: "UID FETCH".into(),
                    count: 7,
                }],
                read_only: true,
                violations: vec![],
            },
            connection: ConnectionStats::default(),
            verification: None,
            archive_complete: true,
            warnings: vec![],
            error: None,
        }
    }

    #[test]
    fn a_report_round_trips_through_json_in_camel_case() {
        let report = sample();
        let json = report.to_json().unwrap();
        assert_eq!(BackupReport::from_json(&json).unwrap(), report);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["reportVersion"], 1);
        assert_eq!(value["totals"]["alreadyPresent"], 1);
        assert_eq!(value["folders"][0]["readStateCheck"], "passed");
        assert_eq!(value["commands"]["readOnly"], true);
        assert_eq!(value["weakSecurity"], true);
        assert!(value["recommendations"][0].as_str().unwrap().contains("password"));
        let newer = json.replace("\"reportVersion\":1", "\"reportVersion\":2");
        assert!(BackupReport::from_json(&newer).unwrap_err().contains("form 2"));
        assert!(BackupReport::from_json("{}").is_err());
    }

    #[test]
    fn csv_has_a_summary_folder_rows_and_message_rows_and_is_safe_to_open() {
        let csv = sample().to_csv();
        let lines: Vec<&str> = csv.split("\r\n").collect();
        assert_eq!(lines.len(), 5, "{csv}");
        assert!(lines[0].starts_with("record,folder,state,discovered,stored"));
        assert_eq!(lines[1], "summary,,completed_with_warnings,5,3,1,0,1,0,1,0,3000,,,");
        // The hostile folder name is quoted and cannot start a formula.
        assert_eq!(
            lines[2],
            "folder,\"'=cmd|' /C calc'!A0, \"\"x\"\"\",completed,5,3,1,0,1,0,1,0,3000,,,"
        );
        assert_eq!(
            lines[3],
            "failed,INBOX,,,,,,,,,,,9,too_large,It is 70000000 bytes and the limit is 1000."
        );
        assert_eq!(lines[4], "");
        // Every row has the same number of fields as the header.
        assert_eq!(lines[1].matches(',').count(), lines[0].matches(',').count());
        assert_eq!(lines[3].matches(',').count(), lines[0].matches(',').count());
    }

    #[test]
    fn csv_text_guards_formula_starts_and_quotes_what_needs_quoting() {
        assert_eq!(csv_text("plain"), "plain");
        assert_eq!(csv_text("+1"), "'+1");
        assert_eq!(csv_text("-1"), "'-1");
        assert_eq!(csv_text("@x"), "'@x");
        assert_eq!(csv_text("a,b"), "\"a,b\"");
        assert_eq!(csv_text("line\nbreak"), "\"line\nbreak\"");
        assert_eq!(csv_text(""), "");
    }

    #[test]
    fn counts_add_up_and_convert_to_progress() {
        let mut total = FolderCounts::default();
        let one = sample().totals;
        total.add(&one);
        total.add(&one);
        assert_eq!(total.stored, 6);
        assert_eq!(total.bytes_stored, 6000);
        assert_eq!(total.as_progress().already_present, 2);
        assert_eq!(total.as_progress().failed, 2);
    }
}
