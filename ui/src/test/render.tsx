import { render } from '@testing-library/react'
import type { ReactElement } from 'react'
import { ApiProvider, createApi, type AppInfo, type Settings } from '../api'
import { SettingsProvider } from '../settings/SettingsContext'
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
 * `update_settings` and `app_info` answer sensibly unless overridden.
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
    ...handlers,
  })
  const result = render(
    <ApiProvider api={createApi(fake.transport)}>
      <SettingsProvider>{ui}</SettingsProvider>
    </ApiProvider>,
  )
  return { ...result, ...fake }
}
