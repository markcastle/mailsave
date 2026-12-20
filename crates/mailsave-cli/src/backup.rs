//! `mailsave backup` and `mailsave jobs resume`: the two commands that run
//! a job in this terminal.
//!
//! Both are one call on the engine's backup use case
//! (`mailsave_core::backup::BackupService`). What is here is the terminal
//! side only: showing the plan and the progress, and turning Ctrl-C into a
//! request to stop.
//!
//! # Ctrl-C
//!
//! The first Ctrl-C asks for a pause: the message being copied is
//! finished, the archive is closed cleanly, and the job can be continued
//! with `mailsave jobs resume`. A second Ctrl-C does not wait for that
//! message. Either way the archive is consistent, because a message is
//! only ever in it completely or not at all.

use mailsave_core::accounts::Account;
use mailsave_core::backup::{
    AccountConnector, BackupLimits, BackupOutcome, BackupPlan, BackupProgress, BackupRequest, FolderSelection,
    JobEvents, Runtime, ServiceError, StopSignal, SystemTime,
};
use mailsave_core::jobs::{JobKind, JobRecord, JobState, JobSummary};

use crate::World;
use crate::accounts::resolve;
use crate::app::{HOW_TO_GIVE_A_PASSWORD, Storage};
use crate::cli::{BackupArgs, ResumeArgs};
use crate::exit::Exit;
use crate::output::{Output, Reply};
use crate::show;

/// A value that cannot exist: the result of a future that never finishes.
pub(crate) enum Never {}

/// Asks for a pause on the first Ctrl-C and for an immediate stop on the
/// second. Never returns, so it can run beside the work in a `select!`.
async fn stop_requests(stop: StopSignal) -> Never {
    stop_requests_saying(
        stop,
        "Pausing after the message being copied. The archive stays consistent. Press Ctrl-C again to stop \
         without waiting for that message.",
        "Stopping now. Everything stored so far is kept.",
    )
    .await
}

/// As [`stop_requests`], with the words for the job at hand.
pub(crate) async fn stop_requests_saying(stop: StopSignal, first: &str, second: &str) -> Never {
    if tokio::signal::ctrl_c().await.is_err() {
        // No way to listen for Ctrl-C here: never ask for a stop.
        return std::future::pending::<Never>().await;
    }
    stop.request_pause();
    eprintln!("\n{first}");
    if tokio::signal::ctrl_c().await.is_ok() {
        stop.stop_now();
        eprintln!("\n{second}");
    }
    std::future::pending::<Never>().await
}

/// Shows a job's progress in the terminal.
pub(crate) struct Display<'o, 'w> {
    pub(crate) output: &'o mut Output<'w>,
    pub(crate) live: bool,
    pub(crate) folders_done: u64,
}

impl JobEvents for Display<'_, '_> {
    fn planned(&mut self, _job: &JobRecord, plan: &BackupPlan) {
        self.output.status(&show::plan(plan, false));
    }

    fn waiting(&mut self, _job: &JobRecord, ahead: u64) {
        self.output.status(&if ahead == 0 {
            "Another MailSave job is running. This backup starts when it finishes. Ctrl-C cancels it.".to_owned()
        } else {
            format!("{ahead} jobs are ahead of this backup in the queue. Ctrl-C cancels it.")
        });
    }

    fn state(&mut self, job: &JobRecord) {
        match job.state {
            JobState::Running => self.output.status(&format!("Job {} is running.", job.id)),
            JobState::Verifying => self.output.status("Checking what was stored..."),
            JobState::Pausing => self.output.status("Pausing..."),
            JobState::Cancelling => self.output.status("Stopping..."),
            _ => {}
        }
    }

