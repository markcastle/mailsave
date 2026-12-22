//! `mailsave restore` and `mailsave migrate`.
//!
//! Both are calls on the engine's use cases and add no rule of their own
//! (spec section 6.2): `restore` is `RestoreService`, and `migrate` is the
//! ordinary backup followed by the ordinary restore of the same archive,
//! with the engine's two checks in between
//! (`mailsave_core::restore::migration`). What is here is the terminal
//! side: reading the options, showing the plan, the progress and the
//! report, and turning Ctrl-C into a request to stop.
//!
//! # Ctrl-C
//!
//! The first Ctrl-C stops after the message being added: it is finished
//! and checked first. A second one does not wait for reads; a message
//! that is already on its way is still sent in full, because cutting it
//! off would leave it unknown whether the destination has it. A restore
//! that stopped is continued with `mailsave jobs resume` (the same job,
//! the same plan, one report) or finished by running the same command
//! again (a new plan). Either way, messages that are already there are
//! found and not added twice.
//!
//! # Flag sync
//!
//! `migrate` asks the engine to make the flags of messages it added
//! follow the archive on a rerun; `restore` does so only with
//! `--sync-flags`. `--no-flag-sync` turns it off for both.

use mailsave_core::accounts::Account;
use mailsave_core::backup::{
    AccountConnector, BackupLimits, BackupRequest, DestinationAccountConnector, FailureClass, FolderSelection, Runtime,
    ServiceError, StopSignal, SystemTime,
};
use mailsave_core::jobs::{JobRecord, JobState, JobSummary};
use mailsave_core::restore::migration::{backup_is_fit_to_restore, check_accounts};
use mailsave_core::restore::{
    ExplicitMap, RestoreError, RestoreEvents, RestoreJobRequest, RestoreOutcome, RestorePlan, RestorePolicies,
    RestoreProgress, RestoreReport,
};

use crate::World;
use crate::accounts::resolve;
use crate::app::{HOW_TO_GIVE_A_PASSWORD, Storage};
use crate::backup::{Display, Never, exit_for, reply_for, service_error, stop_requests_saying};
use crate::cli::{MigrateArgs, RestoreArgs, RestoreChoices, ResumeArgs};
use crate::exit::Exit;
use crate::output::{Output, Reply};
use crate::show::{bytes, duration, messages, plural};

async fn stop_requests(stop: StopSignal) -> Never {
    stop_requests_saying(
        stop,
        "Stopping after the message being added; it is finished and checked first. Press Ctrl-C again to stop \
         sooner.",
        "Stopping now. What was added is on record; continue with `mailsave jobs resume` or run the same command \
         again.",
    )
    .await
}

/// The policies the options ask for. `sync_flags_by_default` is what
/// the command does when neither `--sync-flags` nor `--no-flag-sync` is
/// given: a migration syncs flags on its reruns (FS-1), a plain restore
/// does not.
pub(crate) fn policies(choices: &RestoreChoices, sync_flags_by_default: bool) -> Result<RestorePolicies, Reply> {
    let mut map = Vec::with_capacity(choices.map.len());
    for rule in &choices.map {
        map.push(ExplicitMap::parse(rule).map_err(|problem| Reply::failed(format!("{problem}.")))?);
    }
    Ok(RestorePolicies {
        folders: choices.folders.clone(),
        include_trash: choices.include_trash,
        include_junk: choices.include_junk,
        include_deleted: choices.include_deleted,
        only_present: choices.only_present,
        root: choices.root.clone(),
        map,
        use_roles: !choices.no_role_mapping,
        sync_flags: choices.sync_flags || (sync_flags_by_default && !choices.no_flag_sync),
    })
}

pub(crate) fn limits(choices: &RestoreChoices) -> BackupLimits {
    let mut limits = BackupLimits::default();
    if let Some(bytes) = choices.max_message_size {
        limits.max_message_bytes = bytes;
        limits.in_flight_budget_bytes = bytes.saturating_mul(2);
    }
    limits
}

