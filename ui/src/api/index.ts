/**
 * The window's only way to talk to the Rust shell. Components use
 * `useApi()`; tests give `ApiProvider` an API built over a fake transport.
 */
export { createApi, INVENTORY_PROGRESS, UPDATE_AVAILABLE } from './client'
export type { MailSaveApi, Transport, Unlisten } from './client'
export { ApiProvider, useApi } from './context'
export { MailSaveError, describeError, toMailSaveError } from './errors'
export type * from './types'
