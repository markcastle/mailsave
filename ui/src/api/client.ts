import { toMailSaveError } from './errors'
import type {
  AccountForm,
  AccountSummary,
  AppInfo,
  ArchiveSummary,
  BackupForm,
  BackupReport,
  ExportedReport,
  FolderPurpose,
  JobDetailView,
  JobFinishedEvent,
  JobProgressEvent,
  JobStateEvent,
  JobSummary,
  KnownArchive,
  MigrationForm,
  MigrationOutcome,
  MigrationPlanOutcome,
  MigrationStepEvent,
  PlanOutcome,
  ReportFormat,
  RestoreForm,
  RestorePlanOutcome,
  RestoreProgressEvent,
  RestoreReport,
  StopOutcome,
  VerifyProgressEvent,
  VerifySummary,
  CertificateInspection,
  ConnectionTestReport,
  DiagnosisOutcome,
  FoldersOutcome,
  InstallOutcome,
  InventoryProgressEvent,
  ProfileOption,
  RemovedAccount,
  SavedAccount,
  Settings,
  SettingsChange,
  UpdateAvailableEvent,
  UpdateStatus,
} from './types'

/** Stops listening to an event. */
export type Unlisten = () => void

/**
 * The two things the window needs from Tauri. Kept as an interface so the
 * real IPC can be swapped for a test double: components never import
 * `@tauri-apps/api` themselves.
 */
export interface Transport {
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>
  listen<T>(event: string, handler: (payload: T) => void): Promise<Unlisten>
}

/** Every call the window can make to the shell, typed end to end. */
export interface MailSaveApi {
  appInfo(): Promise<AppInfo>
  getSettings(): Promise<Settings>
  updateSettings(change: SettingsChange): Promise<Settings>
  checkUpdate(): Promise<UpdateStatus>
  installUpdate(options?: { pauseFirst?: boolean }): Promise<InstallOutcome>
  openReleaseNotes(version: string): Promise<void>
  onUpdateAvailable(handler: (event: UpdateAvailableEvent) => void): Promise<Unlisten>
  listSecurityProfiles(): Promise<ProfileOption[]>
  listAccounts(): Promise<AccountSummary[]>
  /** `password` is write-only: it is sent once and never comes back. */
  saveAccount(form: AccountForm, password: string | null): Promise<SavedAccount>
  setAccountPassword(id: string, password: string): Promise<AccountSummary>
  removeAccount(id: string): Promise<RemovedAccount>
  testAccount(id: string): Promise<ConnectionTestReport>
  listFolders(id: string, options?: { inventory?: boolean; operationId?: string }): Promise<FoldersOutcome>
  cancelInventory(operationId: string): Promise<boolean>
  inspectCertificate(id: string): Promise<CertificateInspection>
  pinCertificate(id: string, fingerprint: string): Promise<AccountSummary>
  diagnoseAccount(id: string): Promise<DiagnosisOutcome>
  onInventoryProgress(handler: (event: InventoryProgressEvent) => void): Promise<Unlisten>
  /** The dry run: reads the account, writes nothing. The plan stays in Rust under `plan.planId`. */
  planBackup(form: BackupForm): Promise<PlanOutcome>
  /** Runs the reviewed plan. Resolves as soon as the job exists. */
  startBackup(planId: string): Promise<JobSummary>
  resumeJob(jobId: string): Promise<JobSummary>
  pauseJob(jobId: string): Promise<StopOutcome>
  cancelJob(jobId: string): Promise<StopOutcome>
  /** Only for a job this window runs: does not wait for the message in flight. */
  stopJobNow(jobId: string): Promise<void>
  listJobs(): Promise<JobSummary[]>
  getJob(jobId: string): Promise<JobDetailView>
  getReport(jobId: string): Promise<BackupReport>
  /** Opens the system's save dialog; `null` if the person closed it. */
  exportReport(jobId: string, format: ReportFormat): Promise<ExportedReport | null>
  /** Opens the system's folder picker; `null` if the person closed it. */
  chooseFolder(purpose: FolderPurpose): Promise<string | null>
  listArchives(): Promise<KnownArchive[]>
  inspectArchive(path: string): Promise<ArchiveSummary>
  verifyArchive(path: string, operationId: string): Promise<VerifySummary>
  onJobState(handler: (event: JobStateEvent) => void): Promise<Unlisten>
  onJobProgress(handler: (event: JobProgressEvent) => void): Promise<Unlisten>
  onJobFinished(handler: (event: JobFinishedEvent) => void): Promise<Unlisten>
  onVerifyProgress(handler: (event: VerifyProgressEvent) => void): Promise<Unlisten>
  /** The dry run of a restore: nothing is created or added. The plan stays in Rust under `plan.planId`. */
  planRestore(form: RestoreForm): Promise<RestorePlanOutcome>
  /** Runs the reviewed restore plan. Resolves as soon as the job exists. */
  startRestore(planId: string): Promise<JobSummary>
  getRestoreReport(jobId: string): Promise<RestoreReport>
  /** Reads what a migration would copy. Changes nothing. */
  planMigration(form: MigrationForm): Promise<MigrationPlanOutcome>
  /**
   * Runs a migration and resolves when it has ended, however it ended.
   * Its jobs report like any job; `onMigrationStep` says which part is in
   * hand, under `operationId`.
   */
  runMigration(form: MigrationForm, operationId: string): Promise<MigrationOutcome>
  onRestoreProgress(handler: (event: RestoreProgressEvent) => void): Promise<Unlisten>
  onMigrationStep(handler: (event: MigrationStepEvent) => void): Promise<Unlisten>
}

