//! Backups, jobs and archives laid out as text.
//!
//! Like [`crate::render`], this only arranges what the engine reported.
//! Every number is one the engine counted; where a number is an estimate
//! the text says so (spec UI-1, PL-3).

use mailsave_core::backup::inspect::{ArchiveSummary, VerifySummary};
use mailsave_core::backup::{
    BackupPlan, BackupProgress, BackupReport, FolderCounts, JobDetail, KnownArchive, PlanEstimate, PlannedFolder,
    SkippedFolder,
};
use mailsave_core::jobs::{JobKind, JobRecord, JobState};
use serde::Serialize;

/// A byte count for people: `512 bytes`, `1.5 KB`, `12.3 MB`, `4.20 GB`.
/// Powers of 1024.
pub fn bytes(count: u64) -> String {
    const KB: f64 = 1024.0;
    let value = count as f64;
    if count < 1024 {
        format!("{count} bytes")
    } else if value < KB * KB {
        format!("{:.1} KB", value / KB)
    } else if value < KB * KB * KB {
        format!("{:.1} MB", value / (KB * KB))
    } else {
        format!("{:.2} GB", value / (KB * KB * KB))
    }
}

/// A duration for people: `45 s`, `3 min`, `2 h 5 min`.
pub fn duration(seconds: u64) -> String {
    match seconds {
        0..=89 => format!("{seconds} s"),
        90..=5399 => format!("{} min", (seconds + 30) / 60),
        _ => format!("{} h {} min", seconds / 3600, (seconds % 3600) / 60),
    }
}