/// The plan in words.
pub fn plan_text(plan: &RestorePlan, dry_run: bool) -> String {
    let estimate = &plan.estimate;
    let mut lines = vec![format!(
        "{} \"{}\" ({} on {}) from {} into \"{}\".",
        if dry_run { "A restore of" } else { "Restoring" },
        plan.source.name,
        plan.source.username,
        plan.source.host,
        plan.archive_path,
        plan.destination.name
    )];
    lines.push(format!(
        "Estimate: {} in {}, about {}. Already restored there by MailSave: {}. At most {} will be added; messages \
         found at the destination by their content are not added again.",
        messages(estimate.messages_in_scope),
        plural(plan.folders.len() as u64, "folder", "folders"),
        bytes(estimate.bytes_in_scope),
        estimate.already_restored,
        estimate.messages_to_add_at_most
    ));
    if estimate.to_copy_again > 0 {
        lines.push(format!(
            "{} that MailSave restored earlier {} no longer at the destination and will be copied again.",
            messages(estimate.to_copy_again),
            if estimate.to_copy_again == 1 { "is" } else { "are" }
        ));
    }
    if plan.policies.sync_flags {
        lines.push(match estimate.flags_to_sync {
            0 => "Flag sync is on: no message MailSave added earlier has other flags in the archive now, so no flag \
                  will be changed. --no-flag-sync turns it off."
                .to_owned(),
            count => format!(
                "Flag sync is on: {} that MailSave added earlier {} other flags in the archive now and will be \
                 updated, unless somebody changed {} at the destination. Mail that was already there is never \
                 touched. --no-flag-sync turns this off.",
                messages(count),
                if count == 1 { "has" } else { "have" },
                if count == 1 { "it" } else { "them" }
            ),
        });
    }
    for folder in &plan.folders {
        let place = if folder.destination_exists {
            format!("exists, {} there now", messages(folder.destination_messages))
        } else {
            "will be created".to_owned()
        };
        let arrow = if folder.source_display_name == folder.destination_display_name {
            folder.source_display_name.clone()
        } else {
            format!(
                "{} -> {} (by {})",
                folder.source_display_name,
                folder.destination_display_name,
                folder.mapped_by.replace('_', " ")
            )
        };
        let mut line = format!("  {arrow}: {} ({place})", messages(folder.messages));
        if folder.skipped_deleted > 0 {
            line.push_str(&format!(", {} marked as deleted left out", folder.skipped_deleted));
        }
        if folder.skipped_not_present > 0 {
            line.push_str(&format!(
                ", {} no longer on the source left out",
                folder.skipped_not_present
            ));
        }
        lines.push(line);
    }
    for folder in &plan.unselected_folders {
        let why = match folder.reason.as_str() {
            "trash" => "it is the Trash; add --include-trash to restore it",
            "junk" => "it is the Junk folder; add --include-junk to restore it",
            "all_mail" => "it holds a second copy of all mail; name it with --folder to restore it",
            _ => continue,
        };
        lines.push(format!(
            "  Not included: {} with {} ({why})",
            folder.display_name,
            messages(folder.messages)
        ));
    }
    if !plan.conflicts.is_empty() {
        lines.push("Needs a decision before anything is restored:".to_owned());
        for conflict in &plan.conflicts {
            lines.push(format!("  {}", conflict.message));
        }
    }
    for warning in &plan.warnings {
        lines.push(format!("Note: {}", warning.message));
    }
    lines.push(format!("Verification: {}", plan.verification_target));
    if dry_run {
        lines.push("This was a dry run: the destination was only read. Nothing was created or added.".to_owned());
    }
    lines.join("\n")
}

