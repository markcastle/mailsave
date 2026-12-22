//! What the window remembers about backups between two commands.
//!
//! Two things live here, both in memory only and both lost when MailSave
//! closes, which is the honest thing to lose:
//!
//! - **Reviewed plans.** `plan_backup` makes a plan (the dry run) and keeps
//!   it here under its plan ID; `start_backup` takes it back out by that ID
//!   and runs exactly it. The window never sends a plan, only its ID, so
//!   what runs is what the engine planned and the person saw. A plan is
//!   used at most once and is refused after [`PLAN_LIFETIME`]: the person
//!   reviews a fresh one instead. At most [`MAX_PLANS`] are kept.
//! - **Jobs this window is running**, each with its [`StopSignal`] and the
//!   state it last reported. That is what "Stop now" reaches, what the
//!   updater asks "is anything running?" ([`Work`]), and how a pause for an
//!   update reaches a job at its next safe boundary.
//!
//! The authority on a job is still the job record in the application
//! database (JB-1, DB-1); this is a cache of what this process is doing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mailsave_core::backup::{Planned, StopSignal};
use mailsave_core::ids::{AccountId, JobId};
use mailsave_core::jobs::JobState;
use mailsave_core::restore::PlannedRestore;

use crate::error::{AppError, ErrorCode};
use crate::work::{HeldLocks, Work};

/// How long a reviewed plan may wait for "Start backup". Shorter than the
/// engine's own 24 hours (PL-4), because here a person reads the plan and
/// then acts on it; a plan left open for longer is made again.
pub const PLAN_LIFETIME: Duration = Duration::from_secs(30 * 60);

/// The most reviewed plans kept at once. The oldest is dropped first.
pub const MAX_PLANS: usize = 8;

/// A plan waiting for the person to confirm it.
struct Reviewed {
    account: AccountId,
    planned: Kept,
    made: Instant,
}

/// The two kinds of plan a person reviews.
enum Kept {
    Backup(Box<Planned>),
    Restore(Box<PlannedRestore>),
}

/// A job this window is running.
struct Running {
    stop: StopSignal,
    state: JobState,
}

#[derive(Default)]
struct Inner {
    plans: HashMap<String, Reviewed>,
    running: HashMap<JobId, Running>,
}

/// Reviewed plans and running jobs. Cheap to clone; every clone shares one
/// state.
#[derive(Clone, Default)]
pub struct Runner {
    inner: Arc<Mutex<Inner>>,
    revision: Arc<AtomicU64>,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        f.debug_struct("Runner")
            .field("plans", &inner.plans.len())
            .field("running", &inner.running.len())
            .finish()
    }
}

/// Which way to ask a job to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// At the next safe boundary; the job can be resumed.
    Pause,
    /// At the next safe boundary; the job is over.
    Cancel,
    /// Without waiting for the message in flight.
    Now,
}

impl Runner {
    /// An empty runner.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Inserts, removes and single-field updates only: a panic elsewhere
        // cannot leave the maps half-changed.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next event revision: strictly increasing for the life of the
    /// process, from 1, across every job and operation.
    pub fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Keeps a plan for `account` until it is started or too old, and
    /// returns its ID.
    pub fn keep_plan(&self, account: AccountId, planned: Planned) -> String {
        self.keep_plan_at(account, planned, Instant::now())
    }

    fn keep_plan_at(&self, account: AccountId, planned: Planned, made: Instant) -> String {
        let id = planned.plan.plan_id.clone();
        self.keep_at(id, account, Kept::Backup(Box::new(planned)), made)
    }

    /// Keeps a restore plan for the destination `account` until it is
    /// started or too old, and returns its ID.
    pub fn keep_restore_plan(&self, account: AccountId, planned: PlannedRestore) -> String {
        let id = planned.plan.plan_id.clone();
        self.keep_at(id, account, Kept::Restore(Box::new(planned)), Instant::now())
    }

    fn keep_at(&self, id: String, account: AccountId, planned: Kept, made: Instant) -> String {
        let mut inner = self.lock();
        inner
            .plans
            .retain(|_, kept| made.saturating_duration_since(kept.made) <= PLAN_LIFETIME);
        while inner.plans.len() >= MAX_PLANS {
            let Some(oldest) = inner
                .plans
                .iter()
                .min_by_key(|(_, kept)| kept.made)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            inner.plans.remove(&oldest);
        }
        inner.plans.insert(id.clone(), Reviewed { account, planned, made });
        id
    }

    /// Takes the plan `plan_id` out, for the account it was made for.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::PlanExpired`] if there is no such plan (it was used,
    /// dropped, or MailSave was restarted) or it is older than
    /// [`PLAN_LIFETIME`].
    pub fn take_plan(&self, plan_id: &str) -> Result<(AccountId, Planned), AppError> {
        self.take_plan_at(plan_id, Instant::now())
    }

