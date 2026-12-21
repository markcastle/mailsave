//! The restore plan: what a restore will do, written down before it does
//! anything.
//!
//! A plan is made by reading the archive and looking at the destination
//! without changing it ([`super::planner`]). It is what the person
//! reviews, what `--dry-run` prints, and what the job stores (PL-1): the
//! archive and both account identities (no secrets), the security in use,
//! the folder selection and mapping, the captured inventory, the policies
//! and the limits.
//!
//! # What "captured inventory" means here
//!
//! An archive only grows. For each folder the plan records the highest
//! archive UID at planning time; the run restores the messages up to it.
//! Mail a later backup adds belongs to the next restore (RR-1, RR-2).
//!
//! # What the counts are
//!
//! Estimates (PL-3). The plan knows how many archived messages are in
//! scope and how many of them an earlier restore already put at this
//! destination. How many of the rest are already there by some other
//! route is only found by comparing content, which the run does folder by
//! folder before it writes.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::accounts::Account;
use crate::backup::{AccountSnapshot, SecurityUsed};
use crate::clock::Timestamp;

use super::mapping::{ExplicitMap, MappingConflict};

/// The version of the plan document. A stored plan of another version is
/// not run.
pub const RESTORE_PLAN_VERSION: u32 = 1;

/// The archived account a restore reads from. It is described by what the
/// archive recorded; the source server is not contacted (journey 4.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ArchivedSource {
    /// The account's ID at the time of the backup.
    pub id: String,
    /// Its label.
    pub name: String,
    /// Its server.
    pub host: String,
    /// Its port.
    pub port: u16,
    /// Its user name.
    pub username: String,
}

/// What the person chose (PL-1, PL-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestorePolicies {
    /// The folders asked for by name. Empty means every archived folder,
    /// minus Trash and Junk unless included below.
    pub folders: Vec<String>,
    /// Restore the Trash folder too.
    pub include_trash: bool,
    /// Restore the Junk folder too.
    pub include_junk: bool,
    /// Restore messages that were marked `\Deleted` when backed up. The
    /// mark itself is never set at a destination (IM-10).
    pub include_deleted: bool,
    /// Restore only messages that were still on the source at the last
    /// backup. By default every preserved message is restored.
    pub only_present: bool,
    /// Put everything under this new top-level folder.
    pub root: Option<String>,
    /// Explicit folder rules, as given.
    pub map: Vec<ExplicitMap>,
    /// Whether folder roles pre-fill the mapping (IM-12).
    pub use_roles: bool,
    /// Flag sync (FS-1): on a rerun, bring the flags of messages MailSave
    /// itself added in line with the archive's. Never touches a message
    /// that was already there, one whose flags somebody changed at the
    /// destination, or `\\Deleted`. A plan stored before this existed
    /// reads as "off".
    #[serde(default)]
    pub sync_flags: bool,
}

impl Default for RestorePolicies {
    /// The defaults of PL-5: every folder but Trash and Junk, no
    /// `\Deleted` messages, every preserved message, roles pre-fill the
    /// mapping.
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            include_trash: false,
            include_junk: false,
            include_deleted: false,
            only_present: false,
            root: None,
            map: Vec::new(),
            use_roles: true,
            sync_flags: false,
        }
    }
}

