//! Direct migration: from one account to another without keeping an
//! archive (journey 4.4, specification 9.7).
//!
//! # How it works
//!
//! A direct migration is the migration via archive, done a spoolful at a
//! time. The mail on its way sits in a *spool*: an app-managed directory in
//! the archive format, under MailSave's own data directory, that the person
//! never chooses and never has to look at.
//!
//! ```text
//!   round 1            round 2                  last round
//!   fetch  --> spool   fetch  --> spool   ...   fetch (the rest) --> spool
//!   deliver <-- spool  deliver <-- spool        deliver <-- spool
//!   remove delivered   remove delivered         remove delivered
//! ```
//!
//! - **Fetch** is an ordinary backup job into the spool, with a byte budget
//!   ([`BackupLimits::run_byte_budget`]): it pauses itself when the spool
//!   is full.
//! - **Deliver** is an ordinary restore job from the spool.
//! - **Remove** deletes the message files of everything that is safely at
//!   the destination. The spool's index stays, so the next fetch asks the
//!   source only for what it has not seen, and flag sync on a later run
//!   still knows what was sent.
//!
//! Because the two halves are the very jobs a migration via archive runs,
//! both modes give the same destination result (MG-2, acceptance test
//! A31), and every safety rule of backup and restore holds here unchanged:
//! the source is only read, the destination only gains messages, an upload
//! is never repeated on a guess.
//!
//! # When a message file is removed (SP-2)
//!
//! Only on positive evidence, taken from the transfer records and the plan
//! of the restore that just ran:
//!
//! - the message has a place at the destination on record, and if MailSave
//!   added it there, it was fetched back and checked; or
//! - the message is left out by the person's own choices (a folder that is
//!   not restored, a message marked deleted).
//!
//! A message that failed, whose upload has an unknown outcome, that was
//! accepted but not yet checked, or that was never reached keeps its file.
//! A file shared by several messages stays until every one of them may
//! lose it.
//!
//! # What it costs
//!
//! No backup results. A message that somebody later deletes at the
//! destination cannot be copied again from the spool, because its file is
//! gone; a rerun reports it as failed. Deleting the spool directory makes
//! the next run start over safely: it fetches everything again and finds
//! what is already at the destination by content, adding nothing twice.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::accounts::Account;
use crate::archive::spool::{self, SpoolSize};
use crate::archive::{ArchiveError, ArchiveReader, FsArchiveReader};
use crate::backup::planner::free_disk_bytes;
use crate::backup::{
    BackupLimits, BackupOutcome, BackupRequest, BackupService, FolderSelection, JobEvents, Runtime, ServiceError,
    SourceConnector, StopRequest, StopSignal, TimeSource,
};
use crate::ids::{AccountId, JobId, ObjectHash};
use crate::imap::MailboxWriter;
use crate::jobs::JobState;
use crate::persistence::{MappingOrigin, PersistenceError, Relationship, TransferStore};

use super::migration::backup_is_fit_to_restore;
use super::plan::{RestorePlan, RestorePolicies};
use super::planner::in_scope;
use super::report::RestoreCounts;
use super::service::{RestoreEvents, RestoreJobRequest, RestoreOutcome, RestoreService};

/// The directory under MailSave's data directory that holds spools.
pub const SPOOL_DIR: &str = "spool";

/// How much mail a spool holds at most unless the person says otherwise:
/// 2 GiB.
pub const DEFAULT_SPOOL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Free space a round leaves alone, for the spool's index and MailSave's
/// own records: 256 MiB.
pub const SPOOL_RESERVE_BYTES: u64 = 256 * 1024 * 1024;

/// How many messages are read from the spool's index at a time.
const PAGE: u32 = 1000;

/// The lowest verification level that counts as checked: the message was
/// seen at the destination with the expected date and flags (V2).
const CHECKED_LEVEL: u8 = 2;

/// Where the spool of a migration from `source` to `destination` lives.
/// One pair of accounts always uses the same spool, which is how a rerun
/// knows what was already moved.
#[must_use]
pub fn spool_path(data_dir: &Path, source: AccountId, destination: AccountId) -> PathBuf {
    data_dir
        .join(SPOOL_DIR)
        .join(format!("{source}-to-{destination}.mailarc"))
}

