//! A summary of an archive: what `mailsave archives show` prints.
//!
//! Everything here is read from the archive itself through
//! [`ArchiveReader`]; nothing needs the application database, because an
//! archive must be understandable on a machine that has never seen the
//! account it came from (AF-1).
//!
//! # Complete or incomplete
//!
//! An archived account is labelled `complete` when its most recent backup
//! run finished and read every folder in its scope in full. Until then it
//! is `incomplete`: everything in it is real and restorable, but the last
//! run did not get through the whole mailbox, so mail may be missing
//! (specification 4.2 step 5). The label never looks further back than the
//! latest run: an old complete run does not make up for a newer one that
//! was cut short, because the mailbox has moved on since.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use crate::archive::{ArchiveError, ArchiveReader, BackupRunRecord, RunStatus};
use crate::ids::FolderId;

/// One backup run, as a summary shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunSummary {
    /// The run's ID, also its journal's name.
    pub id: String,
    /// The run's place in the archive's history, from 1.
    pub sequence: u64,
    /// When it started, UTC.
    pub started_at: String,
    /// When it ended, if it did.
    pub finished_at: Option<String>,
    /// `running`, `completed`, `completed_with_warnings`, `failed`,
    /// `cancelled` or `interrupted`.
    pub status: &'static str,
    /// True only if every folder in scope was read in full.
    pub inventory_complete: bool,
    /// New messages the run stored.
    pub messages_stored: u64,
    /// Their bytes.
    pub bytes_stored: u64,
    /// Messages the run could not store.
    pub messages_failed: u64,
    /// The security profile the run's connection used (SEC-5).
    pub security_profile: &'static str,
    /// What the run left for the person to read.
    pub warnings: Vec<String>,
}

impl From<&BackupRunRecord> for RunSummary {
    fn from(run: &BackupRunRecord) -> Self {
        Self {
            id: run.id.to_string(),
            sequence: run.sequence,
            started_at: run.started_at.to_rfc3339(),
            finished_at: run.finished_at.map(|at| at.to_rfc3339()),
            status: run.status.as_str(),
            inventory_complete: run.inventory_complete,
            messages_stored: run.counts.messages_stored,
            bytes_stored: run.counts.bytes_stored,
            messages_failed: run.counts.messages_failed,
            security_profile: run.security_profile.as_str(),
            warnings: run.warnings.clone(),
        }
    }
}

/// One archived folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(rename = "ArchivedFolderSummary"))]
pub struct FolderSummary {
    /// The folder's name for people.
    pub display_name: String,
    /// The folder's exact name on the server, as lowercase hex.
    pub wire_name_hex: String,
    /// How deep the folder sits in the tree: 0 for a top-level folder.
    pub depth: usize,
    /// The special-use role, if the server declared one.
    pub special_use: Option<&'static str>,
    /// Messages archived in the folder.
    pub messages: u64,
    /// Of those, how many the server still had at the last completed scan.
    pub on_server: u64,
    /// Of those, how many the server no longer has. They are kept.
    pub gone_from_server: u64,
    /// The bytes of the folder's messages.
    pub bytes: u64,
    /// How the folder's most recent scan ended: `completed`, `failed`,
    /// `interrupted` or `scanning`. Absent if it was never scanned.
    pub last_scan: Option<&'static str>,
}

/// One archived account with its folders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(rename = "ArchivedAccountSummary"))]
pub struct AccountSummary {
    /// The account's ID.
    pub id: String,
    /// Its label.
    pub label: String,
    /// The server it was backed up from, as `host:port`.
    pub server: String,
    /// The user name used.
    pub username: String,
    /// True if the latest run finished and read every folder in full.
    pub complete: bool,
    /// The latest run of this account.
    pub last_run: Option<RunSummary>,
    /// How many runs this account has had.
    pub runs: u64,
    /// The folders, in the order first stored.
    pub folders: Vec<FolderSummary>,
}

/// A whole archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ArchiveSummary {
    /// The archive directory.
    pub path: String,
    /// The archive's own ID.
    pub archive_id: String,
    /// The format version of the archive.
    pub format_version: u32,
    /// When the archive was created, UTC.
    pub created_at: String,
    /// Distinct messages stored (the same bytes in two folders count once).
    pub stored_messages: u64,
    /// The bytes those take on disk.
    pub stored_bytes: u64,
    /// True if every archived account is complete, and there is one.
    pub complete: bool,
    /// The archived accounts.
    pub accounts: Vec<AccountSummary>,
}