/// One archived folder and where it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlannedRestoreFolder {
    /// The archived folder's exact name, in hex.
    pub source_wire_name_hex: String,
    /// Its name for people.
    pub source_display_name: String,
    /// The archive's own UIDVALIDITY for the folder.
    pub source_uid_validity: u32,
    /// The highest archive UID at planning time: the captured inventory.
    pub source_highest_uid: u32,
    /// The destination folder's exact name, in hex.
    pub destination_wire_name_hex: String,
    /// Its name for people.
    pub destination_display_name: String,
    /// Whether the destination folder exists already. If not, it is
    /// created when the plan is run, never before.
    pub destination_exists: bool,
    /// How the destination was chosen: `explicit`, `role`, `name` and so
    /// on.
    pub mapped_by: String,
    /// The destination folder's UIDVALIDITY when the plan was made.
    pub destination_epoch: Option<u32>,
    /// Messages in the destination folder when the plan was made.
    pub destination_messages: u64,
    /// Archived messages in scope.
    pub messages: u64,
    /// Their bytes.
    pub bytes: u64,
    /// Of those, the ones an earlier restore already put there, as far as
    /// MailSave's own record goes.
    pub already_restored: u64,
    /// Left out because they were marked `\Deleted` when backed up.
    pub skipped_deleted: u64,
    /// Left out because they were gone from the source at the last backup
    /// and only present ones were asked for.
    pub skipped_not_present: u64,
    /// In scope but larger than the destination accepts.
    pub over_limit: u64,
    /// Restored earlier by MailSave and no longer in the destination
    /// folder: they are copied again (MT-7).
    #[serde(default)]
    pub to_copy_again: u64,
    /// Added earlier by MailSave, with other flags in the archive now
    /// than MailSave set: candidates for flag sync, if it is on (FS-1).
    /// Those whose flags were changed at the destination are skipped when
    /// the plan is run, so this is an upper limit.
    #[serde(default)]
    pub flags_to_sync: u64,
}

/// An archived folder that is not restored, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UnselectedFolder {
    /// Its name for people.
    pub display_name: String,
    /// `trash`, `junk`, `all_mail` or `not_selected`.
    pub reason: String,
    /// How many messages it holds.
    pub messages: u64,
}

/// The plan's totals. All of them are estimates.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestoreEstimate {
    /// Always true: see the module notes.
    pub is_estimate: bool,
    /// Archived messages in scope.
    pub messages_in_scope: u64,
    /// Their bytes.
    pub bytes_in_scope: u64,
    /// Already restored by an earlier run, by MailSave's record.
    pub already_restored: u64,
    /// The most that can be added: in scope minus already restored.
    /// Messages found at the destination by content reduce it further.
    pub messages_to_add_at_most: u64,
    /// Messages already in the destination folders that are used.
    pub destination_messages: u64,
    /// Destination folders that will be created.
    pub folders_to_create: u64,
    /// In-scope messages over the destination's size limit.
    pub over_limit: u64,
    /// Restored earlier and gone from the destination since: copied again.
    #[serde(default)]
    pub to_copy_again: u64,
    /// Messages whose flags a flag sync would look at (an upper limit).
    #[serde(default)]
    pub flags_to_sync: u64,
}

/// Something the person should know before running the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestoreWarning {
    /// A stable identifier.
    pub code: String,
    /// The warning, as a sentence.
    pub message: String,
}

/// The plan of one restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RestorePlan {
    /// [`RESTORE_PLAN_VERSION`].
    pub plan_version: u32,
    /// The plan's own ID.
    pub plan_id: String,
    /// When it was made, RFC 3339.
    pub created_at: String,
    /// Where the archive is.
    pub archive_path: String,
    /// The archive's ID. A run refuses another archive at the same path.
    pub archive_id: String,
    /// The archived account that is restored.
    pub source: ArchivedSource,
    /// The destination account, without secrets.
    pub destination: AccountSnapshot,
    /// The security of the connection the plan was made over (SEC-5).
    pub security: SecurityUsed,
    /// The destination's capabilities, upper case.
    pub capabilities: Vec<String>,
    /// The destination's hierarchy delimiter.
    pub destination_delimiter: Option<char>,
    /// What the person chose.
    pub policies: RestorePolicies,
    /// The largest message the destination says it accepts
    /// (`APPENDLIMIT`), if it says.
    pub append_limit: Option<u64>,
    /// The largest message MailSave handles in memory.
    pub max_message_bytes: u64,
    /// What "verified" will mean at this destination, in words (VF-2).
    pub verification_target: String,
    /// The folders, in the order they are restored.
    pub folders: Vec<PlannedRestoreFolder>,
    /// Archived folders that are not restored.
    pub unselected_folders: Vec<UnselectedFolder>,
    /// Mappings that need an explicit decision. A plan with any does not
    /// run (acceptance test A24).
    pub conflicts: Vec<MappingConflict>,
    /// The totals.
    pub estimate: RestoreEstimate,
    /// Things to know.
    pub warnings: Vec<RestoreWarning>,
}

