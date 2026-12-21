//! Making a backup plan: read the account, read the archive, write nothing.
//!
//! [`plan_backup`] is the whole of a dry run (PL-2). It signs in, lists the
//! folders, and for every selected folder opens it read-only, lists its
//! UIDs and asks for the announced sizes of the messages the archive does
//! not hold yet. Metadata is requested in batches and only summed, so the
//! memory needed does not grow with the folder beyond its list of UIDs
//! (four bytes each).
//!
//! If the archive already exists it is read through a read-only handle to
//! learn which messages are already there. Nothing is created: no archive
//! directory, no index row, no journal line.
//!
//! A folder whose inventory cannot be read is left out of the plan and
//! listed with the reason; the others are still planned (LG-2).

use std::path::Path;

use crate::accounts::Account;
use crate::archive::{ArchiveReader, FolderWireName};
use crate::clock::Clock;
use crate::connection::{CommandReport, QuirkCount};
use crate::ids::{SourceEpoch, SourceUid};
use crate::imap::{MailboxReader, RemoteFolder, RoleSource};

use super::control::{StopRequest, StopSignal};
use super::engine::{BackupError, BackupOptions};
use super::link::{Link, ReadFailure, RunFailure};
use super::plan::{
    AccountSnapshot, BackupLimits, BackupPlan, FolderSelection, PLAN_VERSION, PlanEstimate, PlanWarning, PlannedFolder,
    SkippedFolder, judge_disk_space,
};
use super::retry::{FailureClass, TimeSource};
use super::source::SourceConnector;
use super::uids::{UidSet, contains_sorted};

/// What to plan.
#[derive(Debug, Clone)]
pub struct PlanRequest<'a> {
    /// The account to back up.
    pub account: &'a Account,
    /// The archive directory, existing or not.
    pub archive_path: &'a Path,
    /// Which folders.
    pub selection: FolderSelection,
    /// The limits the run will keep.
    pub limits: BackupLimits,
}

/// A finished plan with the record of the session that made it.
#[derive(Debug, Clone)]
pub struct Planned {
    /// The plan.
    pub plan: BackupPlan,
    /// The commands the planning session sent. Reading commands only.
    pub commands: CommandReport,
    /// Server oddities met while planning.
    pub quirks: Vec<QuirkCount>,
}

/// Free space on the volume that will hold `path`: asked of the nearest
/// directory that exists, since the archive itself may not exist yet.
#[must_use]
pub fn free_disk_bytes(path: &Path) -> Option<u64> {
    let absolute = std::path::absolute(path).ok()?;
    absolute
        .ancestors()
        .find(|candidate| candidate.is_dir())
        .and_then(|existing| fs4::available_space(existing).ok())
}

fn stopped_or(failure: ReadFailure) -> Result<String, BackupError> {
    match failure {
        ReadFailure::Stopped => Err(BackupError::Stopped),
        ReadFailure::Fatal(failure) | ReadFailure::Unfetchable(failure) => Err(BackupError::Source(failure)),
        ReadFailure::Operation(error) => Ok(error.to_string()),
        ReadFailure::EpochChanged => Ok("the server renumbered the folder while it was being read".to_owned()),
    }
}

/// Decides which listed folders the plan covers.
fn select<'f>(
    listed: &'f [RemoteFolder],
    selection: &FolderSelection,
) -> Result<(Vec<&'f RemoteFolder>, Vec<SkippedFolder>), BackupError> {
    let mut skipped = Vec::new();
    let skip = |folder: &RemoteFolder, reason: &str| SkippedFolder {
        display_name: folder.display_name.clone(),
        reason: reason.to_owned(),
        detail: None,
    };
    let chosen: Vec<&RemoteFolder> = match selection {
        FolderSelection::AllSelectable => listed.iter().collect(),
        FolderSelection::Named(names) => {
            let is_named = |folder: &RemoteFolder, name: &String| {
                folder.display_name == *name || folder.wire_name.as_bytes() == name.as_bytes()
            };
            let missing: Vec<String> = names
                .iter()
                .filter(|name| !listed.iter().any(|folder| is_named(folder, name)))
                .cloned()
                .collect();
            if !missing.is_empty() {
                return Err(BackupError::FoldersNotFound { names: missing });
            }
            listed
                .iter()
                .filter(|folder| {
                    let named = names.iter().any(|name| is_named(folder, name));
                    if !named {
                        skipped.push(skip(folder, "not_selected"));
                    }
                    named
                })
                .collect()
        }
    };
    let mut selected = Vec::new();
    for folder in chosen {
        if folder.selectable {
            selected.push(folder);
        } else {
            // A parent that only groups other folders holds no mail and
            // must not be opened (IM-8).
            skipped.push(skip(folder, "not_selectable"));
        }
    }
    Ok((selected, skipped))
}

/// The UIDs of `uids` the archive already holds for this folder and epoch.
fn known_uids(
    archive: Option<&dyn ArchiveReader>,
    account: &Account,
    wire_name: &FolderWireName,
    epoch: Option<SourceEpoch>,
) -> Result<Vec<SourceUid>, BackupError> {
    let (Some(archive), Some(epoch)) = (archive, epoch) else {
        return Ok(Vec::new());
    };
    match archive.folder_by_wire_name(account.id(), wire_name)? {
        Some(folder) => Ok(archive.known_source_uids(folder.id, epoch)?),
        None => Ok(Vec::new()),
    }
}

