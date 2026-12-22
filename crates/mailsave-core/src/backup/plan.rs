//! The backup plan: what a run will do, decided before anything is written.
//!
//! Planning reads the account (folders, UIDs, announced sizes) and, if the
//! archive already exists, reads the archive to see what it holds. It
//! writes nothing anywhere: a dry run is exactly the planning step (PL-2).
//! The result is a [`BackupPlan`], stored as JSON with the job (PL-1).
//!
//! # What the plan fixes
//!
//! - **The account**, as a snapshot without secrets. A run re-checks it, so
//!   an account that was edited to point somewhere else never silently
//!   redirects a job to another mailbox (PL-4).
//! - **The folders**, with each one's UIDVALIDITY and the set of UIDs it
//!   held when the plan was made: the captured inventory (RR-1). A run
//!   fetches only messages in that set. Mail that arrives later belongs to
//!   the next run (specification 4.2).
//! - **The limits** the run will keep.
//!
//! # What is an estimate
//!
//! Everything in [`PlanEstimate`] (PL-3, UI-1). Message counts come from the
//! captured inventory and can change before the run. Byte counts come from
//! the sizes the server announced, which old servers get wrong (LG-4).
//!
//! # Default selection (PL-5)
//!
//! Every folder that can be opened, including Trash and Junk, with deleted
//! messages kept, and Gmail's `All Mail` included: mail with no label
//! exists nowhere else. A folder that only groups other folders is listed
//! as skipped, with the reason.

use serde::{Deserialize, Serialize};

use super::uids::UidSet;
use crate::accounts::Account;
use crate::clock::Timestamp;
use crate::imap::SessionOptions;

/// The version of the plan's JSON form. A stored plan with another version
/// is not run; the job needs a new plan.
pub const PLAN_VERSION: u32 = 1;

/// How many times its own size a message occupies in memory while it is
/// being fetched: the IMAP library holds the response and the message it
/// cuts out of it (measured in ADR 0001; specification RL-4).
pub const FETCH_BUFFER_MULTIPLE: u64 = 2;

/// The limits a backup keeps (RL-3, RL-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupLimits {
    /// The largest message that is fetched, in bytes (default 64 MiB). A
    /// larger one fails visibly with its size; it is never cut short.
    pub max_message_bytes: u64,
    /// The most message payload held in memory at once, in bytes (default
    /// 128 MiB), counted with [`FETCH_BUFFER_MULTIPLE`].
    pub in_flight_budget_bytes: u64,
    /// How many messages are described per metadata command (default 100).
    pub metadata_batch: usize,
    /// The most new mail one run stores, in bytes, before it pauses itself
    /// at the next message boundary. `None`, the default, is no limit. A
    /// direct migration sets it to the size of its spool; the message that
    /// crosses the line is still stored whole, so a run can end up over by
    /// less than one message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_byte_budget: Option<u64>,
}

impl Default for BackupLimits {
    fn default() -> Self {
        Self {
            max_message_bytes: SessionOptions::DEFAULT_MAX_MESSAGE_BYTES,
            in_flight_budget_bytes: 2 * SessionOptions::DEFAULT_MAX_MESSAGE_BYTES,
            metadata_batch: SessionOptions::DEFAULT_INVENTORY_BATCH,
            run_byte_budget: None,
        }
    }
}

impl BackupLimits {
    /// The per-message ceiling the run really uses: the configured ceiling,
    /// lowered if one message of that size, buffered as the library buffers
    /// it, would not fit in the in-flight budget. A backup fetches one
    /// message at a time, so this is the whole in-flight payload.
    #[must_use]
    pub fn effective_max_message_bytes(&self) -> u64 {
        self.max_message_bytes
            .min(self.in_flight_budget_bytes / FETCH_BUFFER_MULTIPLE)
    }

    /// The bytes one run is expected to put on disk: the whole estimate,
    /// or the run's budget where that is smaller.
    #[must_use]
    pub fn bytes_one_run_stores(&self, bytes_to_fetch: u64) -> u64 {
        self.run_byte_budget
            .map_or(bytes_to_fetch, |budget| bytes_to_fetch.min(budget))
    }

