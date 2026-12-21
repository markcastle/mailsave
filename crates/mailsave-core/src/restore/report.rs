//! The restore report: what a run did, in a form a person can check.
//!
//! The report never says "verified" on its own. Every message MailSave
//! added is counted under the verification level it actually reached
//! (specification 9.4): exact (V4), equivalent by signature (V3), metadata
//! only (V2) or acknowledged only (V1). "Fully verified" is claimed only
//! when every message in scope is accounted for at V3 or V4, its flags
//! and date were kept, and nothing failed or is unresolved (VF-5).
//!
//! Messages that were already at the destination are counted apart and
//! were not touched (MT-5).

use serde::{Deserialize, Serialize};

use crate::backup::report::{CommandSent, ConnectionStats, QuirkSeen, ReportError, csv_text};
use crate::backup::{AccountSnapshot, SecurityUsed};

use super::plan::ArchivedSource;
use super::signature::SIGNATURE_VERSION;

/// The version of the report document.
pub const RESTORE_REPORT_VERSION: u32 = 1;

/// At most this many messages are listed one by one; the rest are counted.
pub const MAX_LISTED: usize = 500;

/// What happened to the messages of a folder, or of the whole run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestoreCounts {
    /// Archived messages in scope.
    pub in_scope: u64,
    /// Added to the destination by this run.
    pub added: u64,
    /// Bytes of the added messages.
    pub bytes_added: u64,
    /// Already put there by an earlier run and still there.
    pub already_restored: u64,
    /// Found at the destination by content, left as they are.
    pub matched_existing: u64,
    /// Of the matched ones, those whose flags or date differ from the
    /// archive's. Reported, never changed.
    pub matched_with_different_metadata: u64,
    /// Left out: marked `\Deleted` when backed up.
    pub skipped_deleted: u64,
    /// Left out: gone from the source at the last backup.
    pub skipped_not_present: u64,
    /// Not restored. Each is listed in the report.
    pub failed: u64,
    /// Sent, with an outcome nobody knows. Never retried blindly.
    pub unresolved: u64,
    /// Added and fetched back with the same bytes (V4).
    pub verified_exact: u64,
    /// Added and fetched back equivalent by signature (V3).
    pub verified_equivalent: u64,
    /// Added and seen with the expected date and flags only (V2).
    pub verified_metadata: u64,
    /// Added, and nothing beyond the server's OK is known (V1).
    pub acknowledged_only: u64,
    /// Added, but the flags or the date came back different.
    pub metadata_not_preserved: u64,
    /// Found at the destination after an upload whose answer never
    /// arrived, and taken as that upload instead of being sent again
    /// (9.5 step 5). Their origin is not certain, so they are treated
    /// like mail that was already there.
    pub adopted: u64,
    /// Accepted by an earlier run that was stopped before it could check
    /// them, and checked by this one.
    pub verified_later: u64,
    /// Flag sync: messages MailSave added whose flags it changed to
    /// follow the archive's.
    pub flags_updated: u64,
    /// Flag sync: messages left alone because their flags were changed at
    /// the destination by somebody else (FS-2).
    pub flags_changed_elsewhere: u64,
    /// Flag sync: messages that did not keep every flag that was set.
    pub flags_not_kept: u64,
    /// Flag sync: changes the destination refused.
    pub flags_refused: u64,
}

impl RestoreCounts {
    /// Adds another set of counts to this one.
    pub fn add(&mut self, other: &Self) {
        self.in_scope += other.in_scope;
        self.added += other.added;
        self.bytes_added += other.bytes_added;
        self.already_restored += other.already_restored;
        self.matched_existing += other.matched_existing;
        self.matched_with_different_metadata += other.matched_with_different_metadata;
        self.skipped_deleted += other.skipped_deleted;
        self.skipped_not_present += other.skipped_not_present;
        self.failed += other.failed;
        self.unresolved += other.unresolved;
        self.verified_exact += other.verified_exact;
        self.verified_equivalent += other.verified_equivalent;
        self.verified_metadata += other.verified_metadata;
        self.acknowledged_only += other.acknowledged_only;
        self.metadata_not_preserved += other.metadata_not_preserved;
        self.adopted += other.adopted;
        self.verified_later += other.verified_later;
        self.flags_updated += other.flags_updated;
        self.flags_changed_elsewhere += other.flags_changed_elsewhere;
        self.flags_not_kept += other.flags_not_kept;
        self.flags_refused += other.flags_refused;
    }

