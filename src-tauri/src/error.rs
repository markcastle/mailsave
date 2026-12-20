//! The one error type the window ever sees.
//!
//! Every command returns `Result<T, AppError>`. Section 12 of the
//! specification asks each error to carry a stable code, a message written
//! for the person using MailSave, whether trying again could help, a
//! suggested next step and a correlation ID. The correlation ID is also
//! written to the log, so a person reporting a problem can quote it and the
//! matching log line can be found.
//!
//! Codes are a closed enum with stable camelCase strings, so the window can
//! switch on them without parsing messages.

use serde::Serialize;

/// What went wrong, as a stable machine-readable code.
///
/// The serialised strings are part of the command contract: add codes
/// freely, but never rename or reuse one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ErrorCode {
    /// The settings file exists but could not be read or understood.
    SettingsUnreadable,
    /// The settings could not be written to disk.
    SettingsNotSaved,
    /// The person turned off update checks, so none was made.
    UpdatesTurnedOff,
    /// The release feed could not be reached or did not make sense.
    UpdateCheckFailed,
    /// Install was asked for, but this build is already the newest.
    AlreadyUpToDate,
    /// The download, signature check or installer step failed.
    UpdateInstallFailed,
    /// This copy was installed by a package manager (for example a DEB), so
    /// the package manager updates it, not the app.
    UpdateNeedsPackageManager,
    /// This copy is a development build, not an installed release.
    NotAnInstalledRelease,
    /// A running job did not reach a safe stopping point in time.
    JobDidNotPause,
    /// A request from the window failed validation.
    InvalidRequest,
    /// The system browser could not be opened.
    BrowserNotOpened,
    /// The application database could not be opened or written (DB-5).
    DatabaseFailed,
    /// No saved account has this ID.
    AccountNotFound,
    /// The account's settings are not valid (an empty name, a bad host).
    InvalidAccount,
    /// A weak security profile was chosen without the acknowledgement that
    /// states what it exposes (SEC-5).
    AcknowledgementRequired,
    /// The operating system's credential store is missing, locked or full.
    /// The window offers to keep the password until MailSave closes.
    CredentialStoreUnavailable,
    /// The credential store answered, but a saved entry cannot be used.
    CredentialStoreFailed,
    /// A running job uses the account (AC-6).
    AccountInUse,
    /// The server presents a different certificate from the one the person
    /// looked at, so nothing was pinned (SEC-4).
    CertificateChanged,
    /// No job has this ID.
    JobNotFound,
    /// The job is in a state that does not allow what was asked (pausing a
    /// finished job, resuming one that another program is running).
    JobStateConflict,
    /// The plan the person reviewed is too old, or was already used, so a
    /// fresh one is needed before a backup starts.
    PlanExpired,
    /// An archive could not be opened, read or created.
    ArchiveFailed,
    /// The job has no report yet: it never started running.
    ReportUnavailable,
    /// The report could not be written to the chosen file.
    ExportFailed,
    /// The chosen file already exists. MailSave never overwrites one.
    FileExists,
    /// A bug inside MailSave.
    Unexpected,
}

impl ErrorCode {
    /// Whether trying the same thing again later could succeed.
    ///
    /// Only failures caused by the outside world (network, disk, a busy job)
    /// are retryable. A refusal based on the person's own choices or on how
    /// the app was installed is not.
    pub fn retryable(self) -> bool {
        match self {
            Self::SettingsNotSaved
            | Self::UpdateCheckFailed
            | Self::UpdateInstallFailed
            | Self::JobDidNotPause
            | Self::BrowserNotOpened
            | Self::DatabaseFailed
            | Self::CredentialStoreUnavailable
            | Self::AccountInUse
            | Self::ArchiveFailed
            | Self::ExportFailed => true,
            Self::SettingsUnreadable
            | Self::UpdatesTurnedOff
            | Self::AlreadyUpToDate
            | Self::UpdateNeedsPackageManager
            | Self::NotAnInstalledRelease
            | Self::InvalidRequest
            | Self::AccountNotFound
            | Self::InvalidAccount
            | Self::AcknowledgementRequired
            | Self::CredentialStoreFailed
            | Self::CertificateChanged
            | Self::JobNotFound
            | Self::JobStateConflict
            | Self::PlanExpired
            | Self::ReportUnavailable
            | Self::FileExists
            | Self::Unexpected => false,
        }
    }

