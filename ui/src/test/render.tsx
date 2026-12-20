import { render } from '@testing-library/react'
import type { ReactElement } from 'react'
import { ApiProvider, createApi, type AppInfo, type Settings } from '../api'
import { SettingsProvider } from '../settings/SettingsContext'
import { engine } from './engineFixtures'
import { fakeTransport } from './fakeTransport'

/** Settings as the shell's defaults. */
export const DEFAULT_SETTINGS: Settings = { theme: 'system', checkForUpdates: true, autoUpdate: false }

/** App info for a test build. */
export const TEST_INFO: AppInfo = {
  name: 'MailSave',
  version: '0.1.0',
  licence: 'MIT OR Apache-2.0',
  commit: 'abc1234',
  repository: 'https://github.com/markcastle/mailsave',
  installRoute: 'inApp',
}

type Handlers = Parameters<typeof fakeTransport>[0]

/**
 * Renders `ui` with an API over a fake transport. `get_settings`,
 * `update_settings`, `app_info`, `list_accounts`, `list_jobs` and
 * `list_archives` (none) and `list_security_profiles` (the engine's)
 * answer sensibly unless overridden.
 */
export function renderWithShell(ui: ReactElement, handlers: Handlers = {}, initial: Settings = DEFAULT_SETTINGS) {
  let settings = { ...initial }
  const fake = fakeTransport({
    get_settings: () => settings,
    update_settings: (args) => {
      settings = { ...settings, ...(args?.change as Partial<Settings>) }
      return settings
    },
    app_info: () => TEST_INFO,
    list_accounts: () => [],
    list_security_profiles: () => engine.profileOptions,
    list_jobs: () => [],
    list_archives: () => [],
    ...handlers,
  })
  const result = render(
    <ApiProvider api={createApi(fake.transport)}>
      <SettingsProvider>{ui}</SettingsProvider>
    </ApiProvider>,
  )
  return { ...result, ...fake }
}
