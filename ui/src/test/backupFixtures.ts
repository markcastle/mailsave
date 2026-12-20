/**
 * Real engine output for the backup, job and archive screens' tests.
 * `fixtures/backup.json` is written by the Rust test
 * `src-tauri/tests/backup_commands.rs`, which runs every backup command
 * against an IMAP server inside the test process and fails when this file
 * no longer matches what the engine returns. IDs, times, paths, ports and
 * timings are replaced by fixed values there. Do not edit the JSON by hand;
 * regenerate it:
 *
 *   MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test backup_commands
 *
 * As in `engineFixtures.ts`, the casts only narrow strings to the unions
 * the generated types use; `tsc` checks every field's shape.
 */
import type {
  AppError,
  ArchiveSummary,
  BackupProgress,
  BackupReport,
  ExportedReport,
  JobDetailView,
  JobFinishedEvent,
  JobProgressEvent,
  JobStateEvent,
  JobSummary,
  KnownArchive,
  PlanOutcome,
  StopOutcome,
  VerifyProgressEvent,
  VerifySummary,
} from '../api'
import raw from './fixtures/backup.json'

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

export const backup = {
  planNew: as<PlanOutcome>(raw.planNew),
  planExisting: as<PlanOutcome>(raw.planExisting),
  planFoldersNotFound: as<PlanOutcome>(raw.planFoldersNotFound),
  jobStarted: as<JobSummary>(raw.jobStarted),
  jobList: as<JobSummary[]>(raw.jobList),
  jobDetailCompleted: as<JobDetailView>(raw.jobDetailCompleted),
  jobDetailPaused: as<JobDetailView>(raw.jobDetailPaused),
  eventStateRunning: as<JobStateEvent>(raw.eventStateRunning),
  eventStateWaiting: as<JobStateEvent>(raw.eventStateWaiting),
  eventProgressFinished: as<JobProgressEvent>(raw.eventProgressFinished),
  eventFinished: as<JobFinishedEvent>(raw.eventFinished),
  eventFinishedCancelledQueued: as<JobFinishedEvent>(raw.eventFinishedCancelledQueued),
  pauseRequested: as<StopOutcome>(raw.pauseRequested),
  cancelRequested: as<StopOutcome>(raw.cancelRequested),
  cancelPaused: as<StopOutcome>(raw.cancelPaused),
  reportCompleted: as<BackupReport>(raw.reportCompleted),
  reportPaused: as<BackupReport>(raw.reportPaused),
  exportedJson: as<ExportedReport>(raw.exportedJson),
  archiveList: as<KnownArchive[]>(raw.archiveList),
  archiveSummary: as<ArchiveSummary>(raw.archiveSummary),
  verifyClean: as<VerifySummary>(raw.verifyClean),
  verifyDamaged: as<VerifySummary>(raw.verifyDamaged),
  verifyProgressDone: as<VerifyProgressEvent>(raw.verifyProgressDone),
  errorFileExists: as<AppError>(raw.errorFileExists),
  errorJobStateConflict: as<AppError>(raw.errorJobStateConflict),
  errorPauseQueued: as<AppError>(raw.errorPauseQueued),
  errorPlanExpired: as<AppError>(raw.errorPlanExpired),
  errorNotAnArchive: as<AppError>(raw.errorNotAnArchive),
  errorStopNowNotHere: as<AppError>(raw.errorStopNowNotHere),
}

/**
 * A snapshot in the middle of a run, made from the engine's finished
 * snapshot by changing only the counts and the phase. The engine's
 * mid-run snapshots depend on timing, so the fixture keeps the last one.
 */
export function copyingProgress(changes: Partial<BackupProgress> = {}): BackupProgress {
  const done = backup.eventProgressFinished.progress
  return {
    ...done,
    phase: 'copying',
    foldersDone: 1,
    currentFolder: 'Sent',
    messages: { ...done.messages, stored: 3 },
    messagesPending: 1,
    bytesStored: 297,
    ...changes,
  }
}