    /// The next step to offer the person, if there is a useful one.
    pub fn suggested_action(self) -> Option<&'static str> {
        match self {
            Self::SettingsUnreadable => Some(
                "MailSave is using its default settings. Change any setting to save a fresh copy; the unreadable file is kept beside it.",
            ),
            Self::SettingsNotSaved => Some("Check that your user folder has free space and try again."),
            Self::UpdatesTurnedOff => Some("Turn on \"Check for updates\" in Settings, then try again."),
            Self::UpdateCheckFailed | Self::UpdateInstallFailed => {
                Some("Check your internet connection and try again in a few minutes.")
            }
            Self::UpdateNeedsPackageManager => {
                Some("Download the newest .deb from the release page and install it the way you installed MailSave.")
            }
            Self::NotAnInstalledRelease => Some("Install MailSave from a release to receive updates."),
            Self::JobDidNotPause => Some("Wait for the job to finish, then install the update."),
            Self::DatabaseFailed => Some(
                "Check that your user folder has free space and is not read-only, then try again. MailSave never \
                 replaces a database it cannot open.",
            ),
            Self::AccountNotFound => Some("The account list has been refreshed; pick the account again."),
            Self::CredentialStoreUnavailable => Some(
                "Unlock or start your system's credential store and try again, or choose to keep the password only \
                 until MailSave closes.",
            ),
            Self::CredentialStoreFailed => Some("Enter the password again to replace the saved one."),
            Self::AccountInUse => Some("Stop or finish the jobs that use this account, then try again."),
            Self::CertificateChanged => Some("Look at the certificate again before you decide."),
            Self::JobNotFound => Some("The job list has been refreshed; pick the job again."),
            Self::PlanExpired => Some("Make a new plan; it shows what the backup will do now."),
            Self::ArchiveFailed => {
                Some("Check that the archive folder is reachable, not read-only and has free space, then try again.")
            }
            Self::ReportUnavailable => Some("Resume the job or start a new backup; a report is written when it runs."),
            Self::ExportFailed => Some("Choose a folder you can write to, with free space, and try again."),
            Self::FileExists => Some("Choose another file name. MailSave never replaces an existing file."),
            Self::Unexpected => Some("Try again. If it happens again, please report it with the correlation ID."),
            Self::AlreadyUpToDate
            | Self::InvalidRequest
            | Self::BrowserNotOpened
            | Self::InvalidAccount
            | Self::AcknowledgementRequired
            | Self::JobStateConflict => None,
        }
    }
}

/// An error as the window receives it, in camelCase JSON.
///
/// Build one with [`AppError::new`]; `retryable` and `suggested_action` come
/// from the code so they can never disagree with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[error("{message} ({code:?}, correlation {correlation_id})")]
pub struct AppError {
    /// Stable code to switch on.
    pub code: ErrorCode,
    /// What happened, in plain words, for the person.
    pub message: String,
    /// Whether trying again later could help.
    pub retryable: bool,
    /// The next step to offer, if any.
    pub suggested_action: Option<String>,
    /// A fresh ID that also appears in the log line for this error.
    pub correlation_id: String,
}

impl AppError {
    /// Makes an error with a fresh correlation ID and logs it in one line.
    ///
    /// `message` should say what happened in words the person understands.
    /// Never put a secret or message content in it: it reaches the window
    /// and the log.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        let error = Self::unlogged(code, message);
        log::warn!("{error}");
        error
    }

    /// Makes an error without logging it, for a caller that writes its own
    /// single log line and includes [`AppError::correlation_id`] in it (the
    /// update check does this, so each check stays one line, UP-9).
    pub fn unlogged(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: code.retryable(),
            suggested_action: code.suggested_action().map(str::to_owned),
            correlation_id: uuid::Uuid::new_v4().to_string(),
        }
    }
}