    fn progress(&mut self, progress: &BackupProgress) {
        if progress.phase == "finished" {
            // The report follows; it says everything this line would.
            return;
        }
        if self.live {
            self.output.live(&show::progress(progress));
        } else if progress.folders_done != self.folders_done {
            // Without a terminal: one line per finished folder, so a log
            // stays readable.
            self.folders_done = progress.folders_done;
            self.output.status(&show::progress(progress));
        }
    }
}

/// How a job's state maps to the exit codes (spec CLI-2).
pub(crate) fn exit_for(state: JobState) -> Exit {
    match state {
        JobState::Completed => Exit::Success,
        JobState::CompletedWithWarnings => Exit::Warnings,
        JobState::Failed => Exit::Failed,
        _ => Exit::NeedsAttention,
    }
}

/// The reply for a job that was worked on in this terminal.
pub(crate) fn reply_for(outcome: &BackupOutcome) -> Reply {
    let job = &outcome.job;
    let text = match (&outcome.report, &job.error_message) {
        (Some(report), _) => show::report(report),
        (None, Some(message)) => {
            let hint = if message.contains("password") {
                format!(" {HOW_TO_GIVE_A_PASSWORD}")
            } else {
                String::new()
            };
            format!("The backup did not start. {message}{hint}")
        }
        (None, None) => "The backup was cancelled before it started. Nothing was written.".to_owned(),
    };
    let mut reply = Reply::new(exit_for(job.state), text).with("job", JobSummary::from(job));
    if let Some(plan) = &outcome.plan {
        reply = reply.with("plan", show::PlanView::of(plan));
    }
    if let Some(report) = &outcome.report {
        reply = reply.with("report", report);
    }
    reply
}

pub(crate) fn service_error(error: &ServiceError) -> Reply {
    Reply::failed(crate::capitalised(&format!("{error}.")))
}

/// `mailsave backup`.
pub fn run(world: &World<'_>, storage: &Storage, args: &BackupArgs, output: &mut Output<'_>) -> Reply {
    let account = match resolve(world, storage, &args.connect.account) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    let mut limits = BackupLimits::default();
    if let Some(bytes) = args.max_message_size {
        limits.max_message_bytes = bytes;
        // One message is in memory at a time, held about twice while it is
        // received: the budget follows the limit the person chose.
        limits.in_flight_budget_bytes = bytes.saturating_mul(2);
    }
    let request = BackupRequest {
        archive_path: args.archive.clone(),
        selection: if args.folders.is_empty() {
            FolderSelection::AllSelectable
        } else {
            FolderSelection::Named(args.folders.clone())
        },
        limits,
    };
    let live = world.terminal.live_progress() && !output.is_json();
    let done = storage.with_backup(
        world,
        args.connect.password_stdin,
        limits,
        async |service, connector, secrets| {
            let stop = StopSignal::new();
            let mut source = AccountConnector::new(connector, account.clone(), secrets);
            let mut time = SystemTime::new();
            let runtime = Runtime {
                connector: &mut source,
                time: &mut time,
                stop: &stop,
            };
            if args.dry_run {
                let planned = tokio::select! {
                    planned = service.plan(&account, &request, runtime) => planned,
                    never = stop_requests(stop.clone()) => match never {},
                };
                return match planned {
                    Ok(planned) => Reply::new(Exit::Success, show::plan(&planned.plan, true))
                        .with("dryRun", true)
                        .with("plan", show::PlanView::of(&planned.plan))
                        .with("commands", &planned.commands),
                    Err(error) => dry_run_failed(&error),
                };
            }
            let mut display = Display {
                output,
                live,
                folders_done: 0,
            };
            let outcome = tokio::select! {
                outcome = service.backup(&account, &request, runtime, &mut display) => outcome,
                never = stop_requests(stop.clone()) => match never {},
            };
            display.output.end_live();
            match outcome {
                Ok(outcome) => reply_for(&outcome),
                Err(error) => service_error(&error),
            }
        },
    );
    done.unwrap_or_else(Reply::failed)
}