/// Forgets the spool of a migration from `source` to `destination`: the
/// directory is deleted, with whatever undelivered mail it holds. True if
/// there was one.
///
/// The next direct migration then starts over. It fetches everything
/// again and finds what is already at the destination by its content, so
/// nothing is added twice; only what is missing there is added. This is
/// the way to copy again a message that was deleted at the destination
/// after it was migrated.
///
/// # Errors
///
/// An I/O error if the directory exists and cannot be removed.
pub fn remove_spool(data_dir: &Path, source: AccountId, destination: AccountId) -> Result<bool, DirectError> {
    let path = spool_path(data_dir, source, destination);
    match std::fs::remove_dir_all(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(DirectError::Spool(ArchiveError::Io {
            action: "remove",
            path,
            source,
        })),
    }
}

/// What to migrate directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectRequest {
    /// The spool directory, from [`spool_path`].
    pub spool_path: PathBuf,
    /// Which folders of the source are fetched.
    pub selection: FolderSelection,
    /// The limits of the fetching half. Its byte budget is set here, from
    /// `spool_bytes` and the free space.
    pub limits: BackupLimits,
    /// What the person chose for the destination.
    pub policies: RestorePolicies,
    /// The most mail the spool holds at once, in bytes.
    pub spool_bytes: u64,
}

/// The services a direct migration is made of.
#[derive(Debug, Clone, Copy)]
pub struct DirectServices<'s, 'a> {
    /// Runs the fetching half.
    pub backups: &'s BackupService<'a>,
    /// Runs the delivering half.
    pub restores: &'s RestoreService<'a>,
    /// Says what is safely at the destination.
    pub transfers: &'s TransferStore<'a>,
}

/// The parts of the outside world a direct migration uses.
pub struct DirectParts<'r, S, D, T> {
    /// Opens sessions to the source.
    pub source: &'r mut S,
    /// Opens sessions to the destination.
    pub destination: &'r mut D,
    /// Waits and jitter.
    pub time: &'r mut T,
    /// The person's request to stop.
    pub stop: &'r StopSignal,
}

/// A step of a direct migration, for a front end to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectStep {
    /// Mail an earlier run left in the spool is about to be delivered.
    DeliveringLeftover,
    /// A round is about to fetch from the source.
    Fetching {
        /// The round, from 1.
        round: u32,
        /// The most this round stores, in bytes.
        budget_bytes: u64,
    },
    /// A round is about to deliver what it fetched.
    Delivering {
        /// The round, from 1.
        round: u32,
    },
    /// Delivered message files were removed from the spool.
    Removed {
        /// Files removed.
        messages: u64,
        /// Their bytes.
        bytes: u64,
        /// Files kept because their message is not safely delivered.
        kept_messages: u64,
    },
}

/// What a front end hears about a direct migration: everything its two
/// kinds of job say, and the steps in between.
pub trait DirectEvents: JobEvents + RestoreEvents {
    /// The migration moved on to another step.
    fn step(&mut self, _step: &DirectStep) {}
}

/// Why a direct migration stopped where it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectEnd {
    /// Everything the source gave was offered to the destination. The
    /// counts say what became of it.
    Finished,
    /// The fetching half ended early: paused, cancelled, failed or in
    /// need of attention. See [`DirectOutcome::last_fetch`].
    SourceStopped,
    /// The delivering half ended early. See
    /// [`DirectOutcome::last_delivery`]. What was fetched stays in the
    /// spool for the next run.
    DestinationStopped,
    /// The disk that holds the spool has too little free space for even
    /// one message of the largest size allowed.
    NoRoom {
        /// Free space found, in bytes.
        free_bytes: u64,
        /// What a round needs at least, in bytes.
        needed_bytes: u64,
    },
}

/// What the fetching half did, over every round.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FetchTotals {
    /// Messages fetched from the source.
    pub messages: u64,
    /// Their bytes.
    pub bytes: u64,
    /// Messages the source would not give, at the last look.
    pub failed: u64,
    /// Messages that were gone when asked for, at the last look.
    pub vanished: u64,
}

