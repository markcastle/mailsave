import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { toMailSaveError, useApi, type MailSaveError, type Settings, type SettingsChange } from '../api'

/** Where the settings are in their life: loading, ready, or failed to load. */
export type SettingsState =
  | { status: 'loading' }
  | { status: 'ready'; settings: Settings }
  | { status: 'failed'; error: MailSaveError }

interface SettingsContextValue {
  state: SettingsState
  /** Saves a change. Resolves to the error if it failed, so the caller can show it next to the control. */
  change(change: SettingsChange): Promise<MailSaveError | null>
}

const SettingsContext = createContext<SettingsContextValue | null>(null)

/**
 * Loads the settings once from the shell and shares them. A change is
 * saved first and shown after, so the screen never claims a setting the
 * shell did not keep.
 */
export function SettingsProvider({ children }: { children: ReactNode }) {
  const api = useApi()
  const [state, setState] = useState<SettingsState>({ status: 'loading' })

  useEffect(() => {
    let live = true
    api.getSettings().then(
      (settings) => live && setState({ status: 'ready', settings }),
      (reason: unknown) => live && setState({ status: 'failed', error: toMailSaveError(reason) }),
    )
    return () => {
      live = false
    }
  }, [api])

  const change = useCallback(
    async (requested: SettingsChange) => {
      try {
        const settings = await api.updateSettings(requested)
        setState({ status: 'ready', settings })
        return null
      } catch (reason) {
        return toMailSaveError(reason)
      }
    },
    [api],
  )

  const value = useMemo(() => ({ state, change }), [state, change])
  return <SettingsContext.Provider value={value}>{children}</SettingsContext.Provider>
}

/** The shared settings and the way to change them. */
export function useSettings(): SettingsContextValue {
  const value = useContext(SettingsContext)
  if (value === null) throw new Error('useSettings needs a SettingsProvider above it')
  return value
}
