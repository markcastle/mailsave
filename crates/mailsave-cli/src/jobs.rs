//! `mailsave jobs list|show|pause|cancel`, `mailsave report`,
//! `mailsave verify` and `mailsave archives`: the commands that look at
//! jobs and archives without connecting to a mail server.
//!
//! Each is one call on the engine and one function of [`crate::show`].

use std::path::Path;

use mailsave_core::archive::{ArchiveError, FsArchiveReader, rebuild_index};
use mailsave_core::backup::inspect::VerifySummary;
use mailsave_core::backup::{BackupService, ServiceError, StopAnswer};
use mailsave_core::clock::SystemClock;
use mailsave_core::jobs::{JobFolderSummary, JobKind, JobSummary, RequestedAction};

use crate::app::Storage;
use crate::cli::{ReportArgs, ReportFormat, VerifyArgs};
use crate::exit::Exit;
use crate::output::{Output, Reply};
use crate::show;

fn failed(error: &ServiceError) -> Reply {
    match error {
        // The request does not fit the job's state: the person has to
        // choose something else, nothing went wrong.
        ServiceError::WrongState { .. } | ServiceError::NoReport { .. } => {
            Reply::needs_attention(crate::capitalised(&format!("{error}.")))
        }
        _ => Reply::failed(crate::capitalised(&format!("{error}."))),
    }
}

/// `mailsave jobs list`.
pub fn list(storage: &Storage) -> Reply {
    match storage.jobs().jobs() {
        Ok(jobs) => {
            let summaries: Vec<JobSummary> = jobs.iter().map(JobSummary::from).collect();
            Reply::new(Exit::Success, show::jobs(&jobs)).with("jobs", summaries)
        }
        Err(error) => failed(&error),
    }
}

/// `mailsave jobs show`.
pub fn show_job(storage: &Storage, reference: &str) -> Reply {
    match storage.jobs().job(reference) {
        Ok(detail) => {
            let folders: Vec<JobFolderSummary> = detail.folders.iter().map(JobFolderSummary::from).collect();
            let mut reply = Reply::new(Exit::Success, show::job(&detail))
                .with("job", JobSummary::from(&detail.job))
                .with("folders", folders);
            if let Some(plan) = &detail.plan {
                reply = reply.with("plan", show::PlanView::of(plan));
            }
            // A restore's plan is kept with its job too.
            if detail.job.kind == JobKind::Restore
                && let Ok(Some(plan)) = storage.restores().plan_of(reference)
            {
                reply.text = format!("{}\n\n{}", reply.text, crate::restore::plan_text(&plan, false));
                reply = reply.with("plan", &plan);
            }
            reply
        }
        Err(error) => failed(&error),
    }
}

/// `mailsave jobs pause` and `mailsave jobs cancel`.
pub fn stop(storage: &Storage, reference: &str, action: RequestedAction) -> Reply {
    match storage.jobs().request_stop(reference, action) {
        Ok(StopAnswer::Requested(job)) => Reply::new(
            Exit::Success,
            match action {
                RequestedAction::Pause => format!(
                    "Asked job {} to pause. It finishes the message it is copying first; then continue it with: \
                     mailsave jobs resume {}",
                    job.id,
                    &job.id.to_string()[..8]
                ),
                RequestedAction::Cancel => format!(
                    "Asked job {} to stop. It finishes the message it is copying first. What was copied stays in \
                     the archive.",
                    job.id
                ),
            },
        )
        .with("requested", action.as_str())
        .with("job", JobSummary::from(&job)),
        Ok(StopAnswer::Done(job)) => Reply::new(
            Exit::Success,
            format!("Job {} is cancelled. What it copied stays in the archive.", job.id),
        )
        .with("job", JobSummary::from(&job)),
        Err(error) => failed(&error),
    }
}