    fn take_plan_at(&self, plan_id: &str, now: Instant) -> Result<(AccountId, Planned), AppError> {
        match self.take_at(plan_id, now)? {
            (account, Kept::Backup(planned)) => Ok((account, *planned)),
            (_, Kept::Restore(_)) => Err(gone()),
        }
    }

    /// Takes the restore plan `plan_id` out, for the destination account
    /// it was made for.
    ///
    /// # Errors
    ///
    /// As [`Runner::take_plan`].
    pub fn take_restore_plan(&self, plan_id: &str) -> Result<(AccountId, PlannedRestore), AppError> {
        match self.take_at(plan_id, Instant::now())? {
            (account, Kept::Restore(planned)) => Ok((account, *planned)),
            (_, Kept::Backup(_)) => Err(gone()),
        }
    }

    fn take_at(&self, plan_id: &str, now: Instant) -> Result<(AccountId, Kept), AppError> {
        let kept = self.lock().plans.remove(plan_id).ok_or_else(gone)?;
        if now.saturating_duration_since(kept.made) > PLAN_LIFETIME {
            return Err(AppError::new(
                ErrorCode::PlanExpired,
                format!(
                    "This plan was made more than {} minutes ago, so the mailbox may have changed.",
                    PLAN_LIFETIME.as_secs() / 60
                ),
            ));
        }
        Ok((kept.account, kept.planned))
    }

    /// Records that this window runs `job`, stopped through `stop`.
    pub fn started(&self, job: JobId, state: JobState, stop: StopSignal) {
        self.lock().running.insert(job, Running { stop, state });
    }

    /// Records the state `job` reported last.
    pub fn moved(&self, job: JobId, state: JobState) {
        if let Some(running) = self.lock().running.get_mut(&job) {
            running.state = state;
        }
    }

    /// Records that this window no longer runs `job`.
    pub fn ended(&self, job: JobId) {
        self.lock().running.remove(&job);
    }

    /// True if this window is running `job`.
    #[must_use]
    pub fn runs(&self, job: JobId) -> bool {
        self.lock().running.contains_key(&job)
    }

    /// Raises the stop signal of `job` if this window runs it. Returns false
    /// if it does not (it may be another program's, or have just ended).
    pub fn signal(&self, job: JobId, stop: Stop) -> bool {
        match self.lock().running.get(&job) {
            Some(running) => {
                match stop {
                    Stop::Pause => running.stop.request_pause(),
                    Stop::Cancel => running.stop.request_cancel(),
                    Stop::Now => running.stop.stop_now(),
                }
                true
            }
            None => false,
        }
    }

    /// How many jobs this window is running or has queued.
    #[must_use]
    pub fn running(&self) -> usize {
        self.lock().running.len()
    }
}

/// The error for a plan that is not kept (any more).
fn gone() -> AppError {
    AppError::new(
        ErrorCode::PlanExpired,
        "This plan is no longer available: it was already started, or MailSave was restarted since.",
    )
}

impl Work for Runner {
    fn busy(&self) -> bool {
        self.running() > 0
    }

