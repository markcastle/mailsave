//! The window's TypeScript types, generated from the Rust DTOs (spec
//! section 12), and the test that keeps them current.
//!
//! Every type the window sends or receives is declared once, in Rust, and
//! derives [`ts_rs::TS`] in test builds only (the engine's DTOs through
//! `mailsave-core`'s `ts` feature). [`the_generated_typescript_types_are_current`]
//! writes their declarations, in a fixed order, into one string and compares
//! it with `ui/src/api/generated.ts`. If they differ the test fails and says
//! how to regenerate:
//!
//! ```sh
//! MAILSAVE_WRITE_TYPES=1 cargo test -p mailsave-app --lib generated_types
//! ```
//!
//! So a change to a DTO that is not carried into the window fails
//! `cargo test --workspace` in CI, and `tsc` then checks every screen against
//! the new shapes.
//!
//! Two choices make the output match what serde really sends:
//!
//! - 64-bit integers are `number`, not ts-rs's default `bigint`, because
//!   `serde_json` writes them as JSON numbers. Every 64-bit value MailSave
//!   sends (message counts, byte totals, revisions) is far below 2^53.
//! - Fields that hold a stable identifier are `&'static str` in Rust, so
//!   they are `string` here. The window narrows them where it switches on
//!   them, against the values the Rust docs list.

use ts_rs::{Config, TS};

use mailsave_core::accounts::{AccountSummary, LastTestSummary};
use mailsave_core::backup::inspect::{
    AccountSummary as ArchivedAccountSummary, ArchiveSummary, FolderSummary as ArchivedFolderSummary, RunSummary,
    VerifyFinding, VerifySummary,
};
use mailsave_core::backup::report::{
    CommandSent, CommandsUsed, ConnectionStats, QuirkSeen, ReportError, VerificationProblem,
};
use mailsave_core::backup::{
    AccountSnapshot, BackupProgress, BackupReport, FolderCounts, FolderReport as BackupFolderReport, KnownArchive,
    MessageCounts, MessageNote, PlanEstimate, PlanFolderSummary, PlanSummary, PlanWarning, SecurityUsed, SkippedFolder,
    VerificationReport,
};
use mailsave_core::connection::{
    AccountRef, CertificateInspection, CertificateReport, CommandCount, CommandReport, ConnectionTestReport,
    FailureReport, FolderInventoryReport, FolderListReport, FolderReport, InventoryProgress, InventoryTotals,
    LegacyDiagnosisReport, PhaseReport, QuirkCount, SecurityReport, SuggestionReport,
};
use mailsave_core::jobs::{JobFolderSummary, JobState, JobSummary};
use mailsave_core::persistence::{Settings, Theme};
use mailsave_core::restore::{
    ArchivedSource, ConflictKind, DestinationCommands, ExplicitMap, MappingConflict, PlannedRestoreFolder,
    RestoreCounts, RestoreEstimate, RestoreFolderReport, RestoreNote, RestorePlan, RestorePolicies, RestoreProgress,
    RestoreReport, RestoreVerification, RestoreWarning, UnselectedFolder,
};

use crate::accounts::{
    AccountForm, ConnectionChoice, DiagnosisOutcome, FoldersOutcome, InventoryProgressEvent, PasswordStorage,
    ProfileOption, RemovedAccount, SavedAccount, SecurityChoice,
};
use crate::app_info::AppInfo;
use crate::backup::{
    ArchiveChoice, BackupForm, ExportedReport, JobDetailView, JobFinishedEvent, JobProgressEvent, JobStateEvent,
    PlanFailure, PlanOutcome, ReportFormat, RestoreProgressEvent, StopOutcome, VerifyProgressEvent,
};
use crate::commands::FolderPurpose;
use crate::error::{AppError, ErrorCode};
use crate::settings::SettingsChange;
use crate::transfer::{
    DirectSummary, MappingForm, MigrationEnd, MigrationForm, MigrationOutcome, MigrationPlanOutcome, MigrationRoute,
    MigrationStep, MigrationStepEvent, RestoreForm, RestorePlanOutcome, Side,
};
use crate::update::{AvailableUpdate, InstallOutcome, InstallRoute, UpdateAvailableEvent, UpdateStatus};

/// Where the generated file lives, from this crate's folder.
const OUTPUT: &str = "../ui/src/api/generated.ts";