    /// The batch size, never zero.
    #[must_use]
    pub fn batch(&self) -> usize {
        self.metadata_batch.max(1)
    }
}

/// Which folders a backup covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "folders")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum FolderSelection {
    /// Every folder that can be opened (the default, PL-5).
    AllSelectable,
    /// Only these, by display name or exact server name. Their subfolders
    /// are not included unless named too.
    Named(Vec<String>),
}

/// An account as the plan saw it. No secrets (PL-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccountSnapshot {
    /// The account's ID.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// The server's host name.
    pub host: String,
    /// The server's port.
    pub port: u16,
    /// The user name used to sign in.
    pub username: String,
    /// The security profile: `strict`, `pinned`, `legacy_tls`,
    /// `legacy_tls_pinned` or `plaintext` (SEC-5).
    pub security_profile: String,
}

impl AccountSnapshot {
    /// Describes a saved account.
    #[must_use]
    pub fn of(account: &Account) -> Self {
        Self {
            id: account.id().to_string(),
            name: account.display_name().to_owned(),
            host: account.host().as_str().to_owned(),
            port: account.port(),
            username: account.username().to_owned(),
            security_profile: account.security().kind().as_str().to_owned(),
        }
    }

    /// What differs between this snapshot and the account as it is now, in
    /// words, or `None` if a run would reach the same mailbox the same way.
    /// The display name is not part of the identity.
    #[must_use]
    pub fn difference_from(&self, now: &Account) -> Option<String> {
        let current = Self::of(now);
        let mut changed = Vec::new();
        if self.id != current.id {
            changed.push("it is a different account");
        }
        if self.host != current.host || self.port != current.port {
            changed.push("the server");
        }
        if self.username != current.username {
            changed.push("the user name");
        }
        if self.security_profile != current.security_profile {
            changed.push("the security profile");
        }
        (!changed.is_empty()).then(|| changed.join(", "))
    }
}

/// The security a connection used, as stored in a plan or report (SEC-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SecurityUsed {
    /// The profile the connection was made with.
    pub profile: String,
    /// `implicit_tls`, `starttls` or `plaintext`.
    pub transport: String,
    /// False only on a Plaintext connection.
    pub encrypted: bool,
    /// For example "TLS 1.3"; absent without encryption.
    pub tls_version: Option<String>,
    /// The cipher suite's name; absent without encryption.
    pub cipher_suite: Option<String>,
}

impl From<&crate::connection::SecurityReport> for SecurityUsed {
    fn from(report: &crate::connection::SecurityReport) -> Self {
        Self {
            profile: report.profile.to_owned(),
            transport: report.transport.to_owned(),
            encrypted: report.encrypted,
            tls_version: report.tls_version.clone(),
            cipher_suite: report.cipher_suite.clone(),
        }
    }
}

/// One folder of a plan, with its captured inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedFolder {
    /// The folder's exact name on the server, as lowercase hex of its bytes.
    pub wire_name_hex: String,
    /// The folder's name for people.
    pub display_name: String,
    /// The hierarchy delimiter.
    pub delimiter: Option<char>,
    /// The folder's attributes as the server listed them.
    pub attributes: Vec<String>,
    /// The special-use role the server declared, if any.
    pub special_use: Option<String>,
    /// The folder's UIDVALIDITY when the plan was made, or `None` if the
    /// server sent none.
    pub epoch: Option<u32>,
    /// Whether the server confirmed the folder was opened read-only.
    pub read_only_confirmed: bool,
    /// The UIDs the folder held when the plan was made, as a UID set
    /// (`1:5000,5002`). This is the captured inventory (RR-1).
    pub uids: String,
    /// How many UIDs that is.
    pub uid_count: u64,
    /// How many of them the archive already holds.
    pub already_archived: u64,
    /// How many the run will fetch.
    pub messages_to_fetch: u64,
    /// The bytes of those, from the sizes the server announced. An
    /// estimate.
    pub bytes_to_fetch: u64,
    /// How many of those the server announced no size for.
    pub messages_without_size: u64,
    /// How many of those are announced as larger than the per-message
    /// limit. They will be tried, and fail with their size unless the
    /// server announced it wrongly.
    pub messages_over_limit: u64,
    /// The largest announced size among them.
    pub largest_announced_bytes: u64,
}

