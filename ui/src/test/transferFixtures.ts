/**
 * Real engine output for the restore and migration screens' tests.
 * `fixtures/transfer.json` is written by the Rust test
 * `src-tauri/tests/transfer_commands.rs`, which runs every restore and
 * migration command against IMAP servers inside the test process and fails
 * when this file no longer matches what the engine returns. Do not edit
 * the JSON by hand; regenerate it:
 *
 *   MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test transfer_commands
 *
 * As in `backupFixtures.ts`, the casts only narrow strings to the unions
 * the generated types use; `tsc` checks every field's shape.
 */
import type {
  JobDetailView,
  JobFinishedEvent,
  JobSummary,
  MigrationOutcome,
  MigrationPlanOutcome,
  MigrationStepEvent,
  RestorePlanOutcome,
  RestoreProgressEvent,
  RestoreReport,
} from '../api'
import raw from './fixtures/transfer.json'

type Widen<T> = T extends string
  ? string
  : T extends (infer U)[]
    ? Widen<U>[]
    : T extends object
      ? { [K in keyof T]: Widen<T[K]> }
      : T

function as<T>(value: Widen<T>): T {
  return value as T
}

export const transfer = {
  planRestore: as<RestorePlanOutcome>(raw.planRestore),
  planRestoreAgain: as<RestorePlanOutcome>(raw.planRestoreAgain),
  planRestoreConflict: as<RestorePlanOutcome>(raw.planRestoreConflict),
  restoreJobStarted: as<JobSummary>(raw.restoreJobStarted),
  restoreJobDetail: as<JobDetailView>(raw.restoreJobDetail),
  restoreReport: as<RestoreReport>(raw.restoreReport),
  eventRestoreProgress: as<RestoreProgressEvent>(raw.eventRestoreProgress),
  eventRestoreFinished: as<JobFinishedEvent>(raw.eventRestoreFinished),
  planMigrationFirst: as<MigrationPlanOutcome>(raw.planMigrationFirst),
  planMigrationAgain: as<MigrationPlanOutcome>(raw.planMigrationAgain),
  planMigrationDirect: as<MigrationPlanOutcome>(raw.planMigrationDirect),
  migrationViaArchive: as<MigrationOutcome>(raw.migrationViaArchive),
  migrationDirect: as<MigrationOutcome>(raw.migrationDirect),
  migrationStopped: as<MigrationOutcome>(raw.migrationStopped),
  eventMigrationStep: as<MigrationStepEvent>(raw.eventMigrationStep),
}