/// Makes an engine message a sentence for the window: a capital letter at
/// the start and a full stop at the end. The engine's messages are written
/// to follow "could not ..." or to stand alone, in lower case.
pub fn sentence(text: &str) -> String {
    let mut characters = text.chars();
    let mut out: String = match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_messages_become_sentences() {
        assert_eq!(sentence("the host is not valid"), "The host is not valid.");
        assert_eq!(sentence("Already fine."), "Already fine.");
        assert_eq!(sentence(""), ".");
    }

    #[test]
    fn every_new_code_has_a_stable_camel_case_name() {
        for (code, name) in [
            (ErrorCode::DatabaseFailed, "databaseFailed"),
            (ErrorCode::AccountNotFound, "accountNotFound"),
            (ErrorCode::InvalidAccount, "invalidAccount"),
            (ErrorCode::AcknowledgementRequired, "acknowledgementRequired"),
            (ErrorCode::CredentialStoreUnavailable, "credentialStoreUnavailable"),
            (ErrorCode::CredentialStoreFailed, "credentialStoreFailed"),
            (ErrorCode::AccountInUse, "accountInUse"),
            (ErrorCode::CertificateChanged, "certificateChanged"),
            (ErrorCode::JobNotFound, "jobNotFound"),
            (ErrorCode::JobStateConflict, "jobStateConflict"),
            (ErrorCode::PlanExpired, "planExpired"),
            (ErrorCode::ArchiveFailed, "archiveFailed"),
            (ErrorCode::ReportUnavailable, "reportUnavailable"),
            (ErrorCode::ExportFailed, "exportFailed"),
            (ErrorCode::FileExists, "fileExists"),
            (ErrorCode::Unexpected, "unexpected"),
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), name);
            let _ = code.retryable();
            let _ = code.suggested_action();
        }
        assert!(ErrorCode::CredentialStoreUnavailable.retryable());
        assert!(!ErrorCode::AcknowledgementRequired.retryable());
    }

    #[test]
    fn serialises_in_camel_case_with_every_contract_field() {
        let error = AppError::new(ErrorCode::UpdateCheckFailed, "The release feed did not answer.");
        let json = serde_json::to_value(&error).unwrap();
        assert_eq!(json["code"], "updateCheckFailed");
        assert_eq!(json["message"], "The release feed did not answer.");
        assert_eq!(json["retryable"], true);
        assert!(json["suggestedAction"].is_string());
        assert_eq!(json["correlationId"].as_str().unwrap().len(), 36);
    }

    #[test]
    fn an_unlogged_error_carries_the_same_fields() {
        let error = AppError::unlogged(ErrorCode::UpdatesTurnedOff, "Off.");
        assert_eq!(error.code, ErrorCode::UpdatesTurnedOff);
        assert!(!error.retryable);
        assert!(error.suggested_action.is_some());
    }

    #[test]
    fn each_error_gets_its_own_correlation_id() {
        let first = AppError::new(ErrorCode::InvalidRequest, "x");
        let second = AppError::new(ErrorCode::InvalidRequest, "x");
        assert_ne!(first.correlation_id, second.correlation_id);
    }

    #[test]
    fn refusals_based_on_choices_are_not_retryable() {
        assert!(!ErrorCode::UpdatesTurnedOff.retryable());
        assert!(!ErrorCode::UpdateNeedsPackageManager.retryable());
        assert!(!ErrorCode::NotAnInstalledRelease.retryable());
        assert!(ErrorCode::UpdateInstallFailed.retryable());
        assert!(ErrorCode::JobDidNotPause.retryable());
    }

    #[test]
    fn errors_without_a_useful_next_step_say_nothing() {
        let error = AppError::new(ErrorCode::AlreadyUpToDate, "Nothing to install.");
        let json = serde_json::to_value(&error).unwrap();
        assert!(json["suggestedAction"].is_null());
    }

    #[test]
    fn display_names_the_code_and_correlation_for_the_log() {
        let error = AppError::new(ErrorCode::SettingsNotSaved, "Disk full.");
        let line = error.to_string();
        assert!(line.starts_with("Disk full. (SettingsNotSaved, correlation "));
        assert!(line.contains(&error.correlation_id));
    }
}