/// How a direct migration ended.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectOutcome {
    /// Why it stopped.
    pub end: DirectEnd,
    /// Rounds of fetching that ran.
    pub rounds: u32,
    /// What was fetched.
    pub fetched: FetchTotals,
    /// What became of the mail at the destination, over every round.
    pub delivered: RestoreCounts,
    /// Message files removed from the spool because they are delivered.
    pub removed: SpoolSizeReport,
    /// Message files still in the spool.
    pub kept: SpoolSizeReport,
    /// Commands that broke a promise, from every job's own record: one a
    /// source must never get (anything that is not reading), or one a
    /// destination must never get. Empty unless MailSave has a bug.
    pub violations: Vec<String>,
    /// The last fetching job.
    pub last_fetch: Option<BackupOutcome>,
    /// The last delivering job.
    pub last_delivery: Option<RestoreOutcome>,
    /// Every job this migration ran, in order.
    pub jobs: Vec<JobId>,
}

/// A number of message files and their size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpoolSizeReport {
    /// Message files.
    pub messages: u64,
    /// Their bytes.
    pub bytes: u64,
}

impl From<SpoolSize> for SpoolSizeReport {
    fn from(size: SpoolSize) -> Self {
        Self {
            messages: size.objects,
            bytes: size.bytes,
        }
    }
}

