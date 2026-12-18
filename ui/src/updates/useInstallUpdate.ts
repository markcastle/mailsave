import { useCallback, useState } from 'react'
import { describeError, toMailSaveError, useApi } from '../api'

/** Where an install request is. */
export type InstallState =
  | { status: 'idle' }
  | { status: 'starting' }
  | { status: 'installing'; version: string }
  | { status: 'waiting'; message: string }
  | { status: 'failed'; message: string }

/**
 * Asks the shell to install the newer version. The shell decides whether
 * it can go now or must wait for a running job (UP-5); this hook only
 * reports what it said.
 */
export function useInstallUpdate() {
  const api = useApi()
  const [state, setState] = useState<InstallState>({ status: 'idle' })

  const install = useCallback(async () => {
    setState({ status: 'starting' })
    try {
      const outcome = await api.installUpdate()
      setState(
        outcome.state === 'installing'
          ? { status: 'installing', version: outcome.version }
          : { status: 'waiting', message: outcome.message },
      )
    } catch (reason) {
      setState({ status: 'failed', message: describeError(toMailSaveError(reason)) })
    }
  }, [api])

  return { state, install }
}

/** Pure: the sentence to show for an install state, or null when idle. */
export function installMessage(state: InstallState): string | null {
  switch (state.status) {
    case 'idle':
      return null
    case 'starting':
      return 'Downloading and checking the update…'
    case 'installing':
      return `Installing MailSave ${state.version}. MailSave restarts when it is done.`
    case 'waiting':
      return state.message
    case 'failed':
      return state.message
  }
}
