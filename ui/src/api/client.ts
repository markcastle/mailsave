import { toMailSaveError } from './errors'
import type {
  AccountForm,
  AccountSummary,
  AppInfo,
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
}

/** The event name, as `update::UPDATE_AVAILABLE_EVENT` in Rust. */
export const UPDATE_AVAILABLE = 'update_available'

/** The event name, as `accounts::INVENTORY_PROGRESS_EVENT` in Rust. */
export const INVENTORY_PROGRESS = 'inventory_progress'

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
  }
}
