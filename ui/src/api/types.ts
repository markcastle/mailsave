/**
 * The command contract between the window and the Rust shell (spec section
 * 12), written out in TypeScript. Every type here mirrors a Rust type in
 * src-tauri/src and must change with it. Field names are camelCase because
 * the Rust side serialises with `rename_all = "camelCase"`.
 *
 * The specification asks for these types to be generated from Rust. Until
 * that generator is in place they are kept in step by hand, and the Rust
 * tests pin the JSON shapes.
 */

/** Mirrors `settings::Theme`. */
export type Theme = 'light' | 'dark' | 'system'

/** Mirrors `settings::Settings`. */
export interface Settings {
  theme: Theme
  /** Ask GitHub Releases for a newer version at all. On by default. */
  checkForUpdates: boolean
  /** Install a newer version without asking, once no job runs. Off by default. */
  autoUpdate: boolean
}

/** Mirrors `settings::SettingsChange`: only the fields present change. */
export type SettingsChange = Partial<Settings>

/** Mirrors `update::InstallRoute`. */
export type InstallRoute = 'inApp' | 'packageManager' | 'development'

/** Mirrors `update::AvailableUpdate`. */
export interface AvailableUpdate {
  version: string
  notesUrl: string
  publishedAt: string | null
}

/** Mirrors `update::UpdateStatus`. `available` is null when up to date. */
export interface UpdateStatus {
  currentVersion: string
  installRoute: InstallRoute
  available: AvailableUpdate | null
}

/** Mirrors `update::UpdateAvailableEvent`, the `update_available` payload. */
export interface UpdateAvailableEvent {
  /** The release version the event is about. */
  id: string
  /** Increases with every event; older revisions are ignored. */
  revision: number
  currentVersion: string
  installRoute: InstallRoute
  update: AvailableUpdate
}

/** Mirrors `update::InstallOutcome`. */
export type InstallOutcome =
  | { state: 'installing'; version: string }
  | { state: 'waitingForJob'; message: string }

/** Mirrors `app_info::AppInfo`. */
export interface AppInfo {
  name: string
  version: string
  licence: string
  commit: string
  repository: string
  installRoute: InstallRoute
}

/** Mirrors `error::ErrorCode`, plus `unexpected` for anything unshaped. */
export type ErrorCode =
  | 'settingsUnreadable'
  | 'settingsNotSaved'
  | 'updatesTurnedOff'
  | 'updateCheckFailed'
  | 'alreadyUpToDate'
  | 'updateInstallFailed'
  | 'updateNeedsPackageManager'
  | 'notAnInstalledRelease'
  | 'jobDidNotPause'
  | 'invalidRequest'
  | 'browserNotOpened'
  | 'unexpected'

/** Mirrors `error::AppError` as it arrives over IPC. */
export interface AppErrorShape {
  code: ErrorCode
  message: string
  retryable: boolean
  suggestedAction: string | null
  correlationId: string
}
