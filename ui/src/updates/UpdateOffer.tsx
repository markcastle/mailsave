import { describeError, toMailSaveError, useApi, type AvailableUpdate, type InstallRoute } from '../api'
import { Button } from '../components/Button'
import { installMessage, useInstallUpdate } from './useInstallUpdate'
import { useState } from 'react'

/** Pure: why Install is not offered for this kind of install, or null if it is. */
export function noInstallReason(route: InstallRoute): string | null {
  switch (route) {
    case 'inApp':
      return null
    case 'packageManager':
      return 'This copy was installed as a package, so update it by installing the new package from the release page.'
    case 'development':
      return 'This is a development build, so it cannot install updates. Released copies can.'
  }
}

/**
 * The actions for a newer release: Install (when this copy can update
 * itself) and What's new, which opens the release page in the browser.
 * Used by the banner and by Settings so both behave the same.
 */
export function UpdateOffer({ update, route }: { update: AvailableUpdate; route: InstallRoute }) {
  const api = useApi()
  const { state, install } = useInstallUpdate()
  const [linkError, setLinkError] = useState<string | null>(null)
  const reason = noInstallReason(route)
  const message = installMessage(state)
  const working = state.status === 'starting' || state.status === 'installing'

  const openNotes = () => {
    setLinkError(null)
    api.openReleaseNotes(update.version).catch((e: unknown) => setLinkError(describeError(toMailSaveError(e))))
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-3">
        {reason === null && (
          <Button variant="primary" onClick={() => void install()} unavailable={working}>
            Install
          </Button>
        )}
        <Button variant="link" onClick={openNotes}>
          What’s new in {update.version}
        </Button>
      </div>
      {reason !== null && <p className="text-sm text-muted-fg">{reason}</p>}
      <p role="status" className="text-sm text-fg empty:hidden">
        {message ?? ''}
      </p>
      {linkError !== null && (
        <p role="alert" className="text-sm text-danger">
          {linkError}
        </p>
      )}
    </div>
  )
}
