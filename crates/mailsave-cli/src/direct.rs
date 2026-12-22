//! `mailsave migrate --direct`: from one account to another without
//! keeping an archive.
//!
//! The engine does the work (`mailsave_core::restore::direct`): rounds of
//! fetching into a small spool under MailSave's own data folder,
//! delivering from it, and removing what arrived safely. What is here is
//! the terminal side: the options, one line per step, the summary, and
//! turning Ctrl-C into a request to stop.
//!
//! A direct migration is made of ordinary backup and restore jobs, and
//! `mailsave jobs` lists each of them. The summary this command prints
//! adds them up.

use mailsave_core::backup::{
    AccountConnector, BackupPlan, BackupProgress, DestinationAccountConnector, FolderSelection, JobEvents, Runtime,
    StopSignal, SystemTime,
};
use mailsave_core::jobs::{JobRecord, JobState};
use mailsave_core::restore::migration::check_accounts;
use mailsave_core::restore::{
    DEFAULT_SPOOL_BYTES, DirectEnd, DirectEvents, DirectOutcome, DirectParts, DirectRequest, DirectServices,
    DirectStep, RestoreEvents, RestorePlan, RestoreProgress, migrate_direct, remove_spool, spool_path,
};
use serde_json::json;

use crate::World;
use crate::accounts::resolve;
use crate::app::Storage;
use crate::backup::{Display, reply_for, service_error, stop_requests_saying};
use crate::cli::MigrateArgs;
use crate::exit::Exit;
use crate::output::{Output, Reply};
use crate::restore::{limits, listed_notes, migration_exit, policies, restore_reply};
use crate::show::{bytes, messages, plural};

/// Shows a direct migration in the terminal: one line per step, and the
/// usual progress line while a step runs. The plans and the reports of
/// the single jobs are not printed; the summary at the end adds them up.
struct Steps<'o, 'w> {
    display: Display<'o, 'w>,
    /// Whether the source's size has been said yet.
    introduced: bool,
}

impl JobEvents for Steps<'_, '_> {
    fn planned(&mut self, _job: &JobRecord, plan: &BackupPlan) {
        if !self.introduced {
            self.introduced = true;
            self.display.output.status(&format!(
                "The source has {} to fetch, about {}, in {}.",
                messages(plan.estimate.messages_to_fetch),
                bytes(plan.estimate.bytes_to_fetch),
                plural(plan.folders.len() as u64, "folder", "folders")
            ));
        }
    }

    fn waiting(&mut self, job: &JobRecord, ahead: u64) {
        JobEvents::waiting(&mut self.display, job, ahead);
    }

    fn state(&mut self, job: &JobRecord) {
        if job.state == JobState::Cancelling {
            self.display.output.status("Stopping...");
        }
    }

    fn progress(&mut self, progress: &BackupProgress) {
        JobEvents::progress(&mut self.display, progress);
    }
}

impl RestoreEvents for Steps<'_, '_> {
    fn planned(&mut self, _job: &JobRecord, plan: &RestorePlan) {
        // Folder mappings that need a decision stop the migration; the
        // summary says which. Warnings are worth a line as they come.
        for warning in &plan.warnings {
            self.display.output.status(&format!("Note: {}", warning.message));
        }
    }

    fn waiting(&mut self, job: &JobRecord, ahead: u64) {
        RestoreEvents::waiting(&mut self.display, job, ahead);
    }

    fn state(&mut self, job: &JobRecord) {
        if matches!(job.state, JobState::Pausing | JobState::Cancelling) {
            self.display.output.status("Stopping...");
        }
    }

    fn progress(&mut self, progress: &RestoreProgress) {
        RestoreEvents::progress(&mut self.display, progress);
    }
}

impl DirectEvents for Steps<'_, '_> {
    fn step(&mut self, step: &DirectStep) {
        self.display.output.end_live();
        // Each step starts its folder count afresh.
        self.display.folders_done = 0;
        self.display.output.status(&step_text(step));
    }
}