/** The event name, as `update::UPDATE_AVAILABLE_EVENT` in Rust. */
export const UPDATE_AVAILABLE = 'update_available'

/** The event name, as `accounts::INVENTORY_PROGRESS_EVENT` in Rust. */
export const INVENTORY_PROGRESS = 'inventory_progress'

/** The event names, as `backup::JOB_STATE_EVENT` and the others in Rust. */
export const JOB_STATE = 'job_state_changed'
export const JOB_PROGRESS = 'job_progress'
export const JOB_FINISHED = 'job_finished'
export const VERIFY_PROGRESS = 'verify_progress'

/** The event names, as `backup::RESTORE_PROGRESS_EVENT` and `transfer::MIGRATION_STEP_EVENT` in Rust. */
export const RESTORE_PROGRESS = 'restore_progress'
export const MIGRATION_STEP = 'migration_step'

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null
}

function isJobSummary(value: unknown): boolean {
  return isRecord(value) && typeof value.id === 'string' && typeof value.state === 'string'
}

function isJobStateEvent(value: unknown): value is JobStateEvent {
  return (
    isRecord(value) &&
    typeof value.revision === 'number' &&
    isJobSummary(value.job) &&
    (value.waitingBehind === null || typeof value.waitingBehind === 'number')
  )
}

function isJobProgressEvent(value: unknown): value is JobProgressEvent {
  if (!isRecord(value) || typeof value.revision !== 'number' || !isRecord(value.progress)) return false
  const progress = value.progress
  return (
    typeof progress.jobId === 'string' &&
    typeof progress.revision === 'number' &&
    typeof progress.phase === 'string' &&
    isRecord(progress.messages)
  )
}

function isJobFinishedEvent(value: unknown): value is JobFinishedEvent {
  return (
    isRecord(value) && typeof value.revision === 'number' && isJobSummary(value.job) && typeof value.hasReport === 'boolean'
  )
}

function isRestoreProgressEvent(value: unknown): value is RestoreProgressEvent {
  if (!isRecord(value) || typeof value.revision !== 'number' || !isRecord(value.progress)) return false
  const progress = value.progress
  return (
    typeof progress.jobId === 'string' &&
    typeof progress.revision === 'number' &&
    typeof progress.phase === 'string' &&
    isRecord(progress.counts)
  )
}

function isMigrationStepEvent(value: unknown): value is MigrationStepEvent {
  return (
    isRecord(value) &&
    typeof value.operationId === 'string' &&
    typeof value.revision === 'number' &&
    isRecord(value.step) &&
    typeof value.step.step === 'string'
  )
}

function isVerifyProgressEvent(value: unknown): value is VerifyProgressEvent {
  return (
    isRecord(value) &&
    typeof value.operationId === 'string' &&
    typeof value.revision === 'number' &&
    typeof value.messagesChecked === 'number' &&
    typeof value.messagesTotal === 'number'
  )
}

function isInventoryProgressEvent(value: unknown): value is InventoryProgressEvent {
  if (typeof value !== 'object' || value === null) return false
  const v = value as Record<string, unknown>
  const progress = v.progress as Record<string, unknown> | undefined
  return (
    typeof v.operationId === 'string' &&
    typeof v.revision === 'number' &&
    typeof progress === 'object' &&
    progress !== null &&
    typeof progress.position === 'number' &&
    typeof progress.total === 'number' &&
    typeof progress.stage === 'string' &&
    typeof progress.folder === 'object' &&
    progress.folder !== null
  )
}

function isUpdateAvailableEvent(value: unknown): value is UpdateAvailableEvent {
  if (typeof value !== 'object' || value === null) return false
  const v = value as Record<string, unknown>
  const update = v.update as Record<string, unknown> | undefined
  return (
    typeof v.id === 'string' &&
    typeof v.revision === 'number' &&
    typeof v.currentVersion === 'string' &&
    typeof v.installRoute === 'string' &&
    typeof update === 'object' &&
    update !== null &&
    typeof update.version === 'string'
  )
}

/**
 * Builds the API over a transport. Every rejection is turned into a
 * `MailSaveError`, so callers handle one error type.
 */