/// `mailsave report`.
pub fn report(storage: &Storage, args: &ReportArgs, output: &mut Output<'_>) -> Reply {
    let kind = match storage.jobs().job(&args.job) {
        Ok(detail) => detail.job.kind,
        Err(error) => return failed(&error),
    };
    // (words, CSV, JSON) of the report, whichever kind of job it is.
    let (words, csv, json) = match kind {
        JobKind::Backup => match storage.jobs().report(&args.job) {
            Ok(report) => (show::report(&report), report.to_csv(), serde_json::to_value(&report)),
            Err(error) => return failed(&error),
        },
        JobKind::Restore => match storage.restores().report(&args.job) {
            Ok(report) => (
                crate::restore::report_text(&report),
                report.to_csv(),
                serde_json::to_value(&report),
            ),
            Err(error) => return failed(&error),
        },
    };
    let json = json.unwrap_or_default();
    let text = match args.format {
        None => words,
        // With --json the standard object carries the report anyway.
        Some(_) if output.is_json() => String::new(),
        Some(ReportFormat::Csv) => csv.trim_end().to_owned(),
        Some(ReportFormat::Json) => serde_json::to_string_pretty(&json).unwrap_or_default(),
    };
    let reply = Reply::new(Exit::Success, text);
    match args.format {
        Some(ReportFormat::Csv) => reply.with("csv", csv),
        _ => reply.with("report", json),
    }
}

fn archive_error(error: &ArchiveError) -> Reply {
    Reply::failed(crate::capitalised(&format!("{error}.")))
}

/// `mailsave verify`.
pub fn verify(args: &VerifyArgs, output: &mut Output<'_>) -> Reply {
    let shown = args.archive.display().to_string();
    let mut rebuilt = None;
    if args.rebuild_index {
        output.status("Rebuilding the index from the archive's journals...");
        match rebuild_index(&args.archive, &SystemClock) {
            Ok(report) => rebuilt = Some(report),
            Err(error) => return archive_error(&error),
        }
    }
    let reader = match FsArchiveReader::open(&args.archive) {
        Ok(reader) => reader,
        Err(error) => return archive_error(&error),
    };
    output.status("Reading every stored message...");
    let report = match reader.verify(&mut |_| {}) {
        Ok(report) => report,
        Err(error) => return archive_error(&error),
    };
    let summary = VerifySummary::from(&report);
    let mut text = String::new();
    let mut skipped_lines = 0usize;
    if let Some(rebuilt) = &rebuilt {
        skipped_lines = rebuilt.skipped_lines.len() + rebuilt.skipped_journals.len();
        text.push_str(&format!(
            "The index was rebuilt from {} journals ({} entries).{}{}\n",
            rebuilt.runs_replayed,
            rebuilt.entries_applied,
            match &rebuilt.previous_index {
                Some(path) => format!(" The previous index was kept as {}.", path.display()),
                None => String::new(),
            },
            if skipped_lines > 0 {
                format!(" {skipped_lines} journal lines or files could not be used.")
            } else {
                String::new()
            }
        ));
    }
    text.push_str(&show::verify(&summary, &shown));
    // Damaged or missing mail is a failure (exit 2). Leftovers that affect
    // no stored message are worth a look (exit 1).
    let exit = if !summary.clean {
        Exit::Failed
    } else if !summary.orphans.is_empty() || !summary.foreign_files.is_empty() || skipped_lines > 0 {
        Exit::Warnings
    } else {
        Exit::Success
    };
    let mut reply = Reply::new(exit, text)
        .with("archive", &shown)
        .with("verification", &summary);
    if let Some(rebuilt) = &rebuilt {
        reply = reply.with(
            "indexRebuilt",
            serde_json::json!({
                "runsReplayed": rebuilt.runs_replayed,
                "entriesApplied": rebuilt.entries_applied,
                "unusableLines": skipped_lines,
                "previousIndex": rebuilt.previous_index.as_ref().map(|path| path.display().to_string()),
            }),
        );
    }
    reply
}

/// `mailsave archives list`.
pub fn archives(storage: &Storage) -> Reply {
    match storage.jobs().archives() {
        Ok(known) => Reply::new(Exit::Success, show::archives(&known)).with("archives", &known),
        Err(error) => failed(&error),
    }
}

/// `mailsave archives show`.
pub fn archive(path: &Path) -> Reply {
    match BackupService::archive(path) {
        Ok(summary) => {
            let exit = if summary.complete {
                Exit::Success
            } else {
                Exit::Warnings
            };
            Reply::new(exit, show::archive(&summary)).with("archive", &summary)
        }
        Err(error) => archive_error(&error),
    }
}