/// One step in words.
fn step_text(step: &DirectStep) -> String {
    match step {
        DirectStep::DeliveringLeftover => {
            "Mail that an earlier run fetched is still waiting on this computer. Delivering it first.".to_owned()
        }
        DirectStep::Fetching { round, budget_bytes } => format!(
            "Round {round}: fetching from the source, up to {} at a time.",
            bytes(*budget_bytes)
        ),
        DirectStep::Delivering { round } => format!("Round {round}: delivering to the destination."),
        DirectStep::Removed {
            messages: removed,
            bytes: size,
            kept_messages,
        } => {
            let mut parts = Vec::new();
            if *removed > 0 {
                parts.push(format!(
                    "Delivered and removed from this computer: {} ({}).",
                    messages(*removed),
                    bytes(*size)
                ));
            }
            if *kept_messages > 0 {
                parts.push(format!(
                    "{} not safely delivered yet and {} kept here.",
                    plural(*kept_messages, "message is", "messages are"),
                    if *kept_messages == 1 { "is" } else { "are" }
                ));
            }
            if parts.is_empty() {
                parts.push("Nothing new had to be delivered.".to_owned());
            }
            parts.join(" ")
        }
    }
}

/// The summary of a migration that went through every round.
fn finished_text(outcome: &DirectOutcome, source: &str, destination: &str) -> String {
    let totals = &outcome.delivered;
    let clean = totals.failed == 0 && totals.unresolved == 0 && outcome.fetched.failed == 0;
    let mut lines = vec![
        if clean {
            "The direct migration completed."
        } else {
            "The direct migration completed, with warnings."
        }
        .to_owned(),
        format!(
            "From \"{source}\" into \"{destination}\", in {}.",
            plural(u64::from(outcome.rounds), "round", "rounds")
        ),
        format!(
            "{} in scope: {} added ({}), {} already migrated earlier, {} found already there and left as they are, \
             {} not migrated, {} with an unknown outcome.",
            messages(totals.in_scope),
            totals.added,
            bytes(totals.bytes_added),
            totals.already_restored,
            totals.matched_existing + totals.adopted,
            totals.failed,
            totals.unresolved
        ),
    ];
    if totals.added > 0 {
        lines.push(format!(
            "Of the added messages, {} were fetched back and are exactly the same, {} are equivalent, {} were \
             checked by date and flags only and {} are only acknowledged by the server.",
            totals.verified_exact, totals.verified_equivalent, totals.verified_metadata, totals.acknowledged_only
        ));
    }
    if totals.matched_with_different_metadata > 0 {
        lines.push(format!(
            "{} found already there {} other flags or another date than at the source. They were left as they are.",
            messages(totals.matched_with_different_metadata),
            if totals.matched_with_different_metadata == 1 {
                "has"
            } else {
                "have"
            }
        ));
    }
    if totals.skipped_deleted + totals.skipped_not_present > 0 {
        lines.push(format!(
            "Left out by your choices: {} marked deleted, {} no longer at the source.",
            totals.skipped_deleted, totals.skipped_not_present
        ));
    }
    let flags = totals.flags_updated + totals.flags_changed_elsewhere + totals.flags_not_kept + totals.flags_refused;
    if flags > 0 {
        lines.push(format!(
            "Flag sync: {} updated, {} left alone because somebody changed them at the destination, {} did not \
             keep every flag, {} refused.",
            totals.flags_updated, totals.flags_changed_elsewhere, totals.flags_not_kept, totals.flags_refused
        ));
    }
    if outcome.fetched.failed + outcome.fetched.vanished > 0 {
        lines.push(format!(
            "At the source, {} could not be fetched and {} gone before {} could be. `mailsave report {}` names them.",
            messages(outcome.fetched.failed),
            plural(outcome.fetched.vanished, "was", "were"),
            if outcome.fetched.vanished == 1 { "it" } else { "they" },
            outcome
                .last_fetch
                .as_ref()
                .map(|fetch| fetch.job.id.to_string())
                .and_then(|id| id.get(..8).map(str::to_owned))
                .unwrap_or_default()
        ));
    }
    if let Some(report) = outcome.last_delivery.as_ref().and_then(|last| last.report.as_ref()) {
        lines.extend(listed_notes(report, "Not migrated", "message"));
        if report
            .failures
            .iter()
            .any(|note| note.code == "archive_object_unreadable")
        {
            lines.push(
                "A message that was migrated earlier is no longer at the destination, and a direct migration keeps \
                 no copy to send again. To copy it again, run this command with --start-over: everything is \
                 looked at afresh, what is already at the destination is found by its content, and only what is \
                 missing is added."
                    .to_owned(),
            );
        }
    }
    lines.push(if outcome.violations.is_empty() {
        "The source was only read. At the destination MailSave only read, created folders, added messages and, \
         where flag sync applies, changed flags of messages it had added itself. Nothing was deleted anywhere."
            .to_owned()
    } else {
        format!(
            "MailSave sent commands it must never send: {}. Please report this.",
            outcome.violations.join(", ")
        )
    });
    lines.push(kept_text(outcome));
    lines.push(
        "No archive was kept, so this migration is not a backup. MailSave changed no DNS or MX record; mail that \
         arrives at the source later is copied by running this command again."
            .to_owned(),
    );
    lines.join("\n")
}