/// One line of progress.
pub(crate) fn progress_text(progress: &RestoreProgress) -> String {
    let counts = &progress.counts;
    let mut parts = vec![match progress.phase {
        "connecting" => "Connecting".to_owned(),
        "finishing" => "Finishing".to_owned(),
        _ => format!(
            "Restoring: {} of {} folders done",
            progress.folders_done, progress.folders_total
        ),
    }];
    if let Some(folder) = &progress.current_folder {
        parts.push(folder.clone());
    }
    parts.push(format!("{} added ({})", counts.added, bytes(counts.bytes_added)));
    let there = counts.already_restored + counts.matched_existing + counts.adopted;
    if there > 0 {
        parts.push(format!("{there} already there"));
    }
    if counts.flags_updated > 0 {
        parts.push(format!("{} flags updated", counts.flags_updated));
    }
    if counts.failed + counts.unresolved > 0 {
        parts.push(format!("{} not restored", counts.failed + counts.unresolved));
    }
    parts.push(format!("of about {}", progress.messages_expected));
    if let Some(rate) = progress.bytes_per_second {
        parts.push(format!("{}/s", bytes(rate)));
    }
    parts.join(", ")
}

/// A restore's report in words.
pub fn report_text(report: &RestoreReport) -> String {
    let totals = &report.totals;
    let mut lines = vec![
        match report.outcome.as_str() {
            "completed" => "The restore completed.",
            "completed_with_warnings" => "The restore completed, with warnings.",
            "paused" => "The restore was paused.",
            "cancelled" => "The restore was cancelled. What it added stays; run the same command again to finish it.",
            "needs_attention" => "The restore stopped and needs you.",
            "interrupted" => "MailSave ended while this restore was running.",
            _ => "The restore failed.",
        }
        .to_owned(),
    ];
    if matches!(report.outcome.as_str(), "paused" | "needs_attention" | "interrupted") {
        lines.push(format!(
            "Continue it with: mailsave jobs resume {}",
            report.job_id.get(..8).unwrap_or(&report.job_id)
        ));
    }
    if let Some(error) = &report.error {
        lines.push(format!("{} {}", error.message, error.remedy));
    }
    lines.push(format!(
        "From {} into \"{}\", in {}.",
        report.archive_path,
        report.destination.name,
        duration(report.seconds_elapsed)
    ));
    lines.push(format!(
        "{} in scope: {} added ({}), {} already restored earlier, {} found already there and left as they are, {} \
         not restored, {} with an unknown outcome.",
        messages(totals.in_scope),
        totals.added,
        bytes(totals.bytes_added),
        totals.already_restored,
        totals.matched_existing,
        totals.failed,
        totals.unresolved
    ));
    if totals.adopted > 0 {
        lines.push(format!(
            "{} found there after an upload whose answer was lost, and not sent again.",
            messages(totals.adopted)
        ));
    }
    if totals.verified_later > 0 {
        lines.push(format!(
            "{} that an earlier part of the work had added without checking {} checked now.",
            messages(totals.verified_later),
            if totals.verified_later == 1 { "was" } else { "were" }
        ));
    }
    let flag_sync = totals.flags_updated + totals.flags_changed_elsewhere + totals.flags_refused > 0;
    if flag_sync {
        lines.push(format!(
            "Flag sync: {} updated, {} left alone because their flags were changed at the destination, {} refused.",
            totals.flags_updated, totals.flags_changed_elsewhere, totals.flags_refused
        ));
    }
    for folder in &report.folders {
        let state = match folder.state.as_str() {
            "completed" => String::new(),
            other => format!(" [{}]", other.replace('_', " ")),
        };
        let counts = &folder.counts;
        lines.push(format!(
            "  {}{}{state}: {} in scope, {} added, {} already there, {} not restored",
            folder.destination_display_name,
            if folder.created { " (created)" } else { "" },
            counts.in_scope,
            counts.added,
            counts.already_restored + counts.matched_existing + counts.adopted,
            counts.failed + counts.unresolved
        ));
        if let Some(error) = &folder.error {
            lines.push(format!("    {error}"));
        }
    }
    lines.extend(listed_notes(report, "Not restored", "archive UID"));
    lines.push(format!("Verification: {}", report.verification.summary));
    lines.push(if !report.commands.within_destination_rule {
        format!(
            "MailSave sent commands a destination must never get: {}. Please report this.",
            report.commands.violations.join(", ")
        )
    } else if report
        .commands
        .sent
        .iter()
        .any(|entry| entry.command.ends_with("STORE"))
    {
        "At the destination MailSave only read, created folders, added messages and changed flags of messages it \
         had added itself. Nothing was deleted, and no other message was changed."
            .to_owned()
    } else {
        "At the destination MailSave only read, created folders and added messages. Nothing was deleted or \
         changed."
            .to_owned()
    });
    for warning in &report.warnings {
        lines.push(format!("Note: {warning}"));
    }
    if report.weak_security {
        lines.push("Note: the connection to the destination does not protect the password well.".to_owned());
    }
    lines.join("\n")
}