impl PlannedFolder {
    /// The captured UIDs as a set.
    ///
    /// # Errors
    ///
    /// `None` if the stored text is not a UID set, which means the plan was
    /// damaged or edited.
    #[must_use]
    pub fn uid_set(&self) -> Option<UidSet> {
        UidSet::parse(&self.uids)
    }
}

/// A folder the plan leaves out, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SkippedFolder {
    /// The folder's name for people.
    pub display_name: String,
    /// `not_selectable` (it only groups other folders), `not_selected`,
    /// or `failed` (its inventory could not be read).
    pub reason: String,
    /// The error, for `failed`.
    pub detail: Option<String>,
}

/// What the run is expected to involve. Every number here is an estimate
/// (PL-3, UI-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanEstimate {
    /// Always true. Present so that nothing downstream can show these
    /// numbers without the word "estimate" being available.
    pub is_estimate: bool,
    /// Messages on the server in the selected folders.
    pub messages_on_server: u64,
    /// Messages the archive already holds.
    pub messages_already_archived: u64,
    /// Messages the run will fetch.
    pub messages_to_fetch: u64,
    /// Their announced bytes.
    pub bytes_to_fetch: u64,
    /// How many of them have no announced size, so `bytesToFetch` is low
    /// by an unknown amount.
    pub messages_without_size: u64,
    /// How many are announced as larger than the per-message limit.
    pub messages_over_limit: u64,
    /// Free space on the volume that holds the archive, if it could be
    /// read.
    pub free_disk_bytes: Option<u64>,
    /// `ok`, `low` (less free space than the estimate needs, with a
    /// margin) or `unknown`.
    pub disk_space: String,
}

/// Something the person should read before running the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanWarning {
    /// A stable identifier, such as `low_disk_space` or `weak_security`.
    pub code: String,
    /// The warning in words.
    pub message: String,
}

/// A backup plan (PL-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPlan {
    /// The version of this JSON form.
    pub plan_version: u32,
    /// The plan's own ID.
    pub plan_id: String,
    /// When the plan was made, UTC.
    pub created_at: String,
    /// The account, without secrets.
    pub account: AccountSnapshot,
    /// The security the planning connection actually used.
    pub security: SecurityUsed,
    /// The archive directory the run writes to.
    pub archive_path: String,
    /// Whether that archive existed when the plan was made.
    pub archive_exists: bool,
    /// What was asked for.
    pub selection: FolderSelection,
    /// The limits the run keeps.
    pub limits: BackupLimits,
    /// The server's capabilities when the plan was made.
    pub capabilities: Vec<String>,
    /// The folders the run covers, in the server's order.
    pub folders: Vec<PlannedFolder>,
    /// The folders it leaves out, and why.
    pub skipped_folders: Vec<SkippedFolder>,
    /// The estimate.
    pub estimate: PlanEstimate,
    /// What the person should read first.
    pub warnings: Vec<PlanWarning>,
}

/// Why a stored plan may not be run as it is (PL-4).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanStale {
    /// The plan's JSON form is from another version of MailSave.
    #[error("the plan was made by another version of MailSave (form {found}; this version uses form {PLAN_VERSION})")]
    Version {
        /// The version found.
        found: u32,
    },
    /// The account was edited since the plan was made.
    #[error("the account was changed since the plan was made ({changed})")]
    AccountChanged {
        /// What changed.
        changed: String,
    },
    /// The plan is older than the allowed age.
    #[error("the plan is {age_hours} hours old and plans are used for at most {limit_hours} hours")]
    TooOld {
        /// The plan's age in whole hours.
        age_hours: u64,
        /// The limit in whole hours.
        limit_hours: u64,
    },
    /// The plan text could not be read.
    #[error("the stored plan cannot be read ({reason})")]
    Unreadable {
        /// What is wrong with it.
        reason: String,
    },
}

