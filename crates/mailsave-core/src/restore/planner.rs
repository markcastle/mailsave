//! Planning a restore: read the archive, look at the destination, change
//! nothing.
//!
//! [`plan_restore`] is the dry run (PL-2). It opens nothing for writing:
//! the archive is read through [`ArchiveReader`], and the destination is
//! only listed and asked for folder status. It ends by checking its own
//! command record, and fails if a `CREATE` or an `APPEND` is in it.
//!
//! The source server is never contacted: everything about the source
//! comes from the archive (journey 4.3, acceptance test A03).

use std::collections::HashSet;
use std::path::Path;

use crate::accounts::Account;
use crate::archive::SourcePresence;
use crate::archive::{ArchiveError, ArchiveReader, ArchivedAccount, Flags, FolderRecord, FolderWireName, SpecialUse};
use crate::backup::link::{Link, ReadFailure};
use crate::backup::{
    AccountSnapshot, FailureClass, RetryPolicy, RunFailure, SourceConnector, StopRequest, StopSignal, TimeSource,
};
use crate::clock::Clock;
use crate::connection::{CommandReport, QuirkCount};
use crate::ids::LocalUid;
use crate::imap::{DESTINATION_WRITE_VERBS, FolderListing, MailboxReader, NameEncoding, display_name};
use crate::persistence::{MappingOrigin, PersistenceError, Relationship, TransferStore};

use super::engine::flags_to_send;
use super::mapping::{DestinationFolder, DestinationLayout, FolderMapping, MappingRules, SourceFolder, map_folders};
use super::matching::same_flags;
use super::plan::{
    ArchivedSource, PlannedRestoreFolder, RESTORE_PLAN_VERSION, RestoreEstimate, RestorePlan, RestorePlanStale,
    RestorePolicies, RestoreWarning, UnselectedFolder,
};

/// How many archived messages are read from the index at a time.
pub(crate) const ARCHIVE_PAGE: u32 = 500;

/// Why a restore could not be planned or started.
#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    /// The destination could not be reached, signed in to or listed.
    #[error("{} {}", .0.message, .0.remedy)]
    Destination(RunFailure),
    /// The archive could not be read.
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    /// MailSave's own record of earlier restores could not be read.
    #[error(transparent)]
    Storage(#[from] PersistenceError),
    /// The archive holds no account.
    #[error("this archive holds no mail yet. Back up an account into it first")]
    EmptyArchive,
    /// The archive holds several accounts and none was named.
    #[error("this archive holds {} accounts ({}). Say which one to restore with --account", names.len(), names.join(", "))]
    AccountNotChosen {
        /// The accounts in the archive, by label.
        names: Vec<String>,
    },
    /// The named account is not in the archive.
    #[error("this archive has no account named \"{name}\". It holds: {}", known.join(", "))]
    AccountNotInArchive {
        /// The name that was asked for.
        name: String,
        /// The accounts in the archive, by label.
        known: Vec<String>,
    },
    /// A folder that was asked for by name is not in the archive.
    #[error("the archive has no folder named {}. Run `mailsave archives show` to see the folders it has", names.join(", "))]
    FoldersNotFound {
        /// The names that matched nothing.
        names: Vec<String>,
    },
    /// A stop was asked for before the work was done.
    #[error("stopped at your request")]
    Stopped,
    /// The stored plan may not be run as it is (PL-4).
    #[error("{0}. Make a new plan")]
    PlanStale(#[from] RestorePlanStale),
}

/// What to plan.
#[derive(Debug, Clone)]
pub struct RestoreRequest<'a> {
    /// Where the archive is, for the plan's record.
    pub archive_path: &'a Path,
    /// Which archived account to restore, by label, user name or ID.
    /// `None` is fine for an archive with one account.
    pub archived_account: Option<&'a str>,
    /// The destination account.
    pub destination: &'a Account,
    /// What the person chose.
    pub policies: RestorePolicies,
    /// The largest message MailSave handles in memory.
    pub max_message_bytes: u64,
}

/// A plan and the record of making it.
#[derive(Debug, Clone)]
pub struct PlannedRestore {
    /// The plan.
    pub plan: RestorePlan,
    /// The commands that planning sent to the destination.
    pub commands: CommandReport,
    /// Server oddities met while planning.
    pub quirks: Vec<QuirkCount>,
}