/// The messages a report names one by one: those that were not added
/// (under `not_added`, the words for it in the command at hand) and those
/// with an unknown outcome. `numbered` is what a message's number is
/// called: "archive UID" where the person has an archive to look it up in.
pub(crate) fn listed_notes(report: &RestoreReport, not_added: &str, numbered: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for (title, notes, more) in [
        (not_added, &report.failures, report.failures_not_listed),
        ("Outcome unknown", &report.unresolved, report.unresolved_not_listed),
    ] {
        if notes.is_empty() {
            continue;
        }
        lines.push(format!("{title}:"));
        for note in notes.iter().take(20) {
            lines.push(format!(
                "  {} {numbered} {}: {}",
                note.folder, note.archive_uid, note.reason
            ));
        }
        let unlisted = notes.len().saturating_sub(20) as u64 + more;
        if unlisted > 0 {
            lines.push(format!(
                "  and {unlisted} more; `mailsave report` with --format csv lists them"
            ));
        }
    }
    lines
}

/// Shows a restore job's progress in the terminal.
impl RestoreEvents for Display<'_, '_> {
    fn planned(&mut self, _job: &JobRecord, plan: &RestorePlan) {
        self.output.status(&plan_text(plan, false));
    }

    fn waiting(&mut self, _job: &JobRecord, ahead: u64) {
        self.output.status(&if ahead == 0 {
            "Another MailSave job is running. This restore starts when it finishes. Ctrl-C cancels it.".to_owned()
        } else {
            format!("{ahead} jobs are ahead of this restore in the queue. Ctrl-C cancels it.")
        });
    }

    fn state(&mut self, job: &JobRecord) {
        match job.state {
            JobState::Running => self.output.status(&format!("Job {} is running.", job.id)),
            JobState::Pausing | JobState::Cancelling => self.output.status("Stopping..."),
            _ => {}
        }
    }

    fn progress(&mut self, progress: &RestoreProgress) {
        if self.live {
            self.output.live(&progress_text(progress));
        } else if progress.folders_done != self.folders_done {
            self.folders_done = progress.folders_done;
            self.output.status(&progress_text(progress));
        }
    }
}