export function createApi(transport: Transport): MailSaveApi {
  const call = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
    try {
      return await transport.invoke<T>(command, args)
    } catch (reason) {
      throw toMailSaveError(reason)
    }
  }
  return {
    appInfo: () => call<AppInfo>('app_info'),
    getSettings: () => call<Settings>('get_settings'),
    updateSettings: (change) => call<Settings>('update_settings', { change }),
    checkUpdate: () => call<UpdateStatus>('check_update'),
    installUpdate: (options) =>
      call<InstallOutcome>('install_update', { pauseFirst: options?.pauseFirst ?? false }),
    openReleaseNotes: (version) => call<void>('open_release_notes', { version }),
    // Events are hints (spec 12): a payload that does not match the
    // contract is dropped rather than half-shown.
    onUpdateAvailable: (handler) =>
      transport.listen<unknown>(UPDATE_AVAILABLE, (payload) => {
        if (isUpdateAvailableEvent(payload)) handler(payload)
      }),
    listSecurityProfiles: () => call<ProfileOption[]>('list_security_profiles'),
    listAccounts: () => call<AccountSummary[]>('list_accounts'),
    saveAccount: (form, password) => call<SavedAccount>('save_account', { form, password }),
    setAccountPassword: (id, password) => call<AccountSummary>('set_account_password', { id, password }),
    removeAccount: (id) => call<RemovedAccount>('remove_account', { id }),
    testAccount: (id) => call<ConnectionTestReport>('test_account', { id }),
    listFolders: (id, options) =>
      call<FoldersOutcome>('list_folders', {
        id,
        inventory: options?.inventory ?? false,
        operationId: options?.operationId ?? null,
      }),
    cancelInventory: (operationId) => call<boolean>('cancel_inventory', { operationId }),
    inspectCertificate: (id) => call<CertificateInspection>('inspect_certificate', { id }),
    pinCertificate: (id, fingerprint) => call<AccountSummary>('pin_certificate', { id, fingerprint }),
    diagnoseAccount: (id) => call<DiagnosisOutcome>('diagnose_account', { id }),
    onInventoryProgress: (handler) =>
      transport.listen<unknown>(INVENTORY_PROGRESS, (payload) => {
        if (isInventoryProgressEvent(payload)) handler(payload)
      }),
    planBackup: (form) => call<PlanOutcome>('plan_backup', { form }),
    startBackup: (planId) => call<JobSummary>('start_backup', { planId }),
    resumeJob: (jobId) => call<JobSummary>('resume_job', { jobId }),
    pauseJob: (jobId) => call<StopOutcome>('pause_job', { jobId }),
    cancelJob: (jobId) => call<StopOutcome>('cancel_job', { jobId }),
    stopJobNow: (jobId) => call<void>('stop_job_now', { jobId }),
    listJobs: () => call<JobSummary[]>('list_jobs'),
    getJob: (jobId) => call<JobDetailView>('get_job', { jobId }),
    getReport: (jobId) => call<BackupReport>('get_report', { jobId }),
    exportReport: (jobId, format) => call<ExportedReport | null>('export_report', { jobId, format }),
    chooseFolder: (purpose) => call<string | null>('choose_folder', { purpose }),
    listArchives: () => call<KnownArchive[]>('list_archives'),
    inspectArchive: (path) => call<ArchiveSummary>('inspect_archive', { path }),
    verifyArchive: (path, operationId) => call<VerifySummary>('verify_archive', { path, operationId }),
    onJobState: (handler) =>
      transport.listen<unknown>(JOB_STATE, (payload) => {
        if (isJobStateEvent(payload)) handler(payload)
      }),
    onJobProgress: (handler) =>
      transport.listen<unknown>(JOB_PROGRESS, (payload) => {
        if (isJobProgressEvent(payload)) handler(payload)
      }),
    onJobFinished: (handler) =>
      transport.listen<unknown>(JOB_FINISHED, (payload) => {
        if (isJobFinishedEvent(payload)) handler(payload)
      }),
    onVerifyProgress: (handler) =>
      transport.listen<unknown>(VERIFY_PROGRESS, (payload) => {
        if (isVerifyProgressEvent(payload)) handler(payload)
      }),
    planRestore: (form) => call<RestorePlanOutcome>('plan_restore', { form }),
    startRestore: (planId) => call<JobSummary>('start_restore', { planId }),
    getRestoreReport: (jobId) => call<RestoreReport>('get_restore_report', { jobId }),
    planMigration: (form) => call<MigrationPlanOutcome>('plan_migration', { form }),
    runMigration: (form, operationId) => call<MigrationOutcome>('run_migration', { form, operationId }),
    onRestoreProgress: (handler) =>
      transport.listen<unknown>(RESTORE_PROGRESS, (payload) => {
        if (isRestoreProgressEvent(payload)) handler(payload)
      }),
    onMigrationStep: (handler) =>
      transport.listen<unknown>(MIGRATION_STEP, (payload) => {
        if (isMigrationStepEvent(payload)) handler(payload)
      }),
  }
}