impl BackupPlan {
    /// The plan as JSON text, for the job record.
    ///
    /// # Errors
    ///
    /// Only if serialisation fails, which plain data does not.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Reads a plan back from the job record.
    ///
    /// # Errors
    ///
    /// [`PlanStale::Unreadable`] if the text is not a plan, and
    /// [`PlanStale::Version`] if it is one of another version.
    pub fn from_json(text: &str) -> Result<Self, PlanStale> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Probe {
            plan_version: u32,
        }
        let unreadable = |error: serde_json::Error| PlanStale::Unreadable {
            reason: error.to_string(),
        };
        let probe: Probe = serde_json::from_str(text).map_err(unreadable)?;
        if probe.plan_version != PLAN_VERSION {
            return Err(PlanStale::Version {
                found: probe.plan_version,
            });
        }
        serde_json::from_str(text).map_err(unreadable)
    }

    /// Checks, before a run, that the plan still describes the account as
    /// saved and is not too old (PL-4). UIDVALIDITY and capabilities are
    /// re-checked by the run itself, folder by folder, because only the
    /// server can answer those.
    ///
    /// # Errors
    ///
    /// The first reason the plan may not be run.
    pub fn check_fresh(
        &self,
        account: &Account,
        now: Timestamp,
        max_age: std::time::Duration,
    ) -> Result<(), PlanStale> {
        if let Some(changed) = self.account.difference_from(account) {
            return Err(PlanStale::AccountChanged { changed });
        }
        let created = Timestamp::parse_rfc3339(&self.created_at).map_err(|error| PlanStale::Unreadable {
            reason: error.to_string(),
        })?;
        let age = u64::try_from(now.unix_seconds().saturating_sub(created.unix_seconds())).unwrap_or(0);
        if age > max_age.as_secs() {
            return Err(PlanStale::TooOld {
                age_hours: age / 3600,
                limit_hours: max_age.as_secs() / 3600,
            });
        }
        Ok(())
    }

    /// Whether the security profile the plan was made with is a weak one
    /// (Legacy TLS or Plaintext), for the warning and the report (SEC-6).
    #[must_use]
    pub fn uses_weak_security(&self) -> bool {
        crate::security::SecurityProfileKind::parse(&self.account.security_profile)
            .is_ok_and(crate::security::SecurityProfileKind::is_weak)
    }
}

/// One folder of a plan, as a front end shows it before the person
/// confirms. Every count is from the captured inventory (PL-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanFolderSummary {
    /// The folder's name for people.
    pub display_name: String,
    /// The folder's special use (`trash`, `sent`...) when the server said
    /// so, never guessed from the name.
    pub special_use: Option<String>,
    /// Messages the server listed.
    pub messages_on_server: u64,
    /// Of those, how many the archive already holds.
    pub already_archived: u64,
    /// Messages this run would fetch.
    pub messages_to_fetch: u64,
    /// The sizes the server announced for them. An estimate.
    pub bytes_to_fetch: u64,
    /// Messages announced as larger than the per-message limit.
    pub messages_over_limit: u64,
    /// Messages the server gave no size for.
    pub messages_without_size: u64,
    /// False when the server did not confirm `[READ-ONLY]` on `EXAMINE`.
    pub read_only_confirmed: bool,
}

/// A plan as a front end shows it for review (PL-1, PL-3): what would be
/// backed up, the estimate, the warnings and the security the planning
/// connection used. It leaves out what only the engine needs (the UID sets
/// and capabilities), so it stays small for a mailbox of any size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanSummary {
    /// The plan's ID.
    pub plan_id: String,
    /// When the plan was made, UTC.
    pub created_at: String,
    /// The account, without secrets.
    pub account: AccountSnapshot,
    /// The security the planning connection actually used.
    pub security: SecurityUsed,
    /// True for Legacy TLS and Plaintext (SEC-5, SEC-6).
    pub weak_security: bool,
    /// The archive directory the run would write to.
    pub archive_path: String,
    /// Whether that archive existed when the plan was made.
    pub archive_exists: bool,
    /// The largest message the run accepts, in bytes.
    pub max_message_bytes: u64,
    /// The folders the run covers, in the server's order.
    pub folders: Vec<PlanFolderSummary>,
    /// The folders it leaves out, and why.
    pub skipped_folders: Vec<SkippedFolder>,
    /// The estimate.
    pub estimate: PlanEstimate,
    /// What the person should read first.
    pub warnings: Vec<PlanWarning>,
}