/// The reply for a restore job that was worked on in this terminal.
pub(crate) fn restore_reply(outcome: &RestoreOutcome) -> Reply {
    let job = &outcome.job;
    let text = match (&outcome.report, &outcome.plan, &job.error_message) {
        (Some(report), _, _) => report_text(report),
        (None, Some(plan), _) if !plan.conflicts.is_empty() => format!(
            "Nothing was restored: {} need a decision first. Give each one a destination with --map \
             \"Folder in the archive=Folder at the destination\".\n{}",
            plural(plan.conflicts.len() as u64, "folder mapping", "folder mappings"),
            plan.conflicts
                .iter()
                .map(|conflict| format!("  {}", conflict.message))
                .collect::<Vec<_>>()
                .join("\n")
        ),
        (None, _, Some(message)) => {
            let hint = if message.contains("password") {
                format!(" {HOW_TO_GIVE_A_PASSWORD}")
            } else {
                String::new()
            };
            format!("The restore did not start. {message}{hint}")
        }
        (None, _, None) => "The restore was cancelled before it started. Nothing was added.".to_owned(),
    };
    let mut reply = Reply::new(exit_for(job.state), text).with("job", JobSummary::from(job));
    if let Some(plan) = &outcome.plan {
        reply = reply.with("plan", plan);
    }
    if let Some(report) = &outcome.report {
        reply = reply.with("report", report);
    }
    reply
}

fn plan_failed(error: &RestoreError) -> Reply {
    let text = crate::capitalised(&error.to_string());
    let text = if text.ends_with('.') { text } else { format!("{text}.") };
    match error {
        RestoreError::Stopped => Reply::needs_attention("Stopped at your request. Nothing was created or added."),
        RestoreError::Destination(failure) => {
            let hint = if failure.code == "secret_unavailable" {
                format!(" {HOW_TO_GIVE_A_PASSWORD}")
            } else {
                String::new()
            };
            let text = format!("The restore could not be planned. {text}{hint}");
            match failure.class {
                FailureClass::Auth | FailureClass::Certificate | FailureClass::TlsVersion => {
                    Reply::needs_attention(text)
                }
                _ => Reply::failed(text),
            }
        }
        RestoreError::AccountNotChosen { .. } => Reply::needs_attention(text),
        _ => Reply::failed(format!("The restore could not be planned. {text}")),
    }
}

/// The reply of a dry run: the plan, and exit 3 if it needs decisions.
fn dry_run_reply(plan: &RestorePlan, commands: &impl serde::Serialize) -> Reply {
    let exit = if plan.conflicts.is_empty() {
        Exit::Success
    } else {
        Exit::NeedsAttention
    };
    Reply::new(exit, plan_text(plan, true))
        .with("dryRun", true)
        .with("plan", plan)
        .with("commands", commands)
}

/// `mailsave restore`.
pub fn run(world: &World<'_>, storage: &Storage, args: &RestoreArgs, output: &mut Output<'_>) -> Reply {
    let destination = match resolve(world, storage, &args.to) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    let policies = match policies(&args.choices, false) {
        Ok(policies) => policies,
        Err(reply) => return reply,
    };
    let limits = limits(&args.choices);
    let request = RestoreJobRequest {
        archive_path: args.archive.clone(),
        archived_account: args.archived_account.clone(),
        policies,
        max_message_bytes: limits.effective_max_message_bytes(),
    };
    let live = world.terminal.live_progress() && !output.is_json();
    let done = storage.with_backup(world, args.password_stdin, limits, async |_jobs, connector, secrets| {
        restore_into(
            storage,
            connector,
            secrets,
            &destination,
            &request,
            args.choices.dry_run,
            live,
            output,
        )
        .await
    });
    done.unwrap_or_else(Reply::failed)
}