/// What is still on this computer.
fn kept_text(outcome: &DirectOutcome) -> String {
    if outcome.kept.messages == 0 {
        "Nothing of the mail is left on this computer.".to_owned()
    } else {
        format!(
            "{} ({}) not safely delivered {} still on this computer, in MailSave's own data folder. Running this \
             command again delivers {} first.",
            messages(outcome.kept.messages),
            bytes(outcome.kept.bytes),
            if outcome.kept.messages == 1 { "is" } else { "are" },
            if outcome.kept.messages == 1 { "it" } else { "them" }
        )
    }
}

/// The reply for a direct migration that ran.
fn reply(outcome: &DirectOutcome, source: &str, destination: &str) -> Reply {
    let fetch = outcome.last_fetch.as_ref().map(reply_for);
    let delivery = outcome.last_delivery.as_ref().map(restore_reply);
    let (exit, text) = match outcome.end {
        DirectEnd::Finished => {
            let exit = migration_exit(
                fetch.as_ref().map_or(Exit::Success, Reply::exit),
                delivery.as_ref().map_or(Exit::Success, Reply::exit),
            );
            (exit, finished_text(outcome, source, destination))
        }
        DirectEnd::SourceStopped => {
            let (exit, why) = fetch.as_ref().map_or_else(
                || (Exit::Failed, "The source was not read.".to_owned()),
                |fetch| (fetch.exit(), fetch.text()),
            );
            // A fetch that was stopped did not fail, and did not finish.
            let exit = match exit {
                Exit::Success | Exit::Warnings => Exit::NeedsAttention,
                other => other,
            };
            (
                exit,
                format!(
                    "The direct migration stopped while fetching from the source, in round {}. So far {} added to \
                     \"{destination}\". {} Run the same command again to continue; nothing is fetched or added \
                     twice.\n\nThe last fetch, in the words of a backup into MailSave's temporary store:\n{why}",
                    outcome.rounds,
                    plural(outcome.delivered.added, "message was", "messages were"),
                    kept_text(outcome)
                ),
            )
        }
        DirectEnd::DestinationStopped => {
            let (exit, why) = delivery.as_ref().map_or_else(
                || (Exit::Failed, "Nothing was delivered.".to_owned()),
                |delivery| (delivery.exit(), delivery.text()),
            );
            let exit = match exit {
                Exit::Success | Exit::Warnings => Exit::NeedsAttention,
                other => other,
            };
            (
                exit,
                format!(
                    "The direct migration stopped while delivering to \"{destination}\". So far {} added. {} Deal \
                     with what is said below, then run the same command again; nothing is fetched or added \
                     twice.\n\nThe last delivery, in the words of a restore from MailSave's temporary \
                     store:\n{why}",
                    plural(outcome.delivered.added, "message was", "messages were"),
                    kept_text(outcome)
                ),
            )
        }
        DirectEnd::NoRoom {
            free_bytes,
            needed_bytes,
        } => (
            Exit::Failed,
            format!(
                "The direct migration stopped: the disk that holds MailSave's data has {} free, and a round needs \
                 at least {}. So far {} added to \"{destination}\". {} Free some space and run the same command \
                 again.",
                bytes(free_bytes),
                bytes(needed_bytes),
                plural(outcome.delivered.added, "message was", "messages were"),
                kept_text(outcome)
            ),
        ),
    };
    let mut reply = Reply::new(exit, text)
        .with("direct", true)
        .with(
            "end",
            match outcome.end {
                DirectEnd::Finished => "finished",
                DirectEnd::SourceStopped => "source_stopped",
                DirectEnd::DestinationStopped => "destination_stopped",
                DirectEnd::NoRoom { .. } => "no_room",
            },
        )
        .with("rounds", outcome.rounds)
        .with("totals", outcome.delivered)
        .with(
            "fetched",
            json!({
                "messages": outcome.fetched.messages,
                "bytes": outcome.fetched.bytes,
                "failed": outcome.fetched.failed,
                "vanished": outcome.fetched.vanished,
            }),
        )
        .with(
            "spool",
            json!({
                "removedMessages": outcome.removed.messages,
                "removedBytes": outcome.removed.bytes,
                "keptMessages": outcome.kept.messages,
                "keptBytes": outcome.kept.bytes,
            }),
        )
        .with("jobs", outcome.jobs.iter().map(ToString::to_string).collect::<Vec<_>>());
    if let Some(delivery) = delivery {
        reply = reply.merged(delivery.nested_under("restore"));
    }
    if let Some(fetch) = fetch {
        reply = reply.merged(fetch.nested_under("backup"));
    }
    reply
}