/// Why a direct migration could not go on. Mail that was delivered stays
/// delivered and on record; run the migration again once the cause is
/// dealt with.
#[derive(Debug, thiserror::Error)]
pub enum DirectError {
    /// MailSave's own job records could not be written.
    #[error(transparent)]
    Jobs(#[from] ServiceError),
    /// The spool could not be read or emptied.
    #[error("the spool of this migration could not be used: {0}")]
    Spool(#[from] ArchiveError),
    /// The record of what was delivered could not be read.
    #[error("the record of what was delivered could not be read: {0}")]
    Records(#[from] PersistenceError),
}

/// The byte budget of the next round: the spool size the person allowed,
/// lowered to what the disk has free beyond the reserve. `None` if that
/// is less than one message of the largest size allowed (SP-1).
///
/// Free space nobody could measure does not lower the budget.
#[must_use]
pub fn round_budget(spool_bytes: u64, free_bytes: Option<u64>, largest_message: u64) -> Option<u64> {
    let wanted = spool_bytes.max(1);
    match free_bytes {
        None => Some(wanted),
        Some(free) => {
            let room = free.saturating_sub(SPOOL_RESERVE_BYTES);
            (room >= largest_message.min(wanted)).then(|| wanted.min(room))
        }
    }
}

/// Adds one delivery's counts to the migration's.
///
/// A delivery looks at everything the spool's index holds, so its counts
/// overlap with those of the rounds before it. What a round *did* is
/// added up. What a round *found* is taken from the round that knows
/// best: the first for what was there before this migration began, the
/// latest for what is in scope, left out, failed or unresolved.
fn merge_delivery(total: &mut RestoreCounts, round: &RestoreCounts, first: bool) {
    let before = if first {
        round.already_restored
    } else {
        total.already_restored
    };
    let mut merged = *total;
    merged.add(round);
    merged.already_restored = before;
    merged.in_scope = round.in_scope;
    merged.skipped_deleted = round.skipped_deleted;
    merged.skipped_not_present = round.skipped_not_present;
    merged.failed = round.failed;
    merged.unresolved = round.unresolved;
    *total = merged;
}

/// The message files of the spool that may be removed after the restore
/// with `plan`, and how many must stay. See the module notes for the rule.
fn removable(
    spool: &dyn ArchiveReader,
    transfers: &TransferStore<'_>,
    plan: &RestorePlan,
    relationship: &Relationship,
) -> Result<HashSet<ObjectHash>, DirectError> {
    let mut settled: HashSet<ObjectHash> = HashSet::new();
    let mut owed: HashSet<ObjectHash> = HashSet::new();
    for folder in spool.folders(relationship.source_account)? {
        let wire_hex = folder.wire_name.to_hex();
        let planned = plan
            .folders
            .iter()
            .find(|planned| planned.source_wire_name_hex == wire_hex);
        let left_out = plan
            .unselected_folders
            .iter()
            .any(|unselected| unselected.display_name == folder.display_name);
        let mappings = match planned {
            Some(planned) => {
                let destination = crate::hex::decode(&planned.destination_wire_name_hex).unwrap_or_default();
                Some(transfers.mappings(relationship, folder.wire_name.as_bytes(), &destination)?)
            }
            None => None,
        };
        let validity = folder.local_uidvalidity.get();
        let mut after = None;
        loop {
            let page = spool.messages(folder.id, after, PAGE)?;
            let Some(last) = page.last() else { break };
            after = Some(last.local_uid);
            for message in &page {
                let delivered = mappings.as_ref().is_some_and(|mappings| {
                    in_scope(&message.flags, message.source_presence, &plan.policies).is_err()
                        || mappings
                            .get(&(validity, message.local_uid.get()))
                            .is_some_and(|mapping| {
                                mapping.object_hash == message.object_hash.to_hex()
                                    && (mapping.origin != MappingOrigin::Created
                                        || mapping.verification_level >= CHECKED_LEVEL)
                            })
                });
                if delivered || (planned.is_none() && left_out) {
                    settled.insert(message.object_hash);
                } else {
                    owed.insert(message.object_hash);
                }
            }
        }
    }
    settled.retain(|hash| !owed.contains(hash));
    Ok(settled)
}

/// One direct migration in progress.
struct Direct<'x, 's, 'a, S, D, T, E> {
    services: DirectServices<'s, 'a>,
    source: &'x Account,
    destination: &'x Account,
    request: &'x DirectRequest,
    parts: DirectParts<'x, S, D, T>,
    events: &'x mut E,
    outcome: DirectOutcome,
    deliveries: u32,
}

impl<S, D, T, E> Direct<'_, '_, '_, S, D, T, E>
where
    S: SourceConnector,
    D: SourceConnector,
    D::Session: MailboxWriter,
    T: TimeSource,
    E: DirectEvents,
{
    /// Delivers what the spool holds and removes what arrived safely.
    /// True if the delivery ran to its end.
    async fn deliver(&mut self) -> Result<bool, DirectError> {
        let request = RestoreJobRequest {
            archive_path: self.request.spool_path.clone(),
            archived_account: Some(self.source.id().to_string()),
            policies: self.request.policies.clone(),
            max_message_bytes: self.request.limits.effective_max_message_bytes(),
        };
        // Boxed: see the note on [`migrate_direct`] about the size of these futures.
        let delivered = Box::pin(self.services.restores.restore(
            self.destination,
            &request,
            Runtime {
                connector: &mut *self.parts.destination,
                time: &mut *self.parts.time,
                stop: self.parts.stop,
            },
            &mut *self.events,
        ))
        .await?;
        self.outcome.jobs.push(delivered.job.id);
        if let Some(report) = &delivered.report {
            self.outcome
                .violations
                .extend(report.commands.violations.iter().cloned());
            merge_delivery(&mut self.outcome.delivered, &report.totals, self.deliveries == 0);
            self.deliveries += 1;
        }
        if let Some(plan) = &delivered.plan {
            self.remove_delivered(plan)?;
        }
        let ran_to_its_end = matches!(
            delivered.job.state,
            JobState::Completed | JobState::CompletedWithWarnings
        );
        self.outcome.last_delivery = Some(delivered);
        Ok(ran_to_its_end)
    }

    fn remove_delivered(&mut self, plan: &RestorePlan) -> Result<(), DirectError> {
        let path = &self.request.spool_path;
        let removable = {
            let reader = FsArchiveReader::open(path)?;
            let relationship = Relationship {
                archive: reader.manifest().archive_id(),
                source_account: self.source.id(),
                destination_account: self.destination.id(),
            };
            removable(&reader, self.services.transfers, plan, &relationship)?
        };
        let removed = spool::remove_objects(path, &removable)?;
        let kept = spool::size(path)?;
        self.outcome.removed.messages += removed.objects;
        self.outcome.removed.bytes += removed.bytes;
        self.outcome.kept = kept.into();
        self.events.step(&DirectStep::Removed {
            messages: removed.objects,
            bytes: removed.bytes,
            kept_messages: kept.objects,
        });
        Ok(())
    }

    async fn run(&mut self) -> Result<DirectEnd, DirectError> {
        let path = self.request.spool_path.clone();
        self.outcome.kept = spool::size(&path)?.into();
        if self.outcome.kept.messages > 0 {
            // An earlier run was stopped between fetching and delivering,
            // or kept what it could not deliver. That goes first, so the
            // spool does not grow by a round on top of it.
            self.events.step(&DirectStep::DeliveringLeftover);
            if !self.deliver().await? {
                return Ok(DirectEnd::DestinationStopped);
            }
        }
        loop {
            let largest = self.request.limits.effective_max_message_bytes();
            let free = free_disk_bytes(&path);
            let Some(budget) = round_budget(self.request.spool_bytes, free, largest) else {
                return Ok(DirectEnd::NoRoom {
                    free_bytes: free.unwrap_or(0),
                    needed_bytes: largest.min(self.request.spool_bytes.max(1)) + SPOOL_RESERVE_BYTES,
                });
            };
            self.outcome.rounds += 1;
            let round = self.outcome.rounds;
            self.events.step(&DirectStep::Fetching {
                round,
                budget_bytes: budget,
            });
            // The round pauses itself through a signal of its own, so that
            // a full spool is not mistaken for the person asking to stop.
            let round_stop = self.parts.stop.child();
            let fetch = BackupRequest {
                archive_path: path.clone(),
                selection: self.request.selection.clone(),
                limits: BackupLimits {
                    run_byte_budget: Some(budget),
                    ..self.request.limits
                },
            };
            // Boxed: see the note on [`migrate_direct`] about the size of these futures.
            let fetched = Box::pin(self.services.backups.backup(
                self.source,
                &fetch,
                Runtime {
                    connector: &mut *self.parts.source,
                    time: &mut *self.parts.time,
                    stop: &round_stop,
                },
                &mut *self.events,
            ))
            .await?;
            self.outcome.jobs.push(fetched.job.id);
            let stored = fetched.report.as_ref().map(|report| report.totals);
            if let Some(report) = &fetched.report {
                self.outcome
                    .violations
                    .extend(report.commands.violations.iter().cloned());
            }
            if let Some(totals) = &stored {
                self.outcome.fetched.messages += totals.stored;
                self.outcome.fetched.bytes += totals.bytes_stored;
                self.outcome.fetched.failed = totals.failed;
                self.outcome.fetched.vanished = totals.vanished;
            }
            let asked_to_stop = self.parts.stop.requested() != StopRequest::None;
            let spool_full = fetched.job.state == JobState::Paused
                && !asked_to_stop
                && stored.is_some_and(|totals| totals.bytes_stored > 0);
            let all_fetched = fetched
                .report
                .as_ref()
                .is_some_and(|report| backup_is_fit_to_restore(report).is_ok());
            self.outcome.last_fetch = Some(fetched);
            if asked_to_stop || !(spool_full || all_fetched) {
                return Ok(DirectEnd::SourceStopped);
            }
            // A fetch that brought nothing new, right after what waited was
            // delivered: there is nothing to deliver that was not just tried.
            let nothing_new = stored.is_some_and(|totals| totals.stored + totals.rebound + totals.flags_updated == 0);
            if all_fetched && nothing_new && self.deliveries > 0 {
                return Ok(DirectEnd::Finished);
            }
            self.events.step(&DirectStep::Delivering { round });
            if !self.deliver().await? {
                return Ok(DirectEnd::DestinationStopped);
            }
            if all_fetched {
                return Ok(DirectEnd::Finished);
            }
        }
    }
}

/// Migrates `source` into `destination` without keeping an archive.
///
/// An end other than [`DirectEnd::Finished`] is an `Ok` outcome: the jobs
/// that ran say what happened, nothing delivered is lost, and running the
/// migration again continues it.
///
/// The future is not `Send` (see [`SourceConnector`]). Drive it on one
/// thread.
///
/// The backup and the restore inside are each a large future. They are kept
/// on the heap, so that this future stays small: held inline, the whole
/// migration overflowed the 1 MB stack of a Windows main thread.
///
/// # Errors
///
/// [`DirectError`] if MailSave's own records or the spool cannot be read
/// or written.
pub async fn migrate_direct<S, D, T, E>(
    services: DirectServices<'_, '_>,
    source: &Account,
    destination: &Account,
    request: &DirectRequest,
    parts: DirectParts<'_, S, D, T>,
    events: &mut E,
) -> Result<DirectOutcome, DirectError>
where
    S: SourceConnector,
    D: SourceConnector,
    D::Session: MailboxWriter,
    T: TimeSource,
    E: DirectEvents,
{
    if let Some(parent) = request.spool_path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| ArchiveError::Io {
            action: "create",
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut direct = Direct {
        services,
        source,
        destination,
        request,
        parts,
        events,
        outcome: DirectOutcome {
            end: DirectEnd::Finished,
            rounds: 0,
            fetched: FetchTotals::default(),
            delivered: RestoreCounts::default(),
            removed: SpoolSizeReport::default(),
            kept: SpoolSizeReport::default(),
            violations: Vec::new(),
            last_fetch: None,
            last_delivery: None,
            jobs: Vec::new(),
        },
        deliveries: 0,
    };
    direct.outcome.end = direct.run().await?;
    Ok(direct.outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_takes_what_the_person_allowed_or_what_the_disk_has() {
        const MIB: u64 = 1024 * 1024;
        // Plenty of room: the spool size.
        assert_eq!(round_budget(100 * MIB, Some(10_000 * MIB), 64 * MIB), Some(100 * MIB));
        // Less room than the spool size: what is free beyond the reserve.
        assert_eq!(
            round_budget(1000 * MIB, Some(SPOOL_RESERVE_BYTES + 300 * MIB), 64 * MIB),
            Some(300 * MIB)
        );
        // Not even room for one message of the largest size: no round.
        assert_eq!(
            round_budget(1000 * MIB, Some(SPOOL_RESERVE_BYTES + 63 * MIB), 64 * MIB),
            None
        );
        assert_eq!(round_budget(1000 * MIB, Some(0), 64 * MIB), None);
        // A spool smaller than the largest message is still usable: a run
        // stores the message that crosses the line.
        assert_eq!(
            round_budget(MIB, Some(SPOOL_RESERVE_BYTES + 2 * MIB), 64 * MIB),
            Some(MIB)
        );
        // Unknown free space does not stop a migration, and zero is not a
        // budget.
        assert_eq!(round_budget(5 * MIB, None, 64 * MIB), Some(5 * MIB));
        assert_eq!(round_budget(0, None, 64 * MIB), Some(1));
    }

    #[test]
    fn what_rounds_did_is_added_up_and_what_they_found_is_not_counted_twice() {
        let mut total = RestoreCounts::default();
        let first = RestoreCounts {
            in_scope: 5,
            added: 3,
            bytes_added: 300,
            already_restored: 2,
            verified_exact: 3,
            failed: 1,
            skipped_deleted: 1,
            ..RestoreCounts::default()
        };
        merge_delivery(&mut total, &first, true);
        assert_eq!(total, first);
        // The second round sees the first round's three as already there.
        let second = RestoreCounts {
            in_scope: 9,
            added: 4,
            bytes_added: 400,
            already_restored: 5,
            verified_exact: 4,
            failed: 0,
            skipped_deleted: 2,
            flags_updated: 1,
            ..RestoreCounts::default()
        };
        merge_delivery(&mut total, &second, false);
        assert_eq!(
            total,
            RestoreCounts {
                in_scope: 9,
                added: 7,
                bytes_added: 700,
                already_restored: 2,
                verified_exact: 7,
                failed: 0,
                skipped_deleted: 2,
                flags_updated: 1,
                ..RestoreCounts::default()
            }
        );
    }

    #[test]
    fn a_pair_of_accounts_always_has_the_same_spool() {
        let (from, to) = (AccountId::new_random(), AccountId::new_random());
        let path = spool_path(Path::new("/data"), from, to);
        assert_eq!(path, spool_path(Path::new("/data"), from, to));
        assert_ne!(path, spool_path(Path::new("/data"), to, from));
        assert!(path.starts_with("/data/spool"));
        assert!(path.to_string_lossy().ends_with(".mailarc"));
        assert_eq!(
            SpoolSizeReport::from(SpoolSize { objects: 2, bytes: 9 }),
            SpoolSizeReport { messages: 2, bytes: 9 }
        );
    }
}