    /// Pauses each running job at its next safe boundary. A job that is
    /// still waiting for its turn is cancelled instead, because a waiting
    /// job has copied nothing and would otherwise start the moment the
    /// running one lets go of the lock. Waits until nothing runs.
    fn pause_at_safe_boundary(&self, timeout: Duration) -> bool {
        {
            let inner = self.lock();
            for running in inner.running.values() {
                match running.state {
                    JobState::Draft | JobState::Planning | JobState::Ready | JobState::Queued => {
                        running.stop.request_cancel();
                    }
                    _ => running.stop.request_pause(),
                }
            }
        }
        let until = Instant::now() + timeout;
        loop {
            if !self.busy() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl HeldLocks for Runner {
    fn release_before_install(&self) {
        // The application lock and the archive writer lock belong to the
        // job threads and are given back when a job ends, which the update
        // waited for. Nothing else is held.
        log::info!(
            "{} jobs still running in this window before the installer starts",
            self.running()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailsave_core::backup::{
        AccountSnapshot, BackupLimits, BackupPlan, FolderSelection, PlanEstimate, SecurityUsed, StopRequest,
    };
    use mailsave_core::connection::CommandReport;

    fn planned(id: &str) -> Planned {
        Planned {
            plan: BackupPlan {
                plan_version: 1,
                plan_id: id.into(),
                created_at: "2026-12-19T10:00:00Z".into(),
                account: AccountSnapshot {
                    id: "a".into(),
                    name: "A".into(),
                    host: "h".into(),
                    port: 993,
                    username: "u".into(),
                    security_profile: "strict".into(),
                },
                security: SecurityUsed {
                    profile: "strict".into(),
                    transport: "implicit_tls".into(),
                    encrypted: true,
                    tls_version: None,
                    cipher_suite: None,
                },
                archive_path: "/a.mailarc".into(),
                archive_exists: false,
                selection: FolderSelection::AllSelectable,
                limits: BackupLimits::default(),
                capabilities: vec![],
                folders: vec![],
                skipped_folders: vec![],
                estimate: PlanEstimate {
                    is_estimate: true,
                    messages_on_server: 0,
                    messages_already_archived: 0,
                    messages_to_fetch: 0,
                    bytes_to_fetch: 0,
                    messages_without_size: 0,
                    messages_over_limit: 0,
                    free_disk_bytes: None,
                    disk_space: "unknown".into(),
                },
                warnings: vec![],
            },
            commands: CommandReport {
                sent: vec![],
                read_only: true,
                violations: vec![],
            },
            quirks: vec![],
        }
    }

    #[test]
    fn a_plan_is_used_once_and_only_while_it_is_fresh() {
        let runner = Runner::new();
        let account = AccountId::new_random();
        let id = runner.keep_plan(account, planned("p1"));
        assert_eq!(id, "p1");
        let (for_account, plan) = runner.take_plan("p1").unwrap();
        assert_eq!((for_account, plan.plan.plan_id.as_str()), (account, "p1"));
        assert_eq!(
            runner.take_plan("p1").unwrap_err().code,
            ErrorCode::PlanExpired,
            "used once"
        );
        assert_eq!(runner.take_plan("never").unwrap_err().code, ErrorCode::PlanExpired);

        let start = Instant::now();
        runner.keep_plan_at(account, planned("old"), start);
        let late = start + PLAN_LIFETIME + Duration::from_secs(1);
        let error = runner.take_plan_at("old", late).unwrap_err();
        assert_eq!(error.code, ErrorCode::PlanExpired);
        assert!(error.message.contains("30 minutes"), "{}", error.message);
    }

    #[test]
    fn old_plans_are_dropped_and_the_oldest_goes_first_when_full() {
        let runner = Runner::new();
        let account = AccountId::new_random();
        let start = Instant::now();
        runner.keep_plan_at(account, planned("stale"), start);
        for n in 0..MAX_PLANS {
            let at = start + PLAN_LIFETIME + Duration::from_secs(1 + n as u64);
            runner.keep_plan_at(account, planned(&format!("p{n}")), at);
        }
        assert!(format!("{runner:?}").contains(&format!("plans: {MAX_PLANS}")));
        let later = start + PLAN_LIFETIME + Duration::from_secs(100);
        runner.keep_plan_at(account, planned("newest"), later);
        assert!(runner.take_plan_at("stale", later).is_err(), "too old, dropped");
        assert!(runner.take_plan_at("p0", later).is_err(), "the oldest made room");
        assert!(runner.take_plan_at("p1", later).is_ok());
        assert!(runner.take_plan_at("newest", later).is_ok());
    }

    #[test]
    fn a_running_job_can_be_signalled_until_it_ends() {
        let runner = Runner::new();
        let job = JobId::new_random();
        let stop = StopSignal::new();
        assert!(!runner.signal(job, Stop::Pause), "not ours yet");
        runner.started(job, JobState::Running, stop.clone());
        assert!(runner.runs(job) && runner.busy());
        assert!(runner.signal(job, Stop::Pause));
        assert_eq!(stop.requested(), StopRequest::Pause);
        assert!(runner.signal(job, Stop::Cancel));
        assert_eq!(stop.requested(), StopRequest::Cancel);
        assert!(runner.signal(job, Stop::Now));
        runner.moved(job, JobState::Cancelling);
        runner.ended(job);
        assert!(!runner.runs(job) && !runner.busy());
        runner.moved(job, JobState::Cancelled);
        assert!(runner.next_revision() < runner.next_revision());
    }

    #[test]
    fn an_update_pauses_running_jobs_and_cancels_waiting_ones() {
        let runner = Runner::new();
        let (running, waiting) = (JobId::new_random(), JobId::new_random());
        let (pause, cancel) = (StopSignal::new(), StopSignal::new());
        runner.started(running, JobState::Running, pause.clone());
        runner.started(waiting, JobState::Queued, cancel.clone());
        assert!(
            !runner.pause_at_safe_boundary(Duration::from_millis(60)),
            "nothing ended"
        );
        assert_eq!(pause.requested(), StopRequest::Pause);
        assert_eq!(cancel.requested(), StopRequest::Cancel);
        let ender = runner.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            ender.ended(running);
            ender.ended(waiting);
        });
        assert!(runner.pause_at_safe_boundary(Duration::from_secs(5)));
        worker.join().unwrap();
        runner.release_before_install();
    }
}
