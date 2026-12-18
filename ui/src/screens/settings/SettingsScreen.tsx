import { useEffect, useState } from 'react'
import { describeError, toMailSaveError, useApi, type AppInfo } from '../../api'
import { PageHeader } from '../../components/PageHeader'
import { useSettings } from '../../settings/SettingsContext'
import { AboutSection } from './AboutSection'
import { ThemeSection } from './ThemeSection'
import { UpdatesSection } from './UpdatesSection'

/**
 * Settings. Today: theme, updates and about. More settings (default archive
 * folder, connections per server, timeouts, logging) arrive with the
 * features they control.
 */
export function SettingsScreen() {
  const api = useApi()
  const { state } = useSettings()
  const [info, setInfo] = useState<AppInfo | null>(null)
  const [infoError, setInfoError] = useState<string | null>(null)

  useEffect(() => {
    let live = true
    api.appInfo().then(
      (found) => live && setInfo(found),
      (reason: unknown) => live && setInfoError(describeError(toMailSaveError(reason))),
    )
    return () => {
      live = false
    }
  }, [api])

  return (
    <>
      <PageHeader title="Settings" summary="How MailSave looks and how it keeps itself up to date." />
      {state.status === 'loading' && <p className="text-sm text-muted-fg">Loading settings…</p>}
      {state.status === 'failed' && (
        <p role="alert" className="text-sm text-danger">
          {describeError(state.error)}
        </p>
      )}
      {state.status === 'ready' && (
        <div className="flex flex-col gap-5">
          <ThemeSection theme={state.settings.theme} />
          <UpdatesSection settings={state.settings} info={info} />
          <AboutSection info={info} error={infoError} />
        </div>
      )}
    </>
  )
}