/// Plans (for a dry run) or plans and runs one restore.
#[allow(clippy::too_many_arguments)]
async fn restore_into(
    storage: &Storage,
    connector: &mailsave_core::connection::Connector<'_, mailsave_core::connection::SystemNetwork>,
    secrets: &dyn mailsave_core::connection::SecretSource,
    destination: &Account,
    request: &RestoreJobRequest,
    dry_run: bool,
    live: bool,
    output: &mut Output<'_>,
) -> Reply {
    let service = storage.restores();
    let stop = StopSignal::new();
    let mut target = DestinationAccountConnector::new(connector, destination.clone(), secrets);
    let mut time = SystemTime::new();
    let runtime = Runtime {
        connector: &mut target,
        time: &mut time,
        stop: &stop,
    };
    if dry_run {
        let planned = tokio::select! {
            planned = service.plan(destination, request, runtime) => planned,
            never = stop_requests(stop.clone()) => match never {},
        };
        return match planned {
            Ok(planned) => dry_run_reply(&planned.plan, &planned.commands),
            Err(error) => plan_failed(&error),
        };
    }
    let mut display = Display {
        output,
        live,
        folders_done: 0,
    };
    let outcome = tokio::select! {
        outcome = service.restore(destination, request, runtime, &mut display) => outcome,
        never = stop_requests(stop.clone()) => match never {},
    };
    display.output.end_live();
    match outcome {
        Ok(outcome) => restore_reply(&outcome),
        Err(error) => service_error(&error),
    }
}

/// `mailsave jobs resume` for a restore job: the same job continues with
/// the plan it was started with.
pub fn resume(
    world: &World<'_>,
    storage: &Storage,
    job: &JobRecord,
    args: &ResumeArgs,
    output: &mut Output<'_>,
) -> Reply {
    if job.state.is_final() {
        // Said before a password is asked for: there is nothing to sign in for.
        return Reply::needs_attention(format!(
            "Job {} is finished ({}) and cannot be continued. To restore again, run: mailsave restore {} --to \
             \"{}\". It looks for each message at the destination first and adds nothing twice.",
            job.id,
            job.state.label(),
            job.archive_path,
            job.account_name
        ));
    }
    let destination = match crate::backup::account_of(world, storage, job) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    // The plan carries the size limit the job was started with.
    let mut limits = BackupLimits::default();
    if let Ok(Some(plan)) = storage.restores().plan_of(&job.id.to_string()) {
        limits.max_message_bytes = plan.max_message_bytes;
        limits.in_flight_budget_bytes = plan.max_message_bytes.saturating_mul(2);
    }
    let live = world.terminal.live_progress() && !output.is_json();
    let id = job.id;
    let done = storage.with_backup(world, args.password_stdin, limits, async |_jobs, connector, secrets| {
        let service = storage.restores();
        let stop = StopSignal::new();
        let mut target = DestinationAccountConnector::new(connector, destination.clone(), secrets);
        let mut time = SystemTime::new();
        let runtime = Runtime {
            connector: &mut target,
            time: &mut time,
            stop: &stop,
        };
        let mut display = Display {
            output,
            live,
            folders_done: 0,
        };
        let outcome = tokio::select! {
            outcome = service.resume(id, &destination, runtime, &mut display) => outcome,
            never = stop_requests(stop.clone()) => match never {},
        };
        display.output.end_live();
        match outcome {
            Ok(outcome) => restore_reply(&outcome),
            Err(error @ ServiceError::WrongState { .. }) => {
                Reply::needs_attention(crate::capitalised(&format!("{error}.")))
            }
            Err(error) => service_error(&error),
        }
    });
    done.unwrap_or_else(Reply::failed)
}

/// The exit of a migration: the restore's, unless the restore was clean
/// and the backup had warnings worth reading.
pub(crate) fn migration_exit(backup: Exit, restore: Exit) -> Exit {
    match (backup, restore) {
        (Exit::Warnings, Exit::Success) => Exit::Warnings,
        (_, restore) => restore,
    }
}

