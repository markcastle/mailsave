import { useState } from 'react'
import { describeError, toMailSaveError, useApi, type AppInfo, type Settings, type UpdateStatus } from '../../api'
import { Button } from '../../components/Button'
import { Section } from '../../components/Section'
import { Switch } from '../../components/Switch'
import { useSettings } from '../../settings/SettingsContext'
import { UpdateOffer } from '../../updates/UpdateOffer'

type CheckState =
  | { status: 'idle' }
  | { status: 'checking' }
  | { status: 'done'; result: UpdateStatus }
  | { status: 'failed'; message: string }

const TURNED_OFF = 'Turn on "Check for updates" to look for a new version.'

/**
 * Updates in Settings (UP-4): the running version, a Check for updates
 * button that answers in one line, and the two switches. Checks go only to
 * GitHub Releases and send nothing but the request itself (SE-8).
 */
export function UpdatesSection({ settings, info }: { settings: Settings; info: AppInfo | null }) {
  const api = useApi()
  const { change } = useSettings()
  const [check, setCheck] = useState<CheckState>({ status: 'idle' })
  const [saving, setSaving] = useState<keyof Settings | null>(null)
  const [saveError, setSaveError] = useState<string | null>(null)

  const runCheck = async () => {
    setCheck({ status: 'checking' })
    try {
      setCheck({ status: 'done', result: await api.checkUpdate() })
    } catch (reason) {
      setCheck({ status: 'failed', message: describeError(toMailSaveError(reason)) })
    }
  }

  const toggle = async (key: 'checkForUpdates' | 'autoUpdate', value: boolean) => {
    setSaving(key)
    setSaveError(null)
    const failed = await change({ [key]: value })
    setSaving(null)
    if (failed) setSaveError(describeError(failed))
  }

  const checksOff = !settings.checkForUpdates

  return (
    <Section title="Updates">
      <p className="text-sm text-fg">
        {info ? `You have MailSave ${info.version}.` : 'Reading the version…'}
      </p>

      <div className="mt-3 flex flex-col gap-2">
        <div className="flex flex-wrap items-center gap-3">
          <Button
            onClick={() => void runCheck()}
            unavailable={checksOff || check.status === 'checking'}
            aria-describedby={checksOff ? 'check-turned-off' : undefined}
          >
            Check for updates
          </Button>
          {checksOff && (
            <span id="check-turned-off" className="text-sm text-muted-fg">
              {TURNED_OFF}
            </span>
          )}
        </div>
        <CheckResult check={check} />
      </div>

      <div className="mt-4 divide-y divide-line border-t border-line">
        <Switch
          label="Check for updates"
          description="Once an hour, ask GitHub Releases whether a newer MailSave exists. Nothing about you or your mail is sent."
          checked={settings.checkForUpdates}
          busy={saving === 'checkForUpdates'}
          onChange={(value) => void toggle('checkForUpdates', value)}
        />
        <Switch
          label="Install updates automatically"
          description="When off, MailSave tells you about a new version and waits for you. When on, it installs it once no job is running."
          checked={settings.autoUpdate}
          busy={saving === 'autoUpdate'}
          unavailableReason={checksOff ? TURNED_OFF : undefined}
          onChange={(value) => void toggle('autoUpdate', value)}
        />
      </div>
      {saveError !== null && (
        <p role="alert" className="mt-2 text-sm text-danger">
          {saveError}
        </p>
      )}
    </Section>
  )
}

function CheckResult({ check }: { check: CheckState }) {
  switch (check.status) {
    case 'idle':
      return <p role="status" className="sr-only" />
    case 'checking':
      return (
        <p role="status" className="text-sm text-muted-fg">
          Checking…
        </p>
      )
    case 'failed':
      return (
        <p role="alert" className="text-sm text-danger">
          {check.message}
        </p>
      )
    case 'done': {
      const { available, installRoute } = check.result
      if (available === null) {
        return (
          <p role="status" className="text-sm text-fg">
            MailSave is up to date.
          </p>
        )
      }
      return (
        <div className="flex flex-col gap-2">
          <p role="status" className="text-sm font-medium text-fg">
            MailSave {available.version} is available.
          </p>
          <UpdateOffer update={available} route={installRoute} />
        </div>
      )
    }
  }
}