/// Finds the archived account a request means.
///
/// # Errors
///
/// [`RestoreError::EmptyArchive`], [`RestoreError::AccountNotChosen`] or
/// [`RestoreError::AccountNotInArchive`].
pub fn choose_archived_account(
    archive: &dyn ArchiveReader,
    wanted: Option<&str>,
) -> Result<ArchivedAccount, RestoreError> {
    let mut accounts = archive.accounts()?;
    let names = |accounts: &[ArchivedAccount]| accounts.iter().map(|account| account.label().to_owned()).collect();
    match wanted {
        None if accounts.is_empty() => Err(RestoreError::EmptyArchive),
        None if accounts.len() > 1 => Err(RestoreError::AccountNotChosen {
            names: names(&accounts),
        }),
        None => Ok(accounts.remove(0)),
        Some(name) => {
            let found = accounts.iter().position(|account| {
                account.label().eq_ignore_ascii_case(name)
                    || account.username().eq_ignore_ascii_case(name)
                    || account.id().to_string() == name
            });
            match found {
                Some(index) => Ok(accounts.remove(index)),
                None => Err(RestoreError::AccountNotInArchive {
                    name: name.to_owned(),
                    known: names(&accounts),
                }),
            }
        }
    }
}

/// The role a folder is left out for by default (PL-5), if any. A role
/// the source server declared decides; without one, the usual top-level
/// names do.
fn left_out_role(folder: &FolderRecord) -> Option<SpecialUse> {
    if let Some(role) = folder.special_use {
        return matches!(role, SpecialUse::Trash | SpecialUse::Junk | SpecialUse::All).then_some(role);
    }
    let name = folder.display_name.to_lowercase();
    const TRASH: [&str; 4] = ["trash", "deleted items", "deleted messages", "bin"];
    const JUNK: [&str; 5] = ["junk", "spam", "junk e-mail", "junk email", "bulk mail"];
    if TRASH.contains(&name.as_str()) {
        Some(SpecialUse::Trash)
    } else if JUNK.contains(&name.as_str()) {
        Some(SpecialUse::Junk)
    } else {
        None
    }
}

/// Splits the archived folders into those restored and those left out.
fn select(
    archive: &dyn ArchiveReader,
    all: Vec<FolderRecord>,
    policies: &RestorePolicies,
) -> Result<(Vec<FolderRecord>, Vec<UnselectedFolder>), RestoreError> {
    let unknown: Vec<String> = policies
        .folders
        .iter()
        .filter(|name| !all.iter().any(|folder| &folder.display_name == *name))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(RestoreError::FoldersNotFound { names: unknown });
    }
    let mut selected = Vec::new();
    let mut unselected = Vec::new();
    for folder in all {
        let reason = if policies.folders.is_empty() {
            match left_out_role(&folder) {
                Some(SpecialUse::Trash) if !policies.include_trash => Some("trash"),
                Some(SpecialUse::Junk) if !policies.include_junk => Some("junk"),
                // Gmail's "All Mail" holds a second copy of everything.
                Some(SpecialUse::All) => Some("all_mail"),
                _ => None,
            }
        } else if policies.folders.contains(&folder.display_name) {
            None
        } else {
            Some("not_selected")
        };
        match reason {
            None => selected.push(folder),
            Some(reason) => unselected.push(UnselectedFolder {
                messages: archive.folder_totals(folder.id)?.messages,
                display_name: folder.display_name,
                reason: reason.to_owned(),
            }),
        }
    }
    Ok((selected, unselected))
}

/// The destination's folders in the form the mapping rules take.
pub(crate) fn layout_of(listing: &FolderListing) -> DestinationLayout {
    let folders: Vec<DestinationFolder> = listing
        .folders
        .iter()
        .map(|folder| DestinationFolder {
            wire_name: folder.wire_name.clone(),
            display_name: folder.display_name.clone(),
            selectable: folder.selectable,
            no_inferiors: folder
                .attributes
                .iter()
                .any(|a| a.eq_ignore_ascii_case("\\Noinferiors")),
            role: folder.role.map(|role| role.role),
        })
        .collect();
    let personal = listing.namespaces.as_ref().and_then(|all| all.personal.first());
    let delimiter = personal
        .and_then(|entry| entry.delimiter)
        .or_else(|| listing.folders.iter().find_map(|folder| folder.delimiter));
    let personal_prefix = personal.map(|entry| display_name(&entry.prefix).0).unwrap_or_default();
    DestinationLayout {
        folders,
        delimiter,
        personal_prefix,
    }
}