/// Makes a backup plan. Sends only reading commands and writes nothing
/// (PL-2).
///
/// `archive` is a read-only view of the archive if it already exists; it
/// is asked which messages it holds, in short index reads.
///
/// # Errors
///
/// - [`BackupError::Source`] if the account cannot be reached or signed in
///   to, or its folders cannot be listed.
/// - [`BackupError::FoldersNotFound`] if a named folder does not exist.
/// - [`BackupError::Stopped`] if a stop was asked for.
/// - [`BackupError::Archive`] if the existing archive cannot be read.
pub async fn plan_backup<C, T>(
    connector: &mut C,
    time: &mut T,
    clock: &dyn Clock,
    stop: &StopSignal,
    options: &BackupOptions,
    request: &PlanRequest<'_>,
    archive: Option<&dyn ArchiveReader>,
) -> Result<Planned, BackupError>
where
    C: SourceConnector,
    T: TimeSource,
{
    let mut link = Link::new(connector, time, stop, options.retry, options.keepalive_after);
    let outcome = plan_with(&mut link, clock, stop, request, archive).await;
    link.close().await;
    let commands = link.commands();
    let quirks = link.quirks();
    if !commands.read_only {
        // Cannot happen unless MailSave has a bug; never hide it (A22).
        return Err(BackupError::Source(RunFailure {
            class: FailureClass::Protocol,
            code: "source_rule_broken".to_owned(),
            message: format!(
                "MailSave sent a command that could change the mailbox ({}). This is a bug in MailSave.",
                commands.violations.join(", ")
            ),
            remedy: "Please report it. Nothing further was sent.".to_owned(),
        }));
    }
    Ok(Planned {
        plan: outcome?,
        commands,
        quirks,
    })
}

async fn plan_with<C, T>(
    link: &mut Link<'_, C, T>,
    clock: &dyn Clock,
    stop: &StopSignal,
    request: &PlanRequest<'_>,
    archive: Option<&dyn ArchiveReader>,
) -> Result<BackupPlan, BackupError>
where
    C: SourceConnector,
    T: TimeSource,
{
    let listing = match link
        .read(async |session: &mut C::Session| session.list_folders().await)
        .await
    {
        Ok(listing) => listing,
        Err(failure) => {
            let detail = stopped_or(failure)?;
            return Err(BackupError::Source(RunFailure {
                class: FailureClass::Protocol,
                code: "folder_list_failed".to_owned(),
                message: format!("The folders could not be listed: {detail}"),
                remedy: "Test the account's connection, then try again.".to_owned(),
            }));
        }
    };
    let (selected, mut skipped) = select(&listing.folders, &request.selection)?;
    let limit = request.limits.effective_max_message_bytes();
    let mut folders = Vec::with_capacity(selected.len());

    for folder in selected {
        if stop.requested() != StopRequest::None {
            return Err(BackupError::Stopped);
        }
        let planned = plan_folder(link, request, archive, folder, limit).await;
        link.leave_folder();
        match planned {
            Ok(planned) => folders.push(planned),
            Err(failure) => skipped.push(SkippedFolder {
                display_name: folder.display_name.clone(),
                reason: "failed".to_owned(),
                detail: Some(stopped_or(failure?)?),
            }),
        }
    }

    let sum = |field: fn(&PlannedFolder) -> u64| folders.iter().map(field).sum::<u64>();
    let bytes_to_fetch = sum(|folder| folder.bytes_to_fetch);
    let free_disk_bytes = free_disk_bytes(request.archive_path);
    let estimate = PlanEstimate {
        is_estimate: true,
        messages_on_server: sum(|folder| folder.uid_count),
        messages_already_archived: sum(|folder| folder.already_archived),
        messages_to_fetch: sum(|folder| folder.messages_to_fetch),
        bytes_to_fetch,
        messages_without_size: sum(|folder| folder.messages_without_size),
        messages_over_limit: sum(|folder| folder.messages_over_limit),
        free_disk_bytes,
        // A run with a byte budget pauses at the budget, so that is all
        // the room it needs.
        disk_space: judge_disk_space(request.limits.bytes_one_run_stores(bytes_to_fetch), free_disk_bytes).to_owned(),
    };
    let account = AccountSnapshot::of(request.account);
    let security = link.security().cloned().ok_or_else(|| {
        BackupError::Source(RunFailure {
            class: FailureClass::Network,
            code: "connection_lost".to_owned(),
            message: "No connection to the mail server was made.".to_owned(),
            remedy: "Test the account's connection, then try again.".to_owned(),
        })
    })?;
    let mut plan = BackupPlan {
        plan_version: PLAN_VERSION,
        plan_id: uuid::Uuid::new_v4().to_string(),
        created_at: clock.now().to_rfc3339(),
        account,
        security,
        archive_path: request.archive_path.to_string_lossy().into_owned(),
        archive_exists: archive.is_some(),
        selection: request.selection.clone(),
        limits: request.limits,
        capabilities: link.capabilities().to_vec(),
        folders,
        skipped_folders: skipped,
        estimate,
        warnings: Vec::new(),
    };
    plan.warnings = warnings_for(&plan, request.account);
    Ok(plan)
}