fn dry_run_failed(error: &mailsave_core::backup::BackupError) -> Reply {
    use mailsave_core::backup::BackupError;
    let text = crate::capitalised(&error.to_string());
    let text = if text.ends_with('.') { text } else { format!("{text}.") };
    match error {
        BackupError::Stopped => Reply::needs_attention("Stopped at your request. Nothing was written."),
        BackupError::Source(failure) => {
            use mailsave_core::backup::FailureClass as C;
            let hint = if failure.code == "secret_unavailable" {
                format!(" {HOW_TO_GIVE_A_PASSWORD}")
            } else {
                String::new()
            };
            let text = format!("The backup could not be planned. {text}{hint}");
            match failure.class {
                C::Auth | C::Certificate | C::TlsVersion => Reply::needs_attention(text),
                _ => Reply::failed(text),
            }
        }
        _ => Reply::failed(format!("The backup could not be planned. {text}")),
    }
}

/// The account a job was started with, as it is saved now.
fn account_of(world: &World<'_>, storage: &Storage, job: &JobRecord) -> Result<Account, Reply> {
    resolve(world, storage, &job.account_id.to_string()).map_err(|_| {
        Reply::failed(format!(
            "The account \"{}\" this job was started with is no longer saved, so the job cannot be continued. \
             Cancel it with: mailsave jobs cancel {}",
            job.account_name,
            &job.id.to_string()[..8]
        ))
    })
}

/// `mailsave jobs resume`.
pub fn resume(world: &World<'_>, storage: &Storage, args: &ResumeArgs, output: &mut Output<'_>) -> Reply {
    let detail = match storage.jobs().job(&args.job) {
        Ok(detail) => detail,
        Err(error) => return service_error(&error),
    };
    if detail.job.kind == JobKind::Restore {
        // Said before a password is asked for: there is nothing to sign in for.
        return Reply::needs_attention(format!(
            "Job {} is a restore, and a restore is finished by running the restore again: mailsave restore {} --to \
             <account>. It looks for each message at the destination first and adds nothing twice.",
            detail.job.id, detail.job.archive_path
        ));
    }
    let account = match account_of(world, storage, &detail.job) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    // The plan carries the limits the job was started with.
    let limits = detail
        .plan
        .as_ref()
        .map_or_else(BackupLimits::default, |plan| plan.limits);
    let live = world.terminal.live_progress() && !output.is_json();
    let job = detail.job.id;
    let done = storage.with_backup(
        world,
        args.password_stdin,
        limits,
        async |service, connector, secrets| {
            let stop = StopSignal::new();
            let mut source = AccountConnector::new(connector, account.clone(), secrets);
            let mut time = SystemTime::new();
            let mut display = Display {
                output,
                live,
                folders_done: 0,
            };
            let runtime = Runtime {
                connector: &mut source,
                time: &mut time,
                stop: &stop,
            };
            let outcome = tokio::select! {
                outcome = service.resume(job, &account, runtime, &mut display) => outcome,
                never = stop_requests(stop.clone()) => match never {},
            };
            display.output.end_live();
            match outcome {
                Ok(outcome) => reply_for(&outcome),
                Err(error @ ServiceError::WrongState { .. }) => {
                    Reply::needs_attention(crate::capitalised(&format!("{error}.")))
                }
                Err(error) => service_error(&error),
            }
        },
    );
    done.unwrap_or_else(Reply::failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_states_map_to_the_exit_codes_scripts_rely_on() {
        assert_eq!(exit_for(JobState::Completed), Exit::Success);
        assert_eq!(exit_for(JobState::CompletedWithWarnings), Exit::Warnings);
        assert_eq!(exit_for(JobState::Failed), Exit::Failed);
        for state in [
            JobState::Paused,
            JobState::Cancelled,
            JobState::NeedsAttention,
            JobState::Interrupted,
        ] {
            assert_eq!(exit_for(state), Exit::NeedsAttention, "{state}");
        }
    }
}