    /// Messages that have been dealt with one way or another.
    #[must_use]
    pub fn handled(&self) -> u64 {
        self.added + self.already_restored + self.matched_existing + self.adopted + self.failed + self.unresolved
    }
}

/// One folder of the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestoreFolderReport {
    /// The archived folder.
    pub source_display_name: String,
    /// The destination folder.
    pub destination_display_name: String,
    /// The destination folder's exact name, in hex.
    pub destination_wire_name_hex: String,
    /// `completed`, `failed`, `stopped` or `not_reached`.
    pub state: String,
    /// Whether this run created the destination folder.
    pub created: bool,
    /// The destination folder's UIDVALIDITY during the run.
    pub destination_epoch: Option<u32>,
    /// What happened to its messages.
    pub counts: RestoreCounts,
    /// Why the folder failed or stopped, if it did.
    pub error: Option<String>,
}

/// One message that needs a person's eye.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestoreNote {
    /// The archived folder.
    pub folder: String,
    /// The message's UID in the archive.
    pub archive_uid: u32,
    /// The hash of its bytes.
    pub object_hash: String,
    /// A stable identifier of what happened.
    pub code: String,
    /// What happened, as a sentence.
    pub reason: String,
}

/// The commands the run sent to the destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DestinationCommands {
    /// Each command name with how often it was sent. Names only.
    pub sent: Vec<CommandSent>,
    /// True if nothing but reading, `CREATE` and `APPEND` was sent, and,
    /// only in a run that was asked to sync flags, `SELECT` and
    /// `UID STORE` adding or removing flags of messages MailSave added.
    /// Nothing was deleted or expunged, and no message MailSave did not
    /// add was changed.
    pub within_destination_rule: bool,
    /// Commands that broke the rule. Empty unless MailSave has a bug.
    pub violations: Vec<String>,
}

impl From<&crate::connection::CommandReport> for DestinationCommands {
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
            within_destination_rule: report.read_only,
            violations: report.violations.clone(),
        }
    }
}

/// What the verification of the run amounts to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestoreVerification {
    /// The version of the equivalence signature used for V3.
    pub signature_version: u32,
    /// Whether the destination kept the bytes of the messages that were
    /// checked: `yes`, `no`, `mostly` (some came back changed, VF-6) or
    /// `unknown` when nothing was fetched back.
    pub byte_preserving: String,
    /// The level every added message reached at least, as a word:
    /// `exact`, `equivalent`, `metadata`, `acknowledged` or `none` when
    /// nothing was added.
    pub lowest_level: String,
    /// True only under the conditions of VF-5 (see the module notes).
    pub fully_verified: bool,
    /// The verdict, as a sentence for the person.
    pub summary: String,
}

impl RestoreVerification {
    /// Works out the verdict from the run's totals. `clean` is false if
    /// the run was stopped or failed before the end.
    #[must_use]
    pub fn of(totals: &RestoreCounts, clean: bool) -> Self {
        let checked = totals.verified_exact + totals.verified_equivalent;
        let byte_preserving = match (totals.verified_exact, totals.verified_equivalent) {
            (0, 0) => "unknown",
            (_, 0) => "yes",
            (0, _) => "no",
            (exact, equivalent) if exact >= equivalent => "mostly",
            _ => "no",
        };
        let lowest_level = if totals.added == 0 {
            "none"
        } else if totals.acknowledged_only > 0 {
            "acknowledged"
        } else if totals.verified_metadata > 0 {
            "metadata"
        } else if totals.verified_equivalent > 0 {
            "equivalent"
        } else {
            "exact"
        };
        let fully_verified = clean
            && totals.failed == 0
            && totals.unresolved == 0
            && totals.metadata_not_preserved == 0
            && totals.flags_not_kept == 0
            && checked == totals.added
            && totals.handled() == totals.in_scope;
        let summary = if fully_verified && totals.added == 0 {
            "Nothing needed adding: every message in scope was already at the destination.".to_owned()
        } else if fully_verified && totals.verified_equivalent == 0 {
            format!(
                "All {} added messages were fetched back and are exact copies (V4).",
                totals.added
            )
        } else if fully_verified {
            format!(
                "All {} added messages were fetched back: {} came back as exact copies (V4) and {} came back \
                 equivalent (signature v{SIGNATURE_VERSION}, V3): the server changed their bytes, and their \
                 identifying headers and attachments are the same. Equivalent is not exact.",
                totals.added, totals.verified_exact, totals.verified_equivalent
            )
        } else {
            format!(
                "Not fully verified. Of {} added messages, {} are exact (V4), {} equivalent (V3), {} checked by \
                 date and flags only (V2) and {} only acknowledged by the server (V1). {} failed, {} have an \
                 unknown outcome, and {} came back with different flags or date.",
                totals.added,
                totals.verified_exact,
                totals.verified_equivalent,
                totals.verified_metadata,
                totals.acknowledged_only,
                totals.failed,
                totals.unresolved,
                totals.metadata_not_preserved + totals.flags_not_kept
            )
        };
        Self {
            signature_version: SIGNATURE_VERSION,
            byte_preserving: byte_preserving.to_owned(),
            lowest_level: lowest_level.to_owned(),
            fully_verified,
            summary,
        }
    }
}