/// `mailsave migrate --direct`.
pub fn migrate(world: &World<'_>, storage: &Storage, args: &MigrateArgs, output: &mut Output<'_>) -> Reply {
    if args.archive.is_some() {
        return Reply::needs_attention(
            "--direct and --archive are two ways to migrate; choose one. With --archive the mail goes through an \
             archive that you keep as a backup. With --direct no archive is kept.",
        );
    }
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
    let request = DirectRequest {
        spool_path: spool_path(storage.data_dir(), source.id(), destination.id()),
        selection: if args.choices.folders.is_empty() {
            FolderSelection::AllSelectable
        } else {
            FolderSelection::Named(args.choices.folders.clone())
        },
        limits,
        policies,
        spool_bytes: args.spool_size.unwrap_or(DEFAULT_SPOOL_BYTES),
    };
    if args.start_over && !args.choices.dry_run {
        match remove_spool(storage.data_dir(), source.id(), destination.id()) {
            Ok(true) => output.status(
                "Starting over: what earlier direct migrations between these accounts fetched is forgotten. Mail \
                 already at the destination is found by its content and not added twice.",
            ),
            Ok(false) => {}
            Err(error) => return Reply::failed(crate::capitalised(&format!("{error}."))),
        }
    }
    let live = world.terminal.live_progress() && !output.is_json();
    let done = storage.with_backup(world, args.password_stdin, limits, async |jobs, connector, secrets| {
        let stop = StopSignal::new();
        let mut from = AccountConnector::new(connector, source.clone(), secrets);
        let mut time = SystemTime::new();
        if args.choices.dry_run {
            let fetch = mailsave_core::backup::BackupRequest {
                archive_path: request.spool_path.clone(),
                selection: request.selection.clone(),
                limits,
            };
            let runtime = Runtime {
                connector: &mut from,
                time: &mut time,
                stop: &stop,
            };
            let planned = tokio::select! {
                planned = jobs.plan(&source, &fetch, runtime) => planned,
                never = stop_requests_saying(stop.clone(), "Stopping.", "Stopping now.") => match never {},
            };
            return match planned {
                Ok(planned) => {
                    let estimate = &planned.plan.estimate;
                    Reply::new(
                        Exit::Success,
                        format!(
                            "A direct migration from \"{}\" into \"{}\": {} to fetch, about {}, in {}, with \
                                 at most {} on this computer at a time. No archive would be kept. Where each \
                                 folder goes is worked out when the first round is delivered; to preview that, \
                                 use a migration via archive with --dry-run. Nothing was created or added.",
                            source.display_name(),
                            destination.display_name(),
                            messages(estimate.messages_to_fetch),
                            bytes(estimate.bytes_to_fetch),
                            plural(planned.plan.folders.len() as u64, "folder", "folders"),
                            bytes(request.spool_bytes)
                        ),
                    )
                    .with("dryRun", true)
                    .with("direct", true)
                    .with("backupPlan", crate::show::PlanView::of(&planned.plan))
                }
                Err(error) => Reply::failed(format!(
                    "The migration could not be planned: the source could not be read. {}",
                    crate::capitalised(&error.to_string())
                )),
            };
        }
        let restores = storage.restores();
        let transfers = storage.transfers();
        let mut to = DestinationAccountConnector::new(connector, destination.clone(), secrets);
        let mut steps = Steps {
            display: Display {
                output,
                live,
                folders_done: 0,
            },
            introduced: false,
        };
        steps.display.output.status(&format!(
            "Migrating \"{}\" into \"{}\" directly. No archive is kept, so no backup results.",
            source.display_name(),
            destination.display_name()
        ));
        let migrated = tokio::select! {
            outcome = migrate_direct(
                DirectServices { backups: jobs, restores: &restores, transfers: &transfers },
                &source,
                &destination,
                &request,
                DirectParts { source: &mut from, destination: &mut to, time: &mut time, stop: &stop },
                &mut steps,
            ) => outcome,
            never = stop_requests_saying(
                stop.clone(),
                "Stopping after the message in hand. Run the same command again to continue. Press Ctrl-C \
                 again to stop sooner.",
                "Stopping now. What was fetched and what was added is on record.",
            ) => match never {},
        };
        steps.display.output.end_live();
        match migrated {
            Ok(outcome) => reply(&outcome, source.display_name(), destination.display_name()),
            Err(mailsave_core::restore::DirectError::Jobs(error)) => service_error(&error),
            Err(error) => Reply::failed(crate::capitalised(&format!(
                "{error}. Mail that was delivered stays delivered and on record. Run the same command again \
                     to continue."
            ))),
        }
    });
    done.unwrap_or_else(Reply::failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailsave_core::restore::{FetchTotals, RestoreCounts, SpoolSizeReport};

    fn outcome(end: DirectEnd) -> DirectOutcome {
        DirectOutcome {
            end,
            rounds: 3,
            fetched: FetchTotals {
                messages: 10,
                bytes: 5000,
                failed: 1,
                vanished: 2,
            },
            delivered: RestoreCounts {
                in_scope: 12,
                added: 9,
                bytes_added: 4500,
                already_restored: 1,
                matched_existing: 1,
                matched_with_different_metadata: 1,
                skipped_deleted: 2,
                failed: 1,
                verified_exact: 9,
                flags_updated: 3,
                ..RestoreCounts::default()
            },
            removed: SpoolSizeReport {
                messages: 9,
                bytes: 4500,
            },
            kept: SpoolSizeReport {
                messages: 1,
                bytes: 500,
            },
            violations: Vec::new(),
            last_fetch: None,
            last_delivery: None,
            jobs: Vec::new(),
        }
    }

    #[test]
    fn the_summary_adds_the_rounds_up_and_says_what_is_left_on_this_computer() {
        let reply = reply(&outcome(DirectEnd::Finished), "Old", "New");
        let text = reply.text();
        assert!(
            text.starts_with("The direct migration completed, with warnings."),
            "{text}"
        );
        assert!(text.contains("From \"Old\" into \"New\", in 3 rounds."), "{text}");
        assert!(
            text.contains("12 messages in scope: 9 added (4.4 KB), 1 already migrated earlier"),
            "{text}"
        );
        assert!(text.contains("1 not migrated, 0 with an unknown outcome"), "{text}");
        assert!(text.contains("9 were fetched back and are exactly the same"), "{text}");
        assert!(text.contains("1 message found already there has other flags"), "{text}");
        assert!(text.contains("Left out by your choices: 2 marked deleted"), "{text}");
        assert!(text.contains("Flag sync: 3 updated"), "{text}");
        assert!(
            text.contains("At the source, 1 message could not be fetched and 2 were gone"),
            "{text}"
        );
        assert!(
            text.contains("1 message (500 bytes) not safely delivered is still on this computer"),
            "{text}"
        );
        assert!(
            text.contains("No archive was kept, so this migration is not a backup."),
            "{text}"
        );
        assert_eq!(reply.fields["end"], "finished");
        assert_eq!(reply.fields["totals"]["added"], 9);
        assert_eq!(reply.fields["spool"]["keptMessages"], 1);
        assert_eq!(reply.fields["fetched"]["messages"], 10);

        assert!(text.contains("The source was only read."), "{text}");

        let mut broken = outcome(DirectEnd::Finished);
        broken.violations = vec!["EXPUNGE".to_owned()];
        let text = super::reply(&broken, "Old", "New").text();
        assert!(
            text.contains("commands it must never send: EXPUNGE. Please report this."),
            "{text}"
        );
        assert!(!text.contains("The source was only read."), "{text}");

        let mut clean = outcome(DirectEnd::Finished);
        clean.fetched.failed = 0;
        clean.delivered.failed = 0;
        clean.kept = SpoolSizeReport::default();
        let text = super::reply(&clean, "Old", "New").text();
        assert!(text.starts_with("The direct migration completed.\n"), "{text}");
        assert!(text.contains("Nothing of the mail is left on this computer."), "{text}");
    }

    #[test]
    fn a_migration_that_stopped_says_where_and_never_ends_as_a_success() {
        let stopped = reply(&outcome(DirectEnd::SourceStopped), "Old", "New");
        assert_eq!(stopped.exit(), Exit::Failed);
        assert!(
            stopped
                .text()
                .contains("stopped while fetching from the source, in round 3")
        );
        assert!(stopped.text().contains("9 messages were added"));
        assert_eq!(stopped.fields["end"], "source_stopped");

        let stopped = reply(&outcome(DirectEnd::DestinationStopped), "Old", "New");
        assert_eq!(stopped.exit(), Exit::Failed);
        assert!(stopped.text().contains("stopped while delivering to \"New\""));
        assert_eq!(stopped.fields["end"], "destination_stopped");

        let full = reply(
            &outcome(DirectEnd::NoRoom {
                free_bytes: 1024,
                needed_bytes: 2048,
            }),
            "Old",
            "New",
        );
        assert_eq!(full.exit(), Exit::Failed);
        assert!(
            full.text()
                .contains("has 1.0 KB free, and a round needs at least 2.0 KB"),
            "{}",
            full.text()
        );
        assert_eq!(full.fields["end"], "no_room");
    }

    #[test]
    fn every_step_has_a_line() {
        assert!(step_text(&DirectStep::DeliveringLeftover).contains("Delivering it first"));
        assert_eq!(
            step_text(&DirectStep::Fetching {
                round: 2,
                budget_bytes: 2048
            }),
            "Round 2: fetching from the source, up to 2.0 KB at a time."
        );
        assert_eq!(
            step_text(&DirectStep::Delivering { round: 2 }),
            "Round 2: delivering to the destination."
        );
        assert_eq!(
            step_text(&DirectStep::Removed {
                messages: 3,
                bytes: 300,
                kept_messages: 0
            }),
            "Delivered and removed from this computer: 3 messages (300 bytes)."
        );
        let kept = step_text(&DirectStep::Removed {
            messages: 3,
            bytes: 300,
            kept_messages: 2,
        });
        assert!(
            kept.ends_with("2 messages are not safely delivered yet and are kept here."),
            "{kept}"
        );
        assert_eq!(
            step_text(&DirectStep::Removed {
                messages: 0,
                bytes: 0,
                kept_messages: 1
            }),
            "1 message is not safely delivered yet and is kept here."
        );
        assert_eq!(
            step_text(&DirectStep::Removed {
                messages: 0,
                bytes: 0,
                kept_messages: 0
            }),
            "Nothing new had to be delivered."
        );
    }
}
