//! Migration via archive: the checks between its two halves.
//!
//! A migration in this mode is nothing new (journey 4.4): back the source
//! up into an archive, make sure that backup can be relied on, then
//! restore the archive into the destination. The two halves are the
//! ordinary backup and restore jobs, each with its own plan and report,
//! and the archive is kept. What is specific to a migration is small and
//! lives here:
//!
//! - the source and the destination must be two different mailboxes;
//! - the restore half only starts if the backup half ended well enough to
//!   restore from ([`backup_is_fit_to_restore`]).
//!
//! MailSave does not promise zero downtime and changes no DNS or MX
//! record (MG-1). Direct migration, without an archive, is in
//! [`super::direct`]; it runs the same two halves a spoolful at a time and
//! uses the same checks.

use crate::accounts::Account;
use crate::backup::BackupReport;

/// Why a migration may not go ahead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MigrationRefused {
    /// Both ends are the same mailbox.
    #[error("the source and the destination are the same mailbox ({user} on {host}). A migration needs two")]
    SameMailbox {
        /// The server.
        host: String,
        /// The user name.
        user: String,
    },
    /// The backup half did not end in a state to restore from.
    #[error("the backup of the source ended as \"{outcome}\", so nothing was restored. {advice}")]
    BackupNotUsable {
        /// The backup's outcome.
        outcome: String,
        /// What to do.
        advice: String,
    },
    /// The backup's verification found damaged objects.
    #[error(
        "the archive failed its verification ({problems} problem(s)), so nothing was restored from it. Run `mailsave verify` on it"
    )]
    ArchiveNotVerified {
        /// How many problems verification found.
        problems: usize,
    },
}

/// Checks that a migration's two accounts are different mailboxes: by ID,
/// and by server and user name, so that two saved accounts for the same
/// mailbox do not pass either.
///
/// # Errors
///
/// [`MigrationRefused::SameMailbox`].
pub fn check_accounts(source: &Account, destination: &Account) -> Result<(), MigrationRefused> {
    let same_place = source
        .host()
        .to_string()
        .eq_ignore_ascii_case(&destination.host().to_string())
        && source.port() == destination.port()
        && source.username() == destination.username();
    if source.id() == destination.id() || same_place {
        Err(MigrationRefused::SameMailbox {
            host: destination.host().to_string(),
            user: destination.username().to_owned(),
        })
    } else {
        Ok(())
    }
}

/// Decides whether the restore half of a migration may start after the
/// backup half ended with `report`.
///
/// A backup that completed, with or without warnings, is restored from:
/// its warnings (a message the source would not give, say) are carried
/// into the migration's result, not hidden. A backup that failed, was
/// stopped or needs attention is not, and neither is one whose archive
/// verification found problems.
///
/// # Errors
///
/// [`MigrationRefused`] with what to do.
pub fn backup_is_fit_to_restore(report: &BackupReport) -> Result<(), MigrationRefused> {
    if !matches!(report.outcome.as_str(), "completed" | "completed_with_warnings") {
        return Err(MigrationRefused::BackupNotUsable {
            outcome: report.outcome.clone(),
            advice: "Look at the backup's report, fix what it names, and run the migration again. What was \
                     already backed up is kept and is not fetched again."
                .to_owned(),
        });
    }
    match &report.verification {
        Some(verification) if !verification.problems.is_empty() => Err(MigrationRefused::ArchiveNotVerified {
            problems: verification.problems.len(),
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{AuthMode, NewAccount, SecretStorage};
    use crate::backup::report::VerificationProblem;
    use crate::ids::AccountId;
    use crate::security::SecurityProfile;

    fn account(host: &str, user: &str) -> Account {
        Account::new(NewAccount {
            id: AccountId::new_random(),
            display_name: "A".into(),
            email_label: None,
            host: host.into(),
            port: None,
            security: SecurityProfile::default(),
            username: user.into(),
            auth: AuthMode::Password,
            secret: SecretStorage::SessionOnly,
        })
        .unwrap()
    }

    #[test]
    fn a_migration_needs_two_different_mailboxes() {
        let old = account("old.example.test", "ada");
        let new = account("new.example.test", "ada");
        assert_eq!(check_accounts(&old, &new), Ok(()));
        assert!(matches!(
            check_accounts(&old, &old),
            Err(MigrationRefused::SameMailbox { .. })
        ));
        // A second saved account for the same mailbox is the same mailbox.
        let twin = account("OLD.example.test", "ada");
        let refused = check_accounts(&old, &twin).unwrap_err();
        assert!(refused.to_string().contains("ada on old.example.test"));
        assert_eq!(check_accounts(&old, &account("old.example.test", "bob")), Ok(()));
    }

    #[test]
    fn only_a_completed_and_verified_backup_is_restored_from() {
        let mut report = crate::backup::report::tests::sample();
        for (outcome, fit) in [
            ("completed", true),
            ("completed_with_warnings", true),
            ("failed", false),
            ("paused", false),
            ("cancelled", false),
            ("needs_attention", false),
        ] {
            report.outcome = outcome.into();
            if let Some(verification) = &mut report.verification {
                verification.problems.clear();
            }
            assert_eq!(backup_is_fit_to_restore(&report).is_ok(), fit, "{outcome}");
        }
        report.outcome = "completed".into();
        if let Some(verification) = &mut report.verification {
            verification.problems.push(VerificationProblem {
                folder: "INBOX".into(),
                object_hash: "ab".into(),
                problem: "corrupt".into(),
            });
            let refused = backup_is_fit_to_restore(&report).unwrap_err();
            assert_eq!(refused, MigrationRefused::ArchiveNotVerified { problems: 1 });
            assert!(refused.to_string().contains("mailsave verify"));
        }
        report.verification = None;
        assert_eq!(backup_is_fit_to_restore(&report), Ok(()));
    }
}
