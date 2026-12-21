/**
 * The window's only way to talk to the Rust shell. Components use
 * `useApi()`; tests give `ApiProvider` an API built over a fake transport.
 */
export {
  createApi,
  INVENTORY_PROGRESS,
  JOB_FINISHED,
  JOB_PROGRESS,
  JOB_STATE,
  MIGRATION_STEP,
  RESTORE_PROGRESS,
  UPDATE_AVAILABLE,
  VERIFY_PROGRESS,
} from './client'
export type { MailSaveApi, Transport, Unlisten } from './client'
export { ApiProvider, useApi } from './context'
export { MailSaveError, describeError, toMailSaveError } from './errors'
export type * from './types'