/// The report of one restore run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestoreReport {
    /// [`RESTORE_REPORT_VERSION`].
    pub report_version: u32,
    /// Always `restore`, so a reader can tell the report kinds apart.
    pub kind: String,
    /// The job.
    pub job_id: String,
    /// `completed`, `completed_with_warnings`, `paused`, `cancelled`,
    /// `failed` or `needs_attention`.
    pub outcome: String,
    /// Where the archive is.
    pub archive_path: String,
    /// The archive's ID.
    pub archive_id: String,
    /// The archived account that was restored.
    pub source: ArchivedSource,
    /// The destination account.
    pub destination: AccountSnapshot,
    /// When the run started, RFC 3339.
    pub started_at: String,
    /// When it ended.
    pub finished_at: String,
    /// How long it took.
    pub seconds_elapsed: u64,
    /// The security of the last connection (SEC-5).
    pub security: Option<SecurityUsed>,
    /// True if the connection does not protect the password well.
    pub weak_security: bool,
    /// The totals over all folders.
    pub totals: RestoreCounts,
    /// The folders, in plan order.
    pub folders: Vec<RestoreFolderReport>,
    /// Messages that were not restored, up to [`MAX_LISTED`].
    pub failures: Vec<RestoreNote>,
    /// How many more failed than are listed.
    pub failures_not_listed: u64,
    /// Messages whose outcome is unknown, up to [`MAX_LISTED`].
    pub unresolved: Vec<RestoreNote>,
    /// How many more are unresolved than are listed.
    pub unresolved_not_listed: u64,
    /// Server oddities met.
    pub quirks: Vec<QuirkSeen>,
    /// The commands sent to the destination.
    pub commands: DestinationCommands,
    /// Connections, retries and throttling.
    pub connection: ConnectionStats,
    /// What the verification amounts to.
    pub verification: RestoreVerification,
    /// Things to know.
    pub warnings: Vec<String>,
    /// Why the run ended early, if it did.
    pub error: Option<ReportError>,
}