/// Why a stored plan may not be run as it is (PL-4).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RestorePlanStale {
    /// The stored text is not a plan this version understands.
    #[error("the stored plan cannot be read: {reason}")]
    Unreadable {
        /// What is wrong with it.
        reason: String,
    },
    /// The destination account was edited since.
    #[error("the destination account changed since the plan was made: {difference}")]
    AccountChanged {
        /// What differs.
        difference: String,
    },
    /// The plan is older than allowed.
    #[error("the plan is {hours} hours old")]
    TooOld {
        /// Its age.
        hours: u64,
    },
    /// The folder at the archive's path is another archive now.
    #[error("the archive at that place is not the one the plan was made for")]
    ArchiveChanged,
    /// The plan has folder mappings that were never settled.
    #[error("{count} folder mapping(s) need a decision first")]
    Conflicts {
        /// How many.
        count: usize,
    },
}

impl RestorePlan {
    /// The plan as JSON, for storing with the job and for `--json`.
    ///
    /// # Errors
    ///
    /// Only if serialisation itself fails, which plain data does not.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Reads a stored plan.
    ///
    /// # Errors
    ///
    /// [`RestorePlanStale::Unreadable`] for text that is not a plan of
    /// this version.
    pub fn from_json(text: &str) -> Result<Self, RestorePlanStale> {
        let plan: Self = serde_json::from_str(text).map_err(|error| RestorePlanStale::Unreadable {
            reason: error.to_string(),
        })?;
        if plan.plan_version != RESTORE_PLAN_VERSION {
            return Err(RestorePlanStale::Unreadable {
                reason: format!(
                    "it is version {} and this MailSave runs version {RESTORE_PLAN_VERSION}",
                    plan.plan_version
                ),
            });
        }
        Ok(plan)
    }

    /// Checks that the plan may still be run (PL-4): no open conflicts,
    /// the destination account is the one it was made for, and it is not
    /// older than `max_age`.
    ///
    /// # Errors
    ///
    /// The first reason it may not.
    pub fn check_fresh(
        &self,
        destination: &Account,
        now: Timestamp,
        max_age: Duration,
    ) -> Result<(), RestorePlanStale> {
        if !self.conflicts.is_empty() {
            return Err(RestorePlanStale::Conflicts {
                count: self.conflicts.len(),
            });
        }
        if let Some(difference) = self.destination.difference_from(destination) {
            return Err(RestorePlanStale::AccountChanged { difference });
        }
        let created = Timestamp::parse_rfc3339(&self.created_at).map_err(|error| RestorePlanStale::Unreadable {
            reason: error.to_string(),
        })?;
        let age = u64::try_from(now.unix_seconds().saturating_sub(created.unix_seconds())).unwrap_or(0);
        if age > max_age.as_secs() {
            return Err(RestorePlanStale::TooOld { hours: age / 3600 });
        }
        Ok(())
    }

    /// True if the plan was made over a connection that does not protect
    /// the password well.
    #[must_use]
    pub fn uses_weak_security(&self) -> bool {
        !self.security.encrypted || self.security.profile == "legacy_tls"
    }