/// `mailsave migrate`.
pub fn migrate(world: &World<'_>, storage: &Storage, args: &MigrateArgs, output: &mut Output<'_>) -> Reply {
    if args.direct {
        return crate::direct::migrate(world, storage, args, output);
    }
    if args.spool_size.is_some() || args.start_over {
        return Reply::needs_attention(
            "--spool-size and --start-over belong to a direct migration. Add --direct, or leave them out.",
        );
    }
    let Some(archive) = &args.archive else {
        return Reply::needs_attention(
            "Say how the mail should travel. With --archive <folder>.mailarc the migration goes through an \
             archive on a disk with room for the whole mailbox, and you keep it as a backup of the source. With \
             --direct no archive is kept and little disk space is needed, and no backup results.",
        );
    };
    let (source, destination) = match (
        resolve(world, storage, &args.source),
        resolve(world, storage, &args.destination),
    ) {
        (Ok(source), Ok(destination)) => (source, destination),
        (Err(reply), _) | (_, Err(reply)) => return reply,
    };
    if let Err(refused) = check_accounts(&source, &destination) {
        return Reply::needs_attention(crate::capitalised(&format!("{refused}.")));
    }
    let policies = match policies(&args.choices, true) {
        Ok(policies) => policies,
        Err(reply) => return reply,
    };
    let limits = limits(&args.choices);
    let dry_run = args.choices.dry_run;
    let backup_request = BackupRequest {
        archive_path: archive.clone(),
        selection: if args.choices.folders.is_empty() {
            FolderSelection::AllSelectable
        } else {
            FolderSelection::Named(args.choices.folders.clone())
        },
        limits,
    };
    let restore_request = RestoreJobRequest {
        archive_path: archive.clone(),
        archived_account: Some(source.id().to_string()),
        policies,
        max_message_bytes: limits.effective_max_message_bytes(),
    };
    let live = world.terminal.live_progress() && !output.is_json();
    let done = storage.with_backup(
        world,
        args.password_stdin,
        limits,
        async |jobs, connector, secrets| {
            // Half one: the ordinary backup of the source.
            let stop = StopSignal::new();
            let mut from = AccountConnector::new(connector, source.clone(), secrets);
            let mut time = SystemTime::new();
            let runtime = Runtime {
                connector: &mut from,
                time: &mut time,
                stop: &stop,
            };
            if dry_run {
                let planned = tokio::select! {
                    planned = jobs.plan(&source, &backup_request, runtime) => planned,
                    never = crate::backup::stop_requests_saying(stop.clone(), "Stopping.", "Stopping now.") => match never {},
                };
                let backup_plan = match planned {
                    Ok(planned) => planned.plan,
                    Err(error) => {
                        return Reply::failed(format!(
                            "The migration could not be planned: the source could not be read. {}",
                            crate::capitalised(&error.to_string())
                        ));
                    }
                };
                let first = crate::show::plan(&backup_plan, true);
                if !archive.exists() {
                    // The restore is planned from the archive, and a dry
                    // run does not make one.
                    return Reply::new(
                        Exit::Success,
                        format!(
                            "Step 1 of 2, the backup of the source:\n{first}\n\nStep 2 of 2, the restore into \
                             \"{}\", is planned from the archive, which does not exist yet. To preview where \
                             each folder goes, run the backup (`mailsave backup`), then `mailsave restore \
                             --dry-run`. Nothing was created or added.",
                            destination.display_name()
                        ),
                    )
                    .with("dryRun", true)
                    .with("backupPlan", crate::show::PlanView::of(&backup_plan));
                }
                let second = restore_into(storage, connector, secrets, &destination, &restore_request, true, live, output).await;
                let exit = second.exit();
                let text = format!(
                    "Step 1 of 2, the backup of the source:\n{first}\n\nStep 2 of 2, the restore of what the \
                     archive holds now (mail the backup adds is restored as well):\n{}",
                    second.text()
                );
                return second
                    .retitled(exit, text)
                    .with("backupPlan", crate::show::PlanView::of(&backup_plan));
            }
            output.status("Step 1 of 2: backing up the source into the archive.");
            let mut display = Display {
                output,
                live,
                folders_done: 0,
            };
            let backed_up = tokio::select! {
                outcome = jobs.backup(&source, &backup_request, runtime, &mut display) => outcome,
                never = crate::backup::stop_requests_saying(
                    stop.clone(),
                    "Pausing after the message being copied. Run the same command again to continue.",
                    "Stopping now. Everything stored so far is kept.",
                ) => match never {},
            };
            display.output.end_live();
            let backed_up = match backed_up {
                Ok(outcome) => outcome,
                Err(error) => return service_error(&error),
            };
            let backup_reply = reply_for(&backed_up);
            let fit = match &backed_up.report {
                Some(report) => backup_is_fit_to_restore(report).map_err(|refused| refused.to_string()),
                None => Err("the backup of the source did not run, so nothing was restored".to_owned()),
            };
            if let Err(why) = fit {
                let exit = match backup_reply.exit() {
                    Exit::Success | Exit::Warnings => Exit::Failed,
                    other => other,
                };
                let text = format!(
                    "The migration stopped after step 1 of 2: {why}\n\n{}",
                    backup_reply.text()
                );
                return backup_reply.retitled(exit, text).nested_under("backup");
            }

            // Half two: the ordinary restore of that archive.
            output.status(&backup_reply.text());
            output.status("Step 2 of 2: restoring the archive into the destination.");
            let restored =
                restore_into(storage, connector, secrets, &destination, &restore_request, false, live, output).await;
            let exit = migration_exit(backup_reply.exit(), restored.exit());
            let text = format!(
                "{}\n\nThe archive {} is kept: it is your backup of \"{}\". MailSave changed no DNS or MX record; \
                 mail that arrives at the source later is copied by running this command again.",
                restored.text(),
                archive.display(),
                source.display_name()
            );
            restored
                .retitled(exit, text)
                .nested_under("restore")
                .merged(backup_reply.nested_under("backup"))
        },
    );
    done.unwrap_or_else(Reply::failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_migration_ends_like_its_restore_unless_only_the_backup_had_warnings() {
        assert_eq!(migration_exit(Exit::Success, Exit::Success), Exit::Success);
        assert_eq!(migration_exit(Exit::Warnings, Exit::Success), Exit::Warnings);
        assert_eq!(migration_exit(Exit::Warnings, Exit::Failed), Exit::Failed);
        assert_eq!(
            migration_exit(Exit::Success, Exit::NeedsAttention),
            Exit::NeedsAttention
        );
        assert_eq!(migration_exit(Exit::Success, Exit::Warnings), Exit::Warnings);
    }

    #[test]
    fn mapping_rules_are_read_from_the_options_and_a_bad_one_is_explained() {
        let mut choices = RestoreChoices {
            folders: vec![],
            map: vec!["Old=New".into()],
            root: Some("Restored".into()),
            no_role_mapping: true,
            include_trash: true,
            include_junk: false,
            include_deleted: false,
            only_present: true,
            dry_run: false,
            max_message_size: Some(1 << 20),
            sync_flags: false,
            no_flag_sync: false,
        };
        let read = policies(&choices, false).ok().unwrap();
        assert_eq!(read.map[0].destination, "New");
        assert!(read.include_trash && read.only_present && !read.use_roles);
        // Flag sync: off for a restore unless asked for, on for a
        // migration unless refused.
        assert!(!read.sync_flags);
        assert!(policies(&choices, true).ok().unwrap().sync_flags);
        choices.no_flag_sync = true;
        assert!(!policies(&choices, true).ok().unwrap().sync_flags);
        choices.no_flag_sync = false;
        choices.sync_flags = true;
        assert!(policies(&choices, false).ok().unwrap().sync_flags);
        assert_eq!(limits(&choices).effective_max_message_bytes(), 1 << 20);
        choices.map = vec!["no equals sign".into()];
        let refused = policies(&choices, false).err().unwrap();
        assert_eq!(refused.exit(), Exit::Failed);
        assert!(refused.text().contains("is not a folder mapping"));
        choices.max_message_size = None;
        assert_eq!(
            limits(&choices).effective_max_message_bytes(),
            BackupLimits::default().effective_max_message_bytes()
        );
    }
}