pub fn plural(count: u64, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

pub fn messages(count: u64) -> String {
    plural(count, "message", "messages")
}

/// The plan without its lists of UIDs, for `--json` output.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView<'a> {
    plan_id: &'a str,
    created_at: &'a str,
    archive_path: &'a str,
    archive_exists: bool,
    security_profile: &'a str,
    estimate: &'a PlanEstimate,
    folders: Vec<PlanFolderView<'a>>,
    skipped_folders: &'a [SkippedFolder],
    warnings: Vec<&'a str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanFolderView<'a> {
    display_name: &'a str,
    messages_on_server: u64,
    already_archived: u64,
    messages_to_fetch: u64,
    bytes_to_fetch: u64,
}

impl<'a> PlanView<'a> {
    /// The parts of `plan` a person or script wants to see.
    pub fn of(plan: &'a BackupPlan) -> Self {
        Self {
            plan_id: &plan.plan_id,
            created_at: &plan.created_at,
            archive_path: &plan.archive_path,
            archive_exists: plan.archive_exists,
            security_profile: &plan.account.security_profile,
            estimate: &plan.estimate,
            folders: plan
                .folders
                .iter()
                .map(|folder: &PlannedFolder| PlanFolderView {
                    display_name: &folder.display_name,
                    messages_on_server: folder.uid_count,
                    already_archived: folder.already_archived,
                    messages_to_fetch: folder.messages_to_fetch,
                    bytes_to_fetch: folder.bytes_to_fetch,
                })
                .collect(),
            skipped_folders: &plan.skipped_folders,
            warnings: plan.warnings.iter().map(|warning| warning.message.as_str()).collect(),
        }
    }
}

/// The plan in words: what a backup is about to do, or would do.
pub fn plan(plan: &BackupPlan, dry_run: bool) -> String {
    let estimate = &plan.estimate;
    let mut lines = Vec::new();
    lines.push(format!(
        "{} \"{}\" into {}{}.",
        if dry_run { "A backup of" } else { "Backing up" },
        plan.account.name,
        plan.archive_path,
        if plan.archive_exists { "" } else { " (a new archive)" }
    ));
    lines.push(format!(
        "Estimate: {} to fetch, about {}, in {}. Already in the archive: {}.",
        messages(estimate.messages_to_fetch),
        bytes(estimate.bytes_to_fetch),
        plural(plan.folders.len() as u64, "folder", "folders"),
        messages(estimate.messages_already_archived)
    ));
    if estimate.messages_without_size > 0 {
        lines.push(format!(
            "The server gave no size for {}, so the real total is larger.",
            messages(estimate.messages_without_size)
        ));
    }
    if let Some(free) = estimate.free_disk_bytes {
        lines.push(format!("Free space on the archive's disk: {}.", bytes(free)));
    }
    if dry_run {
        for folder in &plan.folders {
            lines.push(format!(
                "  {}: {} on the server, {} to fetch (about {})",
                folder.display_name,
                folder.uid_count,
                folder.messages_to_fetch,
                bytes(folder.bytes_to_fetch)
            ));
        }
    }
    for folder in &plan.skipped_folders {
        let why = match folder.reason.as_str() {
            // Folders that were simply not asked for are not listed.
            "not_selected" => continue,
            "not_selectable" => "it only groups other folders and holds no mail".to_owned(),
            _ => format!(
                "it could not be read: {}",
                folder.detail.as_deref().unwrap_or("no reason given")
            ),
        };
        lines.push(format!("  Not included: {} ({why})", folder.display_name));
    }
    for warning in &plan.warnings {
        lines.push(format!("Note: {}", warning.message));
    }
    if dry_run {
        lines.push("This was a dry run: the account was only read and nothing was written.".to_owned());
    }
    lines.join("\n")
}

/// One line of progress.
pub fn progress(progress: &BackupProgress) -> String {
    let counts = &progress.messages;
    let mut parts = vec![match progress.phase {
        "verifying" => "Checking what was stored".to_owned(),
        "connecting" => "Connecting".to_owned(),
        _ => format!(
            "Copying: {} of {} folders done",
            progress.folders_done, progress.folders_total
        ),
    }];
    if let Some(folder) = &progress.current_folder {
        parts.push(folder.clone());
    }
    parts.push(format!("{} stored ({})", counts.stored, bytes(progress.bytes_stored)));
    if counts.failed > 0 {
        parts.push(format!("{} failed", counts.failed));
    }
    if progress.messages_pending > 0 {
        parts.push(format!("about {} to go", progress.messages_pending));
    }
    if let Some(rate) = progress.bytes_per_second {
        parts.push(format!("{}/s", bytes(rate)));
    }
    if let Some(seconds) = progress.seconds_remaining {
        parts.push(format!("about {} left", duration(seconds)));
    }
    parts.join(", ")
}

fn counts_line(counts: &FolderCounts) -> String {
    let mut parts = vec![format!("{} stored ({})", counts.stored, bytes(counts.bytes_stored))];
    let mut add = |count: u64, what: &str| {
        if count > 0 {
            parts.push(format!("{count} {what}"));
        }
    };
    add(counts.already_present, "already in the archive");
    add(counts.rebound, "matched by content");
    add(counts.flags_updated, "with updated flags");
    add(counts.vanished, "vanished");
    add(counts.failed, "failed");
    add(counts.skipped, "left for the next run");
    parts.join(", ")
}

fn outcome_sentence(report: &BackupReport) -> String {
    match report.outcome.as_str() {
        "completed" => "The backup completed.".to_owned(),
        "completed_with_warnings" => "The backup completed, with warnings.".to_owned(),
        "paused" => format!(
            "The backup was paused. Continue it with: mailsave jobs resume {}",
            &report.job_id[..8.min(report.job_id.len())]
        ),
        "cancelled" => "The backup was cancelled. What was copied stays in the archive.".to_owned(),
        "needs_attention" => "The backup stopped and needs you.".to_owned(),
        "interrupted" => "MailSave ended while this backup was running.".to_owned(),
        _ => "The backup failed.".to_owned(),
    }
}

/// A job's report in words.
pub fn report(report: &BackupReport) -> String {
    let mut lines = vec![outcome_sentence(report)];
    if let Some(error) = &report.error {
        lines.push(format!("{} {}", error.message, error.remedy));
    }
    lines.push(format!(
        "Account \"{}\" into {}, in {}.",
        report.account.name,
        report.archive_path,
        duration(report.seconds_elapsed)
    ));
    lines.push(format!(
        "Found {} on the server: {}.",
        messages(report.totals.discovered),
        counts_line(&report.totals)
    ));
    for folder in &report.folders {
        let state = match folder.state.as_str() {
            "completed" => String::new(),
            "not_reached" => " [not reached]".to_owned(),
            other => format!(" [{other}]"),
        };
        lines.push(format!(
            "  {}{state}: {} on the server, {}",
            folder.display_name,
            folder.counts.discovered,
            counts_line(&folder.counts)
        ));
        if let Some(error) = &folder.error {
            lines.push(format!("    {error}"));
        }
    }
    for (title, notes, more) in [
        ("Could not be stored", &report.failures, report.failures_not_listed),
        (
            "Vanished before they could be fetched",
            &report.vanished,
            report.vanished_not_listed,
        ),
    ] {
        if notes.is_empty() {
            continue;
        }
        lines.push(format!("{title}:"));
        for note in notes.iter().take(20) {
            lines.push(format!("  {} UID {}: {}", note.folder, note.uid, note.reason));
        }
        let unlisted = notes.len().saturating_sub(20) as u64 + more;
        if unlisted > 0 {
            lines.push(format!(
                "  and {unlisted} more; `mailsave report` with --format csv lists them"
            ));
        }
    }
    match &report.verification {
        Some(verification) if verification.messages_checked == 0 => {
            lines.push("Checked: this run stored nothing new, so there was nothing to read back.".to_owned());
        }
        Some(verification) if verification.messages_checked == verification.messages_intact => lines.push(format!(
            "Checked: the {} this run stored read back exactly (SHA-256).",
            messages(verification.messages_checked)
        )),
        Some(verification) => lines.push(format!(
            "Checked: {} of the {} this run stored did NOT read back exactly.",
            verification.messages_checked - verification.messages_intact,
            messages(verification.messages_checked)
        )),
        None => lines.push("Not checked: the run did not get as far as verification.".to_owned()),
    }
    lines.push(if report.archive_complete {
        "The archive is complete as of this run.".to_owned()
    } else {
        "The archive is incomplete: it is usable, but the last run did not read every folder in full.".to_owned()
    });
    if !report.quirks.is_empty() {
        let list: Vec<String> = report
            .quirks
            .iter()
            .map(|quirk| format!("{} ({})", quirk.kind.replace('_', " "), quirk.count))
            .collect();
        lines.push(format!("Server oddities worked around: {}.", list.join(", ")));
    }
    let security = match &report.security {
        Some(used) if used.encrypted => format!(
            "{} ({})",
            used.tls_version.as_deref().unwrap_or("encrypted"),
            used.cipher_suite.as_deref().unwrap_or("cipher unknown")
        ),
        Some(_) => "not encrypted".to_owned(),
        None => "no connection was made".to_owned(),
    };
    lines.push(format!(
        "Security profile {}; connection: {security}.",
        crate::render::badge(&report.security_profile)
    ));
    if report.connection.connections > 1 || report.connection.throttled > 0 {
        lines.push(format!(
            "The connection was made {} times; {} reads were repeated; the server asked for a slower pace {} times.",
            report.connection.connections, report.connection.retries, report.connection.throttled
        ));
    }
    let sent: Vec<String> = report
        .commands
        .sent
        .iter()
        .map(|entry| {
            if entry.count == 1 {
                entry.command.clone()
            } else {
                format!("{} x{}", entry.command, entry.count)
            }
        })
        .collect();
    if !sent.is_empty() {
        lines.push(format!(
            "Commands sent to the server: {} ({}).",
            sent.join(", "),
            if report.commands.read_only {
                "all read-only; nothing on the server was changed"
            } else {
                "NOT all read-only: this is a bug in MailSave, please report it"
            }
        ));
    }
    for warning in &report.warnings {
        lines.push(format!("Note: {warning}"));
    }
    for advice in &report.recommendations {
        lines.push(format!("Advice: {advice}"));
    }
    lines.push(format!("Job {}.", report.job_id));
    lines.join("\n")
}

fn when(job: &JobRecord) -> String {
    job.started_at.unwrap_or(job.created_at).to_rfc3339()
}

/// The job list.
pub fn jobs(jobs: &[JobRecord]) -> String {
    if jobs.is_empty() {
        return "No jobs yet. Start one with: mailsave backup <account> --archive <folder>.mailarc".to_owned();
    }
    let mut lines = Vec::new();
    for job in jobs {
        let id = job.id.to_string();
        // A backup copies an account into an archive; a restore goes
        // the other way.
        let (kind, arrow) = match job.kind {
            JobKind::Backup => ("backup ", "->"),
            JobKind::Restore => ("restore", "<-"),
        };
        lines.push(format!(
            "{}  {kind}  {:<23}  {}  {} {arrow} {}",
            &id[..8],
            job.state.label(),
            when(job),
            job.account_name,
            job.archive_path
        ));
        if job.state.is_resumable() {
            lines.push(match job.kind {
                JobKind::Backup => format!("          continue it with: mailsave jobs resume {}", &id[..8]),
                JobKind::Restore => {
                    "          finish it by running the restore again; it adds nothing twice".to_owned()
                }
            });
        }
    }
    lines.join("\n")
}

/// One job with its folders.
pub fn job(detail: &JobDetail) -> String {
    let job = &detail.job;
    let mut lines = vec![
        format!("Job {}", job.id),
        format!("State: {}", job.state.label()),
        match job.kind {
            JobKind::Backup => format!("Backup of \"{}\" into {}", job.account_name, job.archive_path),
            JobKind::Restore => format!("Restore of {} into \"{}\"", job.archive_path, job.account_name),
        },
        format!("Created: {}", job.created_at.to_rfc3339()),
    ];
    if let Some(at) = job.started_at {
        lines.push(format!("Started: {}", at.to_rfc3339()));
    }
    if let Some(at) = job.finished_at {
        lines.push(format!("Finished: {}", at.to_rfc3339()));
    }
    if let Some(action) = job.requested {
        lines.push(format!(
            "A {} was asked for and takes effect after the message being copied.",
            action.as_str()
        ));
    }
    if let Some(message) = &job.error_message {
        lines.push(message.clone());
    }
    if let Some(plan) = &detail.plan {
        lines.push(format!(
            "Plan (estimate): {} to fetch, about {}, in {}.",
            messages(plan.estimate.messages_to_fetch),
            bytes(plan.estimate.bytes_to_fetch),
            plural(plan.folders.len() as u64, "folder", "folders")
        ));
    }
    for folder in &detail.folders {
        let counts = &folder.counts;
        let (found, moved) = match job.kind {
            JobKind::Backup => ("on the server", "stored"),
            JobKind::Restore => ("in the archive", "added"),
        };
        lines.push(format!(
            "  {} [{}]: {} {found}, {} {moved} ({}), {} already there, {} failed",
            folder.display_name,
            folder.state.replace('_', " "),
            counts.discovered,
            counts.stored,
            bytes(counts.bytes_stored),
            counts.already_present + counts.rebound,
            counts.failed
        ));
    }
    match (job.state, job.kind) {
        (JobState::Paused | JobState::Interrupted | JobState::NeedsAttention, JobKind::Backup) => {
            lines.push(format!(
                "Continue it with: mailsave jobs resume {}",
                &job.id.to_string()[..8]
            ));
        }
        (JobState::Paused | JobState::Interrupted | JobState::NeedsAttention, JobKind::Restore) => {
            lines.push(
                "Finish it by running the restore again. It looks for each message at the destination first and \
                 adds nothing twice."
                    .to_owned(),
            );
        }
        _ => {}
    }
    lines.join("\n")
}

/// The result of `mailsave verify`.
pub fn verify(summary: &VerifySummary, archive: &str) -> String {
    let mut lines = Vec::new();
    if summary.clean {
        lines.push(match summary.messages_checked {
            0 => format!("{archive}: the archive holds no message yet, and its index is sound."),
            1 => format!("{archive}: its 1 stored message is intact (every byte read and compared with its SHA-256)."),
            count => format!(
                "{archive}: all {count} stored messages are intact (every byte read and compared with its SHA-256)."
            ),
        });
    } else {
        lines.push(format!(
            "{archive}: {} of {} are damaged or missing; {} cannot be restored exactly.",
            summary.messages_checked - summary.messages_intact,
            plural(summary.messages_checked, "stored message", "stored messages"),
            plural(summary.messages_affected, "archived message", "archived messages")
        ));
        for finding in &summary.problems {
            let what = match finding.problem {
                "missing" => "MISSING: the file is not there".to_owned(),
                "corrupt" => format!(
                    "CORRUPT: the file's content does not match its hash ({})",
                    finding.detail.as_deref().unwrap_or("no detail")
                ),
                _ => format!(
                    "UNREADABLE: the file could not be examined ({})",
                    finding.detail.as_deref().unwrap_or("no detail")
                ),
            };
            lines.push(format!(
                "  {what}\n    {} (used by {})",
                finding.path,
                messages(finding.messages_affected)
            ));
        }
        for problem in &summary.index_problems {
            lines.push(format!("  INDEX: {problem}"));
        }
        lines.push(
            "Nothing was changed. MailSave does not repair an archive, and a later backup into this archive does \
             not fetch these messages again. If the mail is still on the server, back the account up into a new \
             archive to get a good copy; otherwise restore the files from a copy of this archive."
                .to_owned(),
        );
    }
    if !summary.orphans.is_empty() {
        lines.push(format!(
            "{} complete but not yet indexed (left by a backup that was cut short). They are harmless and the \
             next backup takes them up.",
            plural(summary.orphans.len() as u64, "message file is", "message files are")
        ));
    }
    if !summary.foreign_files.is_empty() {
        lines.push(format!(
            "{} among the messages that do not belong to the archive: {}",
            plural(summary.foreign_files.len() as u64, "file was found", "files were found"),
            summary.foreign_files.join(", ")
        ));
    }
    lines.join("\n")
}

/// One archive in words.
pub fn archive(summary: &ArchiveSummary) -> String {
    let mut lines = vec![
        format!("Archive {}", summary.path),
        format!(
            "{} stored, {} on disk. Created {}. Format version {}.",
            plural(summary.stored_messages, "distinct message", "distinct messages"),
            bytes(summary.stored_bytes),
            summary.created_at,
            summary.format_version
        ),
        "An archive is not encrypted: anyone who can read this folder can read the mail in it.".to_owned(),
    ];
    if summary.accounts.is_empty() {
        lines.push("It holds no account yet.".to_owned());
    }
    for account in &summary.accounts {
        lines.push(format!(
            "Account \"{}\" ({} at {}): {}",
            account.label,
            account.username,
            account.server,
            if account.complete {
                "complete as of its last run"
            } else {
                "INCOMPLETE: the last run did not read every folder in full. What is here is usable."
            }
        ));
        if let Some(run) = &account.last_run {
            lines.push(format!(
                "  Last run: number {} of {}, started {}, {}; it stored {} ({}).",
                run.sequence,
                account.runs,
                run.started_at,
                run.status.replace('_', " "),
                messages(run.messages_stored),
                bytes(run.bytes_stored)
            ));
        }
        for folder in &account.folders {
            let gone = if folder.gone_from_server > 0 {
                format!(", {} no longer on the server (kept)", folder.gone_from_server)
            } else {
                String::new()
            };
            let scan = match folder.last_scan {
                Some("completed") | None => String::new(),
                Some(other) => format!(" [last read: {other}]"),
            };
            lines.push(format!(
                "  {}{}: {} ({}){gone}{scan}",
                "  ".repeat(folder.depth),
                folder.display_name,
                messages(folder.messages),
                bytes(folder.bytes)
            ));
        }
    }
    lines.join("\n")
}

/// The archive list.
pub fn archives(known: &[KnownArchive]) -> String {
    if known.is_empty() {
        return "No archive yet. A backup makes one: mailsave backup <account> --archive <folder>.mailarc".to_owned();
    }
    known
        .iter()
        .map(|entry| match (&entry.summary, &entry.problem) {
            (Some(summary), _) => format!(
                "{}\n  {}, {}, {}",
                entry.path,
                plural(summary.stored_messages, "message", "messages"),
                bytes(summary.stored_bytes),
                if summary.complete { "complete" } else { "incomplete" }
            ),
            (None, problem) => format!(
                "{}\n  cannot be opened: {}",
                entry.path,
                problem.as_deref().unwrap_or("no reason given")
            ),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_counts_and_durations_read_naturally() {
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(1023), "1023 bytes");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(12 * 1024 * 1024 + 300 * 1024), "12.3 MB");
        assert_eq!(bytes(4 * 1024 * 1024 * 1024 + 215 * 1024 * 1024), "4.21 GB");
        assert_eq!(duration(0), "0 s");
        assert_eq!(duration(45), "45 s");
        assert_eq!(duration(90), "2 min");
        assert_eq!(duration(200), "3 min");
        assert_eq!(duration(7500), "2 h 5 min");
        assert_eq!(messages(1), "1 message");
        assert_eq!(messages(2), "2 messages");
    }
}