impl RestoreReport {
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
    /// If the text is not a restore report of a version this build reads.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let report: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if report.report_version == RESTORE_REPORT_VERSION && report.kind == "restore" {
            Ok(report)
        } else {
            Err(format!(
                "it is a {} report in form {} and this version reads restore reports in form \
                 {RESTORE_REPORT_VERSION}",
                report.kind, report.report_version
            ))
        }
    }

    /// The report as CSV: a header, one `summary` row, one `folder` row
    /// per folder, then one `failed` or `unresolved` row per listed
    /// message. Text fields are guarded as in the backup report.
    #[must_use]
    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "record,folder,destination,state,in_scope,added,already_restored,matched_existing,skipped,failed,\
             unresolved,exact,equivalent,metadata,acknowledged,bytes_added,archive_uid,code,detail\r\n",
        );
        let counts = |c: &RestoreCounts| {
            [
                c.in_scope,
                c.added,
                c.already_restored,
                c.matched_existing,
                c.skipped_deleted + c.skipped_not_present,
                c.failed,
                c.unresolved,
                c.verified_exact,
                c.verified_equivalent,
                c.verified_metadata,
                c.acknowledged_only,
                c.bytes_added,
            ]
            .map(|n| n.to_string())
            .join(",")
        };
        out.push_str(&format!(
            "summary,,,{},{},,,{}\r\n",
            csv_text(&self.outcome),
            counts(&self.totals),
            csv_text(&self.verification.summary)
        ));
        for folder in &self.folders {
            out.push_str(&format!(
                "folder,{},{},{},{},,,{}\r\n",
                csv_text(&folder.source_display_name),
                csv_text(&folder.destination_display_name),
                csv_text(&folder.state),
                counts(&folder.counts),
                csv_text(folder.error.as_deref().unwrap_or_default())
            ));
        }
        for (record, notes) in [("failed", &self.failures), ("unresolved", &self.unresolved)] {
            for note in notes {
                out.push_str(&format!(
                    "{record},{},,,,,,,,,,,,,,,{},{},{}\r\n",
                    csv_text(&note.folder),
                    note.archive_uid,
                    csv_text(&note.code),
                    csv_text(&note.reason)
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(added: u64, exact: u64, equivalent: u64) -> RestoreCounts {
        RestoreCounts {
            in_scope: added,
            added,
            verified_exact: exact,
            verified_equivalent: equivalent,
            ..RestoreCounts::default()
        }
    }

    #[test]
    fn fully_verified_needs_every_message_at_v3_or_better_and_nothing_open() {
        let exact = RestoreVerification::of(&counts(3, 3, 0), true);
        assert!(exact.fully_verified);
        assert_eq!(
            (exact.byte_preserving.as_str(), exact.lowest_level.as_str()),
            ("yes", "exact")
        );
        assert!(exact.summary.contains("exact copies (V4)"));

        let mixed = RestoreVerification::of(&counts(3, 2, 1), true);
        assert!(mixed.fully_verified);
        assert_eq!(
            (mixed.byte_preserving.as_str(), mixed.lowest_level.as_str()),
            ("mostly", "equivalent")
        );
        assert!(mixed.summary.contains("equivalent") && !mixed.summary.starts_with("Not"));

        let converting = RestoreVerification::of(&counts(3, 0, 3), true);
        assert_eq!(converting.byte_preserving, "no");
        assert_eq!(RestoreVerification::of(&counts(3, 1, 2), true).byte_preserving, "no");

        // Not clean, a V1 message, a failure, an unknown outcome, changed
        // flags, or a message unaccounted for: each one forbids the claim.
        assert!(!RestoreVerification::of(&counts(3, 3, 0), false).fully_verified);
        let mut v1 = counts(3, 2, 0);
        v1.acknowledged_only = 1;
        let verdict = RestoreVerification::of(&v1, true);
        assert!(!verdict.fully_verified && verdict.lowest_level == "acknowledged");
        assert!(verdict.summary.starts_with("Not fully verified"));
        let mut v2 = counts(3, 2, 0);
        v2.verified_metadata = 1;
        assert_eq!(RestoreVerification::of(&v2, true).lowest_level, "metadata");
        for spoil in [
            |c: &mut RestoreCounts| c.failed = 1,
            |c: &mut RestoreCounts| c.unresolved = 1,
            |c: &mut RestoreCounts| c.metadata_not_preserved = 1,
            |c: &mut RestoreCounts| c.in_scope += 1,
        ] {
            let mut spoiled = counts(3, 3, 0);
            spoil(&mut spoiled);
            assert!(!RestoreVerification::of(&spoiled, true).fully_verified);
        }

        let nothing = RestoreVerification::of(
            &RestoreCounts {
                in_scope: 2,
                matched_existing: 1,
                already_restored: 1,
                ..RestoreCounts::default()
            },
            true,
        );
        assert!(nothing.fully_verified && nothing.lowest_level == "none" && nothing.byte_preserving == "unknown");
        assert!(nothing.summary.starts_with("Nothing needed adding"));
    }

    pub(crate) fn sample() -> RestoreReport {
        let account = crate::restore::plan::tests::destination();
        let plan = crate::restore::plan::tests::sample(&account);
        let totals = RestoreCounts {
            failed: 1,
            unresolved: 1,
            in_scope: 5,
            ..counts(3, 3, 0)
        };
        RestoreReport {
            report_version: RESTORE_REPORT_VERSION,
            kind: "restore".into(),
            job_id: "j".into(),
            outcome: "completed_with_warnings".into(),
            archive_path: plan.archive_path.clone(),
            archive_id: plan.archive_id.clone(),
            source: plan.source.clone(),
            destination: plan.destination.clone(),
            started_at: "2026-01-01T00:00:00Z".into(),
            finished_at: "2026-01-01T00:00:09Z".into(),
            seconds_elapsed: 9,
            security: Some(plan.security.clone()),
            weak_security: false,
            totals,
            folders: vec![RestoreFolderReport {
                source_display_name: "=Sums, \"quoted\"".into(),
                destination_display_name: "INBOX".into(),
                destination_wire_name_hex: "494e424f58".into(),
                state: "completed".into(),
                created: false,
                destination_epoch: Some(7),
                counts: totals,
                error: None,
            }],
            failures: vec![RestoreNote {
                folder: "INBOX".into(),
                archive_uid: 4,
                object_hash: "ab".into(),
                code: "too_large".into(),
                reason: "Too big.".into(),
            }],
            failures_not_listed: 0,
            unresolved: vec![RestoreNote {
                folder: "INBOX".into(),
                archive_uid: 5,
                object_hash: "cd".into(),
                code: "outcome_unknown".into(),
                reason: "No answer.".into(),
            }],
            unresolved_not_listed: 0,
            quirks: vec![],
            commands: DestinationCommands {
                sent: vec![CommandSent {
                    command: "APPEND".into(),
                    count: 4,
                }],
                within_destination_rule: true,
                violations: vec![],
            },
            connection: ConnectionStats::default(),
            verification: RestoreVerification::of(&totals, true),
            warnings: vec![],
            error: None,
        }
    }

    #[test]
    fn a_report_round_trips_through_json_and_is_not_mistaken_for_another_kind() {
        let report = sample();
        let json = report.to_json().unwrap();
        assert!(json.contains("\"kind\":\"restore\"") && json.contains("\"withinDestinationRule\":true"));
        assert_eq!(RestoreReport::from_json(&json).unwrap(), report);
        let other = json.replace("\"kind\":\"restore\"", "\"kind\":\"backup\"");
        assert!(RestoreReport::from_json(&other).unwrap_err().contains("backup report"));
        assert!(RestoreReport::from_json("[]").is_err());
    }

    #[test]
    fn csv_has_summary_folder_and_message_rows_and_guards_formulas() {
        let csv = sample().to_csv();
        let lines: Vec<&str> = csv.split("\r\n").collect();
        assert!(lines[0].starts_with("record,folder,destination,state,in_scope"));
        assert!(lines[1].starts_with("summary,,,completed_with_warnings,5,3,0,0,0,1,1,3,0,0,0,0,"));
        assert!(lines[2].starts_with("folder,\"'=Sums, \"\"quoted\"\"\",INBOX,completed,5,3,"));
        assert!(lines[3].starts_with("failed,INBOX,") && lines[3].ends_with(",4,too_large,Too big."));
        assert!(lines[4].starts_with("unresolved,INBOX,") && lines[4].ends_with(",5,outcome_unknown,No answer."));
        let columns = lines[0].split(',').count();
        assert_eq!(lines[3].split(',').count(), columns);
        assert!(lines[1].split(',').count() >= columns);
    }

    #[test]
    fn counts_add_up() {
        let mut total = counts(1, 1, 0);
        total.add(&RestoreCounts {
            matched_existing: 2,
            matched_with_different_metadata: 1,
            skipped_deleted: 1,
            skipped_not_present: 1,
            bytes_added: 10,
            verified_metadata: 1,
            acknowledged_only: 1,
            metadata_not_preserved: 1,
            already_restored: 1,
            failed: 1,
            unresolved: 1,
            ..counts(2, 1, 1)
        });
        assert_eq!(total.added, 3);
        assert_eq!(total.handled(), 3 + 1 + 2 + 1 + 1);
        assert_eq!(
            (total.skipped_deleted, total.skipped_not_present, total.bytes_added),
            (1, 1, 10)
        );
        assert_eq!(
            (total.verified_exact, total.verified_equivalent, total.verified_metadata),
            (2, 1, 1)
        );
        assert_eq!(
            (
                total.acknowledged_only,
                total.metadata_not_preserved,
                total.matched_with_different_metadata
            ),
            (1, 1, 1)
        );
    }
}