/// Summarises an open archive.
///
/// # Errors
///
/// [`ArchiveError`] if the index cannot be read.
pub fn summarise(archive: &dyn ArchiveReader, path: &Path) -> Result<ArchiveSummary, ArchiveError> {
    let runs = archive.runs()?;
    // The latest scan of each folder: runs are oldest first, so a later
    // run's record replaces an earlier one.
    let mut last_scan: BTreeMap<FolderId, &'static str> = BTreeMap::new();
    for run in &runs {
        for scan in archive.run_folders(run.id)? {
            last_scan.insert(scan.folder_id, scan.status.as_str());
        }
    }
    let mut accounts = Vec::new();
    for account in archive.accounts()? {
        let own_runs: Vec<&BackupRunRecord> = runs.iter().filter(|run| run.account_id == account.id()).collect();
        let last = own_runs.last().copied();
        let complete = last.is_some_and(|run| {
            run.inventory_complete && matches!(run.status, RunStatus::Completed | RunStatus::CompletedWithWarnings)
        });
        let mut folders = Vec::new();
        for folder in archive.folders(account.id())? {
            let totals = archive.folder_totals(folder.id)?;
            let depth = folder
                .delimiter
                .map_or(0, |delimiter| folder.display_name.matches(delimiter).count());
            folders.push(FolderSummary {
                display_name: folder.display_name,
                wire_name_hex: folder.wire_name.to_hex(),
                depth,
                special_use: folder.special_use.map(crate::archive::SpecialUse::as_str),
                messages: totals.messages,
                on_server: totals.present,
                gone_from_server: totals.absent,
                bytes: totals.bytes,
                last_scan: last_scan.get(&folder.id).copied(),
            });
        }
        accounts.push(AccountSummary {
            id: account.id().to_string(),
            label: account.label().to_owned(),
            server: format!("{}:{}", account.host(), account.port()),
            username: account.username().to_owned(),
            complete,
            last_run: last.map(RunSummary::from),
            runs: own_runs.len() as u64,
            folders,
        });
    }
    let (stored_messages, stored_bytes) = archive.object_totals()?;
    let manifest = archive.manifest();
    Ok(ArchiveSummary {
        path: path.to_string_lossy().into_owned(),
        archive_id: manifest.archive_id().to_string(),
        format_version: manifest.format_version(),
        created_at: manifest.created_at().to_rfc3339(),
        stored_messages,
        stored_bytes,
        complete: !accounts.is_empty() && accounts.iter().all(|account| account.complete),
        accounts,
    })
}

/// One archived message that failed verification, ready for JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VerifyFinding {
    /// The message's hash, which names its file.
    pub object_hash: String,
    /// The file's path inside the archive.
    pub path: String,
    /// `missing`, `corrupt` or `unreadable`.
    pub problem: &'static str,
    /// What was found, for `corrupt` and `unreadable`.
    pub detail: Option<String>,
    /// How many archived messages point at this file and are affected.
    pub messages_affected: u64,
}

/// The result of verifying a whole archive, ready for JSON (VF-1, AF-10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VerifySummary {
    /// True when every message the index refers to is present and matches
    /// its hash, and the index itself is sound.
    pub clean: bool,
    /// The level reached for the messages that passed: `exact`, meaning
    /// every byte was read and hashed (V4).
    pub level: &'static str,
    /// Distinct messages examined.
    pub messages_checked: u64,
    /// Of those, how many are intact.
    pub messages_intact: u64,
    /// Message files that are not there.
    pub missing: u64,
    /// Message files whose content does not match their hash.
    pub corrupt: u64,
    /// Message files that could not be examined.
    pub unreadable: u64,
    /// Archived messages (occurrences) that cannot be restored exactly
    /// because of the above.
    pub messages_affected: u64,
    /// Each problem, in hash order.
    pub problems: Vec<VerifyFinding>,
    /// Complete message files the index does not refer to: left by a write
    /// that was cut short. Harmless; the next backup adopts them.
    pub orphans: Vec<String>,
    /// Other files found among the messages. Not part of the archive.
    pub foreign_files: Vec<String>,
    /// Problems with the index itself.
    pub index_problems: Vec<String>,
}

impl From<&crate::archive::VerifyReport> for VerifySummary {
    fn from(report: &crate::archive::VerifyReport) -> Self {
        use crate::archive::ObjectProblem;
        let problems: Vec<VerifyFinding> = report
            .problems
            .iter()
            .map(|finding| {
                let (problem, detail) = match &finding.problem {
                    ObjectProblem::Missing => ("missing", None),
                    ObjectProblem::Corrupt { detail } => ("corrupt", Some(detail.clone())),
                    ObjectProblem::Unreadable { detail } => ("unreadable", Some(detail.clone())),
                };
                VerifyFinding {
                    object_hash: finding.hash.to_hex(),
                    path: crate::archive::object_relative_path(&finding.hash),
                    problem,
                    detail,
                    messages_affected: finding.referencing_messages,
                }
            })
            .collect();
        let count = |kind: &str| problems.iter().filter(|finding| finding.problem == kind).count() as u64;
        Self {
            clean: report.is_clean(),
            level: "exact",
            messages_checked: report.objects_checked,
            messages_intact: report.objects_intact,
            missing: count("missing"),
            corrupt: count("corrupt"),
            unreadable: count("unreadable"),
            messages_affected: report.affected_messages(),
            problems,
            orphans: report.orphans.iter().map(crate::ids::ObjectHash::to_hex).collect(),
            foreign_files: report.foreign_files.clone(),
            index_problems: report.index_problems.clone(),
        }
    }
}