impl From<&BackupPlan> for PlanSummary {
    fn from(plan: &BackupPlan) -> Self {
        Self {
            plan_id: plan.plan_id.clone(),
            created_at: plan.created_at.clone(),
            account: plan.account.clone(),
            security: plan.security.clone(),
            weak_security: plan.uses_weak_security(),
            archive_path: plan.archive_path.clone(),
            archive_exists: plan.archive_exists,
            max_message_bytes: plan.limits.effective_max_message_bytes(),
            folders: plan
                .folders
                .iter()
                .map(|folder| PlanFolderSummary {
                    display_name: folder.display_name.clone(),
                    special_use: folder.special_use.clone(),
                    messages_on_server: folder.uid_count,
                    already_archived: folder.already_archived,
                    messages_to_fetch: folder.messages_to_fetch,
                    bytes_to_fetch: folder.bytes_to_fetch,
                    messages_over_limit: folder.messages_over_limit,
                    messages_without_size: folder.messages_without_size,
                    read_only_confirmed: folder.read_only_confirmed,
                })
                .collect(),
            skipped_folders: plan.skipped_folders.clone(),
            estimate: plan.estimate.clone(),
            warnings: plan.warnings.clone(),
        }
    }
}

/// How much more than the estimate must be free before the disk space is
/// called enough: the index, the journal and wrongly announced sizes all
/// take room the estimate does not know about.
const DISK_MARGIN_PERCENT: u64 = 10;
/// And at least this much on top, whatever the estimate.
const DISK_MARGIN_MIN_BYTES: u64 = 64 * 1024 * 1024;