    /// True if the destination announces `UIDPLUS`, so each `APPEND`
    /// answers with the new message's UID.
    #[must_use]
    pub fn has_uidplus(&self) -> bool {
        self.capabilities.iter().any(|name| name == "UIDPLUS")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::accounts::{Account, AuthMode, NewAccount, SecretStorage};
    use crate::ids::AccountId;
    use crate::security::SecurityProfile;

    pub(crate) fn destination() -> Account {
        Account::new(NewAccount {
            id: AccountId::new_random(),
            display_name: "New home".into(),
            email_label: None,
            host: "imap.new.test".into(),
            port: None,
            security: SecurityProfile::default(),
            username: "ada".into(),
            auth: AuthMode::Password,
            secret: SecretStorage::SessionOnly,
        })
        .unwrap()
    }

    pub(crate) fn sample(destination: &Account) -> RestorePlan {
        RestorePlan {
            plan_version: RESTORE_PLAN_VERSION,
            plan_id: "p-1".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            archive_path: "/tmp/a.mailarc".into(),
            archive_id: crate::ids::ArchiveId::new_random().to_string(),
            source: ArchivedSource {
                id: AccountId::new_random().to_string(),
                name: "Old home".into(),
                host: "imap.old.test".into(),
                port: 993,
                username: "ada".into(),
            },
            destination: AccountSnapshot::of(destination),
            security: SecurityUsed {
                profile: "modern".into(),
                transport: "implicit_tls".into(),
                encrypted: true,
                tls_version: Some("TLSv1.3".into()),
                cipher_suite: None,
            },
            capabilities: vec!["IMAP4REV1".into(), "UIDPLUS".into()],
            destination_delimiter: Some('/'),
            policies: RestorePolicies::default(),
            append_limit: None,
            max_message_bytes: 1 << 26,
            verification_target: "exact".into(),
            folders: vec![PlannedRestoreFolder {
                source_wire_name_hex: crate::hex::encode(b"INBOX"),
                source_display_name: "INBOX".into(),
                source_uid_validity: 1,
                source_highest_uid: 3,
                destination_wire_name_hex: crate::hex::encode(b"INBOX"),
                destination_display_name: "INBOX".into(),
                destination_exists: true,
                mapped_by: "inbox".into(),
                destination_epoch: Some(7),
                destination_messages: 0,
                messages: 3,
                bytes: 300,
                already_restored: 0,
                skipped_deleted: 0,
                skipped_not_present: 0,
                over_limit: 0,
                to_copy_again: 0,
                flags_to_sync: 0,
            }],
            unselected_folders: vec![],
            conflicts: vec![],
            estimate: RestoreEstimate {
                is_estimate: true,
                messages_in_scope: 3,
                bytes_in_scope: 300,
                messages_to_add_at_most: 3,
                ..RestoreEstimate::default()
            },
            warnings: vec![],
        }
    }

    #[test]
    fn a_plan_round_trips_through_json_and_other_versions_are_refused() {
        let account = destination();
        let plan = sample(&account);
        let json = plan.to_json().unwrap();
        assert!(json.contains("\"planVersion\":1") && json.contains("\"messagesToAddAtMost\":3"));
        assert!(!json.to_lowercase().contains("password"));
        assert_eq!(RestorePlan::from_json(&json).unwrap(), plan);
        let other = json.replace("\"planVersion\":1", "\"planVersion\":2");
        assert!(matches!(
            RestorePlan::from_json(&other),
            Err(RestorePlanStale::Unreadable { .. })
        ));
        assert!(RestorePlan::from_json("{").is_err());
        assert!(plan.has_uidplus() && !plan.uses_weak_security());
    }

    #[test]
    fn freshness_checks_conflicts_the_account_and_the_age() {
        let account = destination();
        let mut plan = sample(&account);
        let made = Timestamp::parse_rfc3339(&plan.created_at).unwrap();
        let day = Duration::from_secs(24 * 3600);
        assert_eq!(plan.check_fresh(&account, made, day), Ok(()));
        let later = Timestamp::from_unix_seconds(made.unix_seconds() + 25 * 3600).unwrap();
        assert_eq!(
            plan.check_fresh(&account, later, day),
            Err(RestorePlanStale::TooOld { hours: 25 })
        );
        let other = destination();
        assert!(matches!(
            plan.check_fresh(&other, made, day),
            Err(RestorePlanStale::AccountChanged { .. })
        ));
        plan.conflicts.push(MappingConflict {
            kind: super::super::mapping::ConflictKind::TwoIntoOne,
            folders: vec!["a".into(), "b".into()],
            message: "x".into(),
        });
        assert_eq!(
            plan.check_fresh(&account, made, day),
            Err(RestorePlanStale::Conflicts { count: 1 })
        );
        plan.created_at = "never".into();
        plan.conflicts.clear();
        assert!(matches!(
            plan.check_fresh(&account, made, day),
            Err(RestorePlanStale::Unreadable { .. })
        ));
        plan.security.encrypted = false;
        assert!(plan.uses_weak_security());
    }
}
