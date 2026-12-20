import type { AppErrorShape, ErrorCode } from './types'

const ALL_CODES = [
  'settingsUnreadable',
  'settingsNotSaved',
  'updatesTurnedOff',
  'updateCheckFailed',
  'alreadyUpToDate',
  'updateInstallFailed',
  'updateNeedsPackageManager',
  'notAnInstalledRelease',
  'jobDidNotPause',
  'invalidRequest',
  'browserNotOpened',
  'databaseFailed',
  'accountNotFound',
  'invalidAccount',
  'acknowledgementRequired',
  'credentialStoreUnavailable',
  'credentialStoreFailed',
  'accountInUse',
  'certificateChanged',
  'jobNotFound',
  'jobStateConflict',
  'planExpired',
  'archiveFailed',
  'reportUnavailable',
  'exportFailed',
  'fileExists',
  'unexpected',
] as const satisfies readonly ErrorCode[]

// Fails to compile if Rust gains an error code this list does not have.
type Missing = Exclude<ErrorCode, (typeof ALL_CODES)[number]>
const everyCodeIsKnown: Missing extends never ? true : Missing = true
void everyCodeIsKnown

const KNOWN_CODES: ReadonlySet<string> = new Set<string>(ALL_CODES)

/**
 * An error from the shell, with the fields section 12 promises: a stable
 * code, a message for the person, whether retrying could help, a suggested
 * next step and a correlation ID that also appears in the log.
 */
export class MailSaveError extends Error implements AppErrorShape {
  readonly code: ErrorCode
  readonly retryable: boolean
  readonly suggestedAction: string | null
  readonly correlationId: string

  constructor(shape: AppErrorShape) {
    super(shape.message)
    this.name = 'MailSaveError'
    this.code = shape.code
    this.retryable = shape.retryable
    this.suggestedAction = shape.suggestedAction
    this.correlationId = shape.correlationId
  }
}

function isAppErrorShape(value: unknown): value is AppErrorShape {
  if (typeof value !== 'object' || value === null) return false
  const v = value as Record<string, unknown>
  return (
    typeof v.code === 'string' &&
    KNOWN_CODES.has(v.code) &&
    typeof v.message === 'string' &&
    typeof v.retryable === 'boolean' &&
    typeof v.correlationId === 'string' &&
    (v.suggestedAction === null || typeof v.suggestedAction === 'string')
  )
}

/**
 * Turns whatever a rejected `invoke` produced into a `MailSaveError`.
 * The shell always rejects with an `AppError`; anything else (a Tauri
 * argument error, a missing command) becomes code `unexpected` with the
 * original text kept, so nothing is hidden.
 */
export function toMailSaveError(reason: unknown): MailSaveError {
  if (reason instanceof MailSaveError) return reason
  if (isAppErrorShape(reason)) return new MailSaveError(reason)
  const text =
    reason instanceof Error ? reason.message : typeof reason === 'string' ? reason : 'Unknown error'
  return new MailSaveError({
    code: 'unexpected',
    message: `Something went wrong inside MailSave: ${text}`,
    retryable: false,
    suggestedAction: null,
    correlationId: 'none',
  })
}

/** One line for the screen: the message, then the next step if there is one. */
export function describeError(error: MailSaveError): string {
  return error.suggestedAction ? `${error.message} ${error.suggestedAction}` : error.message
}