const HEADER: &str = "// Generated from the Rust DTOs by src-tauri/src/generated_types.rs. Do not edit.
// Regenerate with: MAILSAVE_WRITE_TYPES=1 cargo test -p mailsave-app --lib generated_types
";

fn declare<T: TS + ?Sized>(cfg: &Config, out: &mut String) {
    out.push('\n');
    if let Some(docs) = T::docs() {
        out.push_str(&docs);
    }
    out.push_str("export ");
    out.push_str(&T::decl(cfg));
    out.push('\n');
}

/// Every declaration, in a fixed order: settings and errors, updates and
/// the About box, accounts, connection reports, folders, then backups,
/// jobs, reports and archives.
fn generate() -> String {
    let cfg = Config::new().with_large_int("number");
    let mut out = HEADER.to_owned();
    macro_rules! all {
        ($($name:ty),* $(,)?) => { $( declare::<$name>(&cfg, &mut out); )* };
    }
    all!(
        Theme,
        Settings,
        SettingsChange,
        ErrorCode,
        AppError,
        InstallRoute,
        AvailableUpdate,
        UpdateStatus,
        UpdateAvailableEvent,
        InstallOutcome,
        AppInfo,
        SecurityChoice,
        ConnectionChoice,
        PasswordStorage,
        AccountForm,
        ProfileOption,
        AccountSummary,
        LastTestSummary,
        SavedAccount,
        RemovedAccount,
        AccountRef,
        CertificateReport,
        SecurityReport,
        SuggestionReport,
        FailureReport,
        PhaseReport,
        QuirkCount,
        CommandCount,
        CommandReport,
        ConnectionTestReport,
        CertificateInspection,
        LegacyDiagnosisReport,
        DiagnosisOutcome,
        FolderInventoryReport,
        FolderReport,
        InventoryTotals,
        FolderListReport,
        FoldersOutcome,
        InventoryProgress,
        InventoryProgressEvent,
        ArchiveChoice,
        BackupForm,
        FolderPurpose,
        AccountSnapshot,
        SecurityUsed,
        SkippedFolder,
        PlanEstimate,
        PlanWarning,
        PlanFolderSummary,
        PlanSummary,
        PlanFailure,
        PlanOutcome,
        JobState,
        JobSummary,
        JobFolderSummary,
        JobDetailView,
        StopOutcome,
        MessageCounts,
        BackupProgress,
        JobStateEvent,
        JobProgressEvent,
        JobFinishedEvent,
        FolderCounts,
        BackupFolderReport,
        MessageNote,
        QuirkSeen,
        CommandSent,
        CommandsUsed,
        ConnectionStats,
        VerificationProblem,
        VerificationReport,
        ReportError,
        BackupReport,
        ReportFormat,
        ExportedReport,
        RunSummary,
        ArchivedFolderSummary,
        ArchivedAccountSummary,
        ArchiveSummary,
        KnownArchive,
        VerifyFinding,
        VerifySummary,
        VerifyProgressEvent,
        ExplicitMap,
        MappingForm,
        RestoreForm,
        ArchivedSource,
        RestorePolicies,
        PlannedRestoreFolder,
        UnselectedFolder,
        ConflictKind,
        MappingConflict,
        RestoreEstimate,
        RestoreWarning,
        RestorePlan,
        RestorePlanOutcome,
        RestoreCounts,
        RestoreProgress,
        RestoreProgressEvent,
        RestoreFolderReport,
        RestoreNote,
        DestinationCommands,
        RestoreVerification,
        RestoreReport,
        MigrationRoute,
        MigrationForm,
        Side,
        MigrationPlanOutcome,
        MigrationStep,
        MigrationStepEvent,
        MigrationEnd,
        DirectSummary,
        MigrationOutcome,
    );
    out
}

#[test]
fn the_generated_typescript_types_are_current() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(OUTPUT);
    let generated = generate();
    if std::env::var_os("MAILSAVE_WRITE_TYPES").is_some() {
        std::fs::write(&path, &generated).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        on_disk == generated,
        "ui/src/api/generated.ts is out of date with the Rust DTOs. Regenerate it with:\n  \
         MAILSAVE_WRITE_TYPES=1 cargo test -p mailsave-app --lib generated_types"
    );
}