/// Judges free disk space against an estimate: `ok`, `low` or `unknown`.
#[must_use]
pub fn judge_disk_space(bytes_to_fetch: u64, free_bytes: Option<u64>) -> &'static str {
    match free_bytes {
        None => "unknown",
        Some(free) => {
            let margin = (bytes_to_fetch / 100 * DISK_MARGIN_PERCENT).max(DISK_MARGIN_MIN_BYTES);
            if free >= bytes_to_fetch.saturating_add(margin) {
                "ok"
            } else {
                "low"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{AuthMode, NewAccount, SecretStorage};
    use crate::ids::AccountId;
    use crate::security::{PlaintextAcknowledgement, SecurityProfile};
    use std::time::Duration;

    fn account(host: &str, username: &str, security: SecurityProfile) -> Account {
        Account::new(NewAccount {
            id: AccountId::parse("11111111-2222-4333-8444-555555555555").unwrap(),
            display_name: "Anna".into(),
            email_label: None,
            host: host.into(),
            port: None,
            security,
            username: username.into(),
            auth: AuthMode::Password,
            secret: SecretStorage::SessionOnly,
        })
        .unwrap()
    }

    fn plan(account: &Account, created_at: &str) -> BackupPlan {
        BackupPlan {
            plan_version: PLAN_VERSION,
            plan_id: "p".into(),
            created_at: created_at.into(),
            account: AccountSnapshot::of(account),
            security: SecurityUsed {
                profile: "strict".into(),
                transport: "implicit_tls".into(),
                encrypted: true,
                tls_version: Some("TLS 1.3".into()),
                cipher_suite: Some("TLS_AES_128_GCM_SHA256".into()),
            },
            archive_path: "/tmp/a.mailarc".into(),
            archive_exists: false,
            selection: FolderSelection::AllSelectable,
            limits: BackupLimits::default(),
            capabilities: vec!["IMAP4REV1".into()],
            folders: vec![PlannedFolder {
                wire_name_hex: "494e424f58".into(),
                display_name: "INBOX".into(),
                delimiter: Some('/'),
                attributes: vec![],
                special_use: None,
                epoch: Some(42),
                read_only_confirmed: true,
                uids: "1:3,9".into(),
                uid_count: 4,
                already_archived: 0,
                messages_to_fetch: 4,
                bytes_to_fetch: 4000,
                messages_without_size: 0,
                messages_over_limit: 0,
                largest_announced_bytes: 1000,
            }],
            skipped_folders: vec![],
            estimate: PlanEstimate {
                is_estimate: true,
                messages_on_server: 4,
                messages_already_archived: 0,
                messages_to_fetch: 4,
                bytes_to_fetch: 4000,
                messages_without_size: 0,
                messages_over_limit: 0,
                free_disk_bytes: Some(1 << 40),
                disk_space: "ok".into(),
            },
            warnings: vec![],
        }
    }

    #[test]
    fn the_default_limits_are_the_specification_values_and_fit_the_budget() {
        let limits = BackupLimits::default();
        assert_eq!(limits.max_message_bytes, 64 * 1024 * 1024);
        assert_eq!(limits.in_flight_budget_bytes, 128 * 1024 * 1024);
        assert_eq!(limits.metadata_batch, 100);
        assert_eq!(limits.effective_max_message_bytes(), 64 * 1024 * 1024);
        // A budget too small for the ceiling lowers the ceiling.
        let tight = BackupLimits {
            in_flight_budget_bytes: 10 * 1024 * 1024,
            ..limits
        };
        assert_eq!(tight.effective_max_message_bytes(), 5 * 1024 * 1024);
        let zero = BackupLimits {
            metadata_batch: 0,
            ..limits
        };
        assert_eq!(zero.batch(), 1);
    }

    #[test]
    fn a_plan_round_trips_through_json_in_camel_case_without_secrets() {
        let account = account("mail.example.test", "anna", SecurityProfile::default());
        let plan = plan(&account, "2026-12-19T10:00:00Z");
        let json = plan.to_json().unwrap();
        assert_eq!(BackupPlan::from_json(&json).unwrap(), plan);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["planVersion"], 1);
        assert_eq!(value["account"]["securityProfile"], "strict");
        assert_eq!(value["selection"]["kind"], "allSelectable");
        assert_eq!(value["estimate"]["isEstimate"], true);
        assert_eq!(value["folders"][0]["uids"], "1:3,9");
        assert!(!json.to_lowercase().contains("password"));
        assert_eq!(plan.folders[0].uid_set().unwrap().len(), 4);
        let named = FolderSelection::Named(vec!["INBOX".into()]);
        assert_eq!(
            serde_json::to_value(&named).unwrap(),
            serde_json::json!({"kind": "named", "folders": ["INBOX"]})
        );
    }

    #[test]
    fn the_summary_for_review_keeps_the_counts_and_drops_the_uid_sets() {
        let strict = account("mail.example.test", "anna", SecurityProfile::default());
        let mut plan = self::plan(&strict, "2026-12-19T10:00:00Z");
        plan.warnings.push(PlanWarning {
            code: "disk_space_unknown".into(),
            message: "Unknown.".into(),
        });
        let summary = PlanSummary::from(&plan);
        assert_eq!(summary.plan_id, "p");
        assert!(!summary.weak_security);
        assert_eq!(summary.max_message_bytes, plan.limits.effective_max_message_bytes());
        assert_eq!(summary.folders.len(), 1);
        let folder = &summary.folders[0];
        assert_eq!(folder.display_name, "INBOX");
        assert_eq!((folder.messages_on_server, folder.messages_to_fetch), (4, 4));
        assert_eq!(folder.bytes_to_fetch, 4000);
        assert!(folder.read_only_confirmed);
        assert_eq!(summary.warnings, plan.warnings);
        let json = serde_json::to_value(&summary).unwrap();
        assert!(json.get("folders").unwrap()[0].get("uids").is_none());
        assert!(json.get("capabilities").is_none());
        assert_eq!(json["estimate"]["isEstimate"], true);

        let weak = account(
            "mail.example.test",
            "anna",
            SecurityProfile::Plaintext {
                acknowledgement: PlaintextAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
            },
        );
        assert!(PlanSummary::from(&self::plan(&weak, "2026-12-19T10:00:00Z")).weak_security);
    }

    #[test]
    fn a_plan_of_another_version_or_a_damaged_one_is_refused() {
        assert_eq!(
            BackupPlan::from_json(r#"{"planVersion": 7}"#),
            Err(PlanStale::Version { found: 7 })
        );
        assert!(matches!(
            BackupPlan::from_json("not json"),
            Err(PlanStale::Unreadable { .. })
        ));
        assert!(matches!(
            BackupPlan::from_json(r#"{"planVersion": 1}"#),
            Err(PlanStale::Unreadable { .. })
        ));
        let mut damaged = plan(
            &account("mail.example.test", "anna", SecurityProfile::default()),
            "2026-12-19T10:00:00Z",
        );
        damaged.folders[0].uids = "9,1".into();
        assert!(damaged.folders[0].uid_set().is_none());
    }

    #[test]
    fn freshness_checks_the_account_identity_and_the_age() {
        let saved = account("mail.example.test", "anna", SecurityProfile::default());
        let plan = plan(&saved, "2026-12-19T10:00:00Z");
        let day = Duration::from_secs(24 * 3600);
        let at = |text: &str| Timestamp::parse_rfc3339(text).unwrap();
        assert_eq!(plan.check_fresh(&saved, at("2026-12-19T10:00:05Z"), day), Ok(()));
        assert_eq!(plan.check_fresh(&saved, at("2026-12-20T10:00:00Z"), day), Ok(()));
        // A clock that went backwards does not make a plan stale.
        assert_eq!(plan.check_fresh(&saved, at("2026-12-18T10:00:00Z"), day), Ok(()));
        assert_eq!(
            plan.check_fresh(&saved, at("2026-12-21T11:00:00Z"), day),
            Err(PlanStale::TooOld {
                age_hours: 49,
                limit_hours: 24
            })
        );
        let moved = account("other.example.test", "anna", SecurityProfile::default());
        let error = plan.check_fresh(&moved, at("2026-12-19T10:00:05Z"), day).unwrap_err();
        assert_eq!(
            error,
            PlanStale::AccountChanged {
                changed: "the server".into()
            }
        );
        assert!(error.to_string().contains("the server"));
        let other_user = account("mail.example.test", "bob", SecurityProfile::default());
        assert!(plan.account.difference_from(&other_user).unwrap().contains("user name"));
        let weaker = account(
            "mail.example.test",
            "anna",
            SecurityProfile::Plaintext {
                acknowledgement: PlaintextAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
            },
        );
        // The default port differs too, so both are named.
        let changed = plan.account.difference_from(&weaker).unwrap();
        assert!(changed.contains("the security profile"), "{changed}");
        let mut unreadable = plan.clone();
        unreadable.created_at = "yesterday".into();
        assert!(matches!(
            unreadable.check_fresh(&saved, at("2026-12-19T10:00:05Z"), day),
            Err(PlanStale::Unreadable { .. })
        ));
        assert!(!plan.uses_weak_security());
        let mut weak = plan.clone();
        weak.account.security_profile = "plaintext".into();
        assert!(weak.uses_weak_security());
        weak.account.security_profile = "nonsense".into();
        assert!(!weak.uses_weak_security());
    }

    #[test]
    fn disk_space_is_judged_with_a_margin() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(judge_disk_space(1000, None), "unknown");
        assert_eq!(judge_disk_space(0, Some(0)), "low");
        assert_eq!(judge_disk_space(0, Some(64 * MIB)), "ok");
        assert_eq!(judge_disk_space(1000 * MIB, Some(1050 * MIB)), "low");
        assert_eq!(judge_disk_space(1000 * MIB, Some(1100 * MIB)), "ok");
        assert_eq!(judge_disk_space(u64::MAX, Some(u64::MAX)), "ok");
    }
}
