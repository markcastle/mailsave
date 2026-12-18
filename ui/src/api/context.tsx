import { createContext, useContext, type ReactNode } from 'react'
import type { MailSaveApi } from './client'

const ApiContext = createContext<MailSaveApi | null>(null)

/** Makes an API available to every screen below it. */
export function ApiProvider({ api, children }: { api: MailSaveApi; children: ReactNode }) {
  return <ApiContext.Provider value={api}>{children}</ApiContext.Provider>
}

/** The API given to the nearest `ApiProvider`. */
export function useApi(): MailSaveApi {
  const api = useContext(ApiContext)
  if (api === null) throw new Error('useApi needs an ApiProvider above it')
  return api
}