/// True if this archived message is restored under `policies`; otherwise
/// the reason it is left out.
pub(crate) fn in_scope(
    flags: &crate::archive::Flags,
    presence: SourcePresence,
    policies: &RestorePolicies,
) -> Result<(), &'static str> {
    if !policies.include_deleted && flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Deleted")) {
        Err("deleted")
    } else if policies.only_present && presence != SourcePresence::Present {
        Err("not_present")
    } else {
        Ok(())
    }
}

/// The `APPENDLIMIT=<n>` capability, if announced with a number.
fn append_limit(capabilities: &[String]) -> Option<u64> {
    capabilities
        .iter()
        .find_map(|name| name.strip_prefix("APPENDLIMIT=")?.parse().ok())
}

fn destination_failure(code: &str, message: String) -> RestoreError {
    RestoreError::Destination(RunFailure {
        class: FailureClass::Protocol,
        code: code.to_owned(),
        message,
        remedy: "Test the destination account's connection, then try again.".to_owned(),
    })
}

fn read_failed(failure: ReadFailure, what: &str) -> RestoreError {
    match failure {
        ReadFailure::Stopped => RestoreError::Stopped,
        ReadFailure::Fatal(failure) | ReadFailure::Unfetchable(failure) => RestoreError::Destination(failure),
        ReadFailure::Operation(error) => destination_failure("destination_read_failed", format!("{what}: {error}.")),
        ReadFailure::EpochChanged => destination_failure(
            "destination_read_failed",
            format!("{what}: the folder was replaced while it was being read."),
        ),
    }
}

/// What planning needs besides the request.
pub struct PlanParts<'a, C, T> {
    /// Opens sessions to the destination.
    pub connector: &'a mut C,
    /// Waits and jitter.
    pub time: &'a mut T,
    /// Wall-clock time, for the plan's date.
    pub clock: &'a dyn Clock,
    /// Stop requests.
    pub stop: &'a StopSignal,
    /// Retries while reading the destination.
    pub retry: RetryPolicy,
    /// How long a session may sit idle before a `NOOP`.
    pub keepalive_after: std::time::Duration,
}

/// Makes the plan of a restore. Sends nothing that changes the
/// destination (PL-2).
///
/// # Errors
///
/// [`RestoreError`] if the archive cannot be read, the request names
/// something the archive does not have, or the destination cannot be
/// listed. Mapping problems are not errors: they are in the plan's
/// `conflicts`, for the person to settle.
pub async fn plan_restore<C, T>(
    parts: PlanParts<'_, C, T>,
    request: &RestoreRequest<'_>,
    archive: &dyn ArchiveReader,
    transfers: &TransferStore<'_>,
) -> Result<PlannedRestore, RestoreError>
where
    C: SourceConnector,
    T: TimeSource,
{
    let mut link = Link::new(
        parts.connector,
        parts.time,
        parts.stop,
        parts.retry,
        parts.keepalive_after,
    );
    let outcome = plan_with(&mut link, parts.clock, parts.stop, request, archive, transfers).await;
    link.close().await;
    let commands = link.commands();
    let quirks = link.quirks();
    let written: Vec<&str> = commands
        .sent
        .iter()
        .map(|entry| entry.command.as_str())
        .filter(|command| DESTINATION_WRITE_VERBS.contains(command))
        .collect();
    if !commands.read_only || !written.is_empty() {
        // Cannot happen unless MailSave has a bug; never hide it.
        return Err(RestoreError::Destination(RunFailure {
            class: FailureClass::Protocol,
            code: "dry_run_rule_broken".to_owned(),
            message: format!(
                "MailSave sent a command that changes a mailbox while only planning ({}). This is a bug in \
                 MailSave.",
                [written.join(", "), commands.violations.join(", ")].join(" ").trim()
            ),
            remedy: "Please report it. Nothing further was sent.".to_owned(),
        }));
    }
    Ok(PlannedRestore {
        plan: outcome?,
        commands,
        quirks,
    })
}