/// The result of planning one folder: the folder, or why it was left out.
/// The outer error ends the whole planning.
type FolderPlan = Result<PlannedFolder, Result<ReadFailure, BackupError>>;

async fn plan_folder<C, T>(
    link: &mut Link<'_, C, T>,
    request: &PlanRequest<'_>,
    archive: Option<&dyn ArchiveReader>,
    folder: &RemoteFolder,
    limit: u64,
) -> FolderPlan
where
    C: SourceConnector,
    T: TimeSource,
{
    let examined = link.open_folder(&folder.wire_name, None).await.map_err(Ok)?;
    let uids = link
        .read(async |session: &mut C::Session| session.list_uids().await)
        .await
        .map_err(Ok)?;
    let known = known_uids(archive, request.account, &folder.wire_name, examined.uid_validity).map_err(Err)?;
    let new: Vec<SourceUid> = uids
        .iter()
        .copied()
        .filter(|uid| !contains_sorted(&known, *uid))
        .collect();

    let (mut bytes, mut without_size, mut over_limit, mut largest) = (0u64, 0u64, 0u64, 0u64);
    for batch in new.chunks(request.limits.batch()) {
        let described = link
            .read(async |session: &mut C::Session| session.fetch_metadata(batch).await)
            .await
            .map_err(Ok)?;
        // A message the server did not describe has no announced size.
        without_size += (batch.len() - described.len().min(batch.len())) as u64;
        for message in described {
            match message.announced_size {
                Some(size) => {
                    bytes = bytes.saturating_add(size);
                    largest = largest.max(size);
                    if size > limit {
                        over_limit += 1;
                    }
                }
                None => without_size += 1,
            }
        }
    }
    let set = UidSet::from_uids(&uids);
    let archive_folder = folder.to_new_folder();
    Ok(PlannedFolder {
        wire_name_hex: folder.wire_name.to_hex(),
        display_name: folder.display_name.clone(),
        delimiter: folder.delimiter,
        attributes: archive_folder.attributes.to_vec(),
        special_use: folder
            .role
            .filter(|role| role.source != RoleSource::NameHeuristic)
            .map(|role| role.role.as_str().to_owned()),
        epoch: examined.uid_validity.map(SourceEpoch::get),
        read_only_confirmed: examined.read_only,
        uids: set.to_text(),
        uid_count: set.len(),
        already_archived: (uids.len() - new.len()) as u64,
        messages_to_fetch: new.len() as u64,
        bytes_to_fetch: bytes,
        messages_without_size: without_size,
        messages_over_limit: over_limit,
        largest_announced_bytes: largest,
    })
}

/// What the person should read before running the plan.
fn warnings_for(plan: &BackupPlan, account: &Account) -> Vec<PlanWarning> {
    let mut warnings = Vec::new();
    let mut warn = |code: &str, message: String| {
        warnings.push(PlanWarning {
            code: code.to_owned(),
            message,
        });
    };
    if plan.estimate.disk_space == "low" {
        warn(
            "low_disk_space",
            format!(
                "The disk that holds the archive has about {} bytes free and this backup is estimated to need {} \
                 bytes plus room for its index. Free some space or choose another place for the archive.",
                plan.estimate.free_disk_bytes.unwrap_or(0),
                plan.limits.bytes_one_run_stores(plan.estimate.bytes_to_fetch)
            ),
        );
    }
    if plan.estimate.disk_space == "unknown" {
        warn(
            "disk_space_unknown",
            "MailSave could not find out how much free space the archive's disk has.".to_owned(),
        );
    }
    if plan.estimate.messages_over_limit > 0 {
        warn(
            "messages_over_limit",
            format!(
                "{} messages are announced as larger than the per-message limit of {} bytes. They will be reported \
                 as failed unless you raise the limit.",
                plan.estimate.messages_over_limit,
                plan.limits.effective_max_message_bytes()
            ),
        );
    }
    if let Some(exposure) = account.security().exposure() {
        warn(
            "weak_security",
            format!(
                "This account uses the {} profile. {}",
                account.security().kind(),
                exposure.statement()
            ),
        );
    }
    let unconfirmed = plan.folders.iter().filter(|folder| !folder.read_only_confirmed).count();
    if unconfirmed > 0 {
        warn(
            "read_only_not_confirmed",
            format!(
                "The server did not confirm that {unconfirmed} folders were opened read-only. MailSave opens \
                 folders with a command that cannot change them, so the backup continues."
            ),
        );
    }
    let failed = plan
        .skipped_folders
        .iter()
        .filter(|folder| folder.reason == "failed")
        .count();
    if failed > 0 {
        warn(
            "folders_unreadable",
            format!("{failed} folders could not be read and are not part of this backup."),
        );
    }
    warnings
}