async fn plan_with<C, T>(
    link: &mut Link<'_, C, T>,
    clock: &dyn Clock,
    stop: &StopSignal,
    request: &RestoreRequest<'_>,
    archive: &dyn ArchiveReader,
    transfers: &TransferStore<'_>,
) -> Result<RestorePlan, RestoreError>
where
    C: SourceConnector,
    T: TimeSource,
{
    let source = choose_archived_account(archive, request.archived_account)?;
    let policies = &request.policies;
    let (selected, unselected) = select(archive, archive.folders(source.id())?, policies)?;

    let listing = link
        .read(async |session: &mut C::Session| session.list_folders().await)
        .await
        .map_err(|failure| read_failed(failure, "The destination's folders could not be listed"))?;
    let layout = layout_of(&listing);
    let capabilities = link.capabilities().to_vec();
    let limit = append_limit(&capabilities);
    let effective_limit = limit.map_or(request.max_message_bytes, |limit| limit.min(request.max_message_bytes));

    let sources: Vec<SourceFolder> = selected
        .iter()
        .map(|folder| SourceFolder {
            wire_name: folder.wire_name.clone(),
            display_name: folder.display_name.clone(),
            delimiter: folder.delimiter,
            role: folder.special_use,
            name_is_exact: display_name(folder.wire_name.as_bytes()).1 != NameEncoding::Undecodable,
        })
        .collect();
    let rules = MappingRules {
        root: policies.root.clone(),
        explicit: policies.map.clone(),
        use_roles: policies.use_roles,
    };
    let mapped = map_folders(&sources, &layout, &rules);

    let relationship = Relationship {
        archive: archive.manifest().archive_id(),
        source_account: source.id(),
        destination_account: request.destination.id(),
    };
    let mut folders = Vec::with_capacity(mapped.mappings.len());
    for mapping in &mapped.mappings {
        if stop.requested() != StopRequest::None {
            return Err(RestoreError::Stopped);
        }
        let folder = &selected[mapping.source_index];
        folders.push(
            plan_folder(
                link,
                archive,
                transfers,
                &relationship,
                folder,
                mapping,
                policies,
                effective_limit,
            )
            .await?,
        );
    }

    let sum = |field: fn(&PlannedRestoreFolder) -> u64| folders.iter().map(field).sum::<u64>();
    let estimate = RestoreEstimate {
        is_estimate: true,
        messages_in_scope: sum(|folder| folder.messages),
        bytes_in_scope: sum(|folder| folder.bytes),
        already_restored: sum(|folder| folder.already_restored),
        messages_to_add_at_most: sum(|folder| folder.messages.saturating_sub(folder.already_restored)),
        destination_messages: sum(|folder| folder.destination_messages),
        folders_to_create: folders.iter().filter(|folder| !folder.destination_exists).count() as u64,
        over_limit: sum(|folder| folder.over_limit),
        to_copy_again: sum(|folder| folder.to_copy_again),
        flags_to_sync: sum(|folder| folder.flags_to_sync),
    };
    let security = link.security().cloned().ok_or_else(|| {
        RestoreError::Destination(RunFailure {
            class: FailureClass::Network,
            code: "connection_lost".to_owned(),
            message: "No connection to the destination was made.".to_owned(),
            remedy: "Test the destination account's connection, then try again.".to_owned(),
        })
    })?;
    let mut plan = RestorePlan {
        plan_version: RESTORE_PLAN_VERSION,
        plan_id: uuid::Uuid::new_v4().to_string(),
        created_at: clock.now().to_rfc3339(),
        archive_path: request.archive_path.to_string_lossy().into_owned(),
        archive_id: relationship.archive.to_string(),
        source: ArchivedSource {
            id: source.id().to_string(),
            name: source.label().to_owned(),
            host: source.host().to_owned(),
            port: source.port(),
            username: source.username().to_owned(),
        },
        destination: AccountSnapshot::of(request.destination),
        security,
        capabilities,
        destination_delimiter: layout.delimiter,
        policies: policies.clone(),
        append_limit: limit,
        max_message_bytes: request.max_message_bytes,
        verification_target: "Every added message is fetched back and compared: exact (the same bytes) where the \
                              server keeps them, otherwise equivalent (signature v1)."
            .to_owned(),
        folders,
        unselected_folders: unselected,
        conflicts: mapped.conflicts,
        estimate,
        warnings: Vec::new(),
    };
    plan.warnings = warnings_for(&plan);
    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
async fn plan_folder<C, T>(
    link: &mut Link<'_, C, T>,
    archive: &dyn ArchiveReader,
    transfers: &TransferStore<'_>,
    relationship: &Relationship,
    folder: &FolderRecord,
    mapping: &FolderMapping,
    policies: &RestorePolicies,
    limit: u64,
) -> Result<PlannedRestoreFolder, RestoreError>
where
    C: SourceConnector,
    T: TimeSource,
{
    let mut planned = PlannedRestoreFolder {
        source_wire_name_hex: folder.wire_name.to_hex(),
        source_display_name: folder.display_name.clone(),
        source_uid_validity: folder.local_uidvalidity.get(),
        source_highest_uid: 0,
        destination_wire_name_hex: mapping.destination_wire.to_hex(),
        destination_display_name: mapping.destination_display.clone(),
        destination_exists: mapping.exists,
        mapped_by: mapping.by.as_str().to_owned(),
        destination_epoch: None,
        destination_messages: 0,
        messages: 0,
        bytes: 0,
        already_restored: 0,
        skipped_deleted: 0,
        skipped_not_present: 0,
        over_limit: 0,
        to_copy_again: 0,
        flags_to_sync: 0,
    };
    if mapping.exists {
        let wire: &FolderWireName = &mapping.destination_wire;
        let status = link
            .read(async |session: &mut C::Session| session.folder_status(wire).await)
            .await
            .map_err(|failure| {
                read_failed(
                    failure,
                    &format!(
                        "The destination folder \"{}\" could not be looked at",
                        mapping.destination_display
                    ),
                )
            })?;
        planned.destination_epoch = status.uid_validity.map(crate::ids::SourceEpoch::get);
        planned.destination_messages = u64::from(status.messages.unwrap_or(0));
    }
    let known = transfers.mappings(
        relationship,
        folder.wire_name.as_bytes(),
        mapping.destination_wire.as_bytes(),
    )?;
    // A rerun: which of the messages MailSave put here are still here?
    // Only asked when there is earlier work to check (MT-7), and only by
    // reading: EXAMINE and a list of UIDs.
    let still_there: Option<HashSet<u32>> = if mapping.exists && !known.is_empty() {
        let wire: &FolderWireName = &mapping.destination_wire;
        let what = format!(
            "The destination folder \"{}\" could not be looked at",
            mapping.destination_display
        );
        let examined = link
            .open_folder(wire, None)
            .await
            .map_err(|failure| read_failed(failure, &what))?;
        let uids = if examined.exists == Some(0) {
            Vec::new()
        } else {
            link.read(async |session: &mut C::Session| session.list_uids().await)
                .await
                .map_err(|failure| read_failed(failure, &what))?
        };
        link.leave_folder();
        Some(uids.into_iter().map(|uid| uid.get()).collect())
    } else {
        None
    };
    let mut after: Option<LocalUid> = None;
    loop {
        let page = archive.messages(folder.id, after, ARCHIVE_PAGE)?;
        let Some(last) = page.last() else { break };
        after = Some(last.local_uid);
        planned.source_highest_uid = last.local_uid.get();
        for message in &page {
            match in_scope(&message.flags, message.source_presence, policies) {
                Err("deleted") => planned.skipped_deleted += 1,
                Err(_) => planned.skipped_not_present += 1,
                Ok(()) => {
                    planned.messages += 1;
                    planned.bytes += message.byte_length;
                    if message.byte_length > limit {
                        planned.over_limit += 1;
                    }
                    let earlier = known
                        .get(&(folder.local_uidvalidity.get(), message.local_uid.get()))
                        .filter(|earlier| Some(earlier.epoch) == planned.destination_epoch);
                    let Some(earlier) = earlier else { continue };
                    if still_there.as_ref().is_some_and(|there| !there.contains(&earlier.uid)) {
                        planned.to_copy_again += 1;
                        continue;
                    }
                    planned.already_restored += 1;
                    if policies.sync_flags
                        && earlier.origin == MappingOrigin::Created
                        && flags_differ(earlier.flags_set.as_deref(), &message.flags)
                    {
                        planned.flags_to_sync += 1;
                    }
                }
            }
        }
    }
    Ok(planned)
}

/// True if the flags MailSave last set on a message it added (as stored
/// with the mapping) are not what the archive would have it send now.
/// A stored value that cannot be read counts as different: the run then
/// looks at the message itself.
pub(crate) fn flags_differ(set: Option<&str>, archived: &Flags) -> bool {
    match set.map(Flags::parse_text) {
        Some(Ok(set)) => !same_flags(&set, &flags_to_send(archived)),
        _ => true,
    }
}

fn warnings_for(plan: &RestorePlan) -> Vec<RestoreWarning> {
    let mut warnings = Vec::new();
    let mut warn = |code: &str, message: String| {
        warnings.push(RestoreWarning {
            code: code.to_owned(),
            message,
        });
    };
    if !plan.conflicts.is_empty() {
        warn(
            "mapping_needs_decisions",
            format!(
                "{} folder mapping(s) need a decision before this plan can run. Nothing is renamed, merged or \
                 flattened without one.",
                plan.conflicts.len()
            ),
        );
    }
    if plan.uses_weak_security() {
        warn(
            "weak_security",
            "The connection to the destination does not protect the password well.".to_owned(),
        );
    }
    if !plan.has_uidplus() {
        warn(
            "no_uidplus",
            "The destination does not say where it puts an added message (no UIDPLUS). MailSave finds each one \
             again by looking at the folder, which is slower, and cannot always tell its own message from one \
             another program added at the same moment."
                .to_owned(),
        );
    }
    if plan.estimate.over_limit > 0 {
        warn(
            "over_limit",
            format!(
                "{} message(s) are larger than the destination accepts and will be reported as failed.",
                plan.estimate.over_limit
            ),
        );
    }
    if plan.policies.include_deleted {
        warn(
            "deleted_included",
            "Messages that were marked as deleted are restored without that mark: MailSave never marks a message \
             as deleted at a destination."
                .to_owned(),
        );
    }
    if plan.source.host.eq_ignore_ascii_case(&plan.destination.host)
        && plan.source.username == plan.destination.username
    {
        warn(
            "same_mailbox",
            "The destination is the mailbox this archive was made from. Messages that are still there are found \
             by their content and not added again."
                .to_owned(),
        );
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_append_limit_is_read_from_the_capability_with_a_number() {
        let caps = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            append_limit(&caps(&["IMAP4REV1", "APPENDLIMIT=1048576"])),
            Some(1_048_576)
        );
        assert_eq!(append_limit(&caps(&["APPENDLIMIT"])), None);
        assert_eq!(append_limit(&caps(&["APPENDLIMIT=many"])), None);
    }

    #[test]
    fn deleted_and_vanished_messages_are_left_out_only_as_the_policies_say() {
        let deleted = crate::archive::Flags::new(["\\Seen", "\\deleted"]).unwrap();
        let plain = crate::archive::Flags::empty();
        let mut policies = RestorePolicies::default();
        assert_eq!(in_scope(&deleted, SourcePresence::Present, &policies), Err("deleted"));
        assert_eq!(in_scope(&plain, SourcePresence::Absent, &policies), Ok(()));
        policies.include_deleted = true;
        policies.only_present = true;
        assert_eq!(in_scope(&deleted, SourcePresence::Present, &policies), Ok(()));
        assert_eq!(in_scope(&plain, SourcePresence::Absent, &policies), Err("not_present"));
    }

    #[test]
    fn failures_to_read_the_destination_become_errors_a_person_can_act_on() {
        assert!(matches!(read_failed(ReadFailure::Stopped, "x"), RestoreError::Stopped));
        let text = read_failed(ReadFailure::EpochChanged, "The folder could not be read").to_string();
        assert!(text.contains("replaced") && text.contains("Test the destination"));
        let failure = RunFailure {
            class: FailureClass::Auth,
            code: "auth".into(),
            message: "No.".into(),
            remedy: "Fix.".into(),
        };
        assert_eq!(read_failed(ReadFailure::Fatal(failure), "x").to_string(), "No. Fix.");
    }
}
