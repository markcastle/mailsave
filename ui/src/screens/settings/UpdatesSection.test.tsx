import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { shellError } from '../../test/fakeTransport'
import { DEFAULT_SETTINGS, renderWithShell } from '../../test/render'
import { SettingsScreen } from './SettingsScreen'

async function updates() {
  return within(await screen.findByRole('region', { name: 'Updates' }))
}

describe('Settings: Updates', () => {
  it('shows the running version from the shell', async () => {
    renderWithShell(<SettingsScreen />)
    const section = await updates()
    expect(await section.findByText('You have MailSave 0.1.0.')).toBeInTheDocument()
  })

  it('answers Check for updates in one line when up to date', async () => {
    const user = userEvent.setup()
    renderWithShell(<SettingsScreen />, {
      check_update: () => ({ currentVersion: '0.1.0', installRoute: 'inApp', available: null }),
    })
    const section = await updates()
    await user.click(section.getByRole('button', { name: 'Check for updates' }))
    expect(await section.findByRole('status')).toHaveTextContent('MailSave is up to date.')
  })

  it('offers Install when a newer version is found', async () => {
    const user = userEvent.setup()
    const shell = renderWithShell(<SettingsScreen />, {
      check_update: () => ({
        currentVersion: '0.1.0',
        installRoute: 'inApp',
        available: { version: '0.2.0', notesUrl: 'https://github.com/markcastle/mailsave/releases/tag/v0.2.0', publishedAt: null },
      }),
      install_update: () => ({ state: 'installing', version: '0.2.0' }),
    })
    const section = await updates()
    await user.click(section.getByRole('button', { name: 'Check for updates' }))
    expect(await section.findByText('MailSave 0.2.0 is available.')).toBeInTheDocument()
    await user.click(section.getByRole('button', { name: 'Install' }))
    expect(shell.calls.map((c) => c.command)).toContain('install_update')
  })

  it('shows why a check failed and what to do next', async () => {
    const user = userEvent.setup()
    renderWithShell(<SettingsScreen />, {
      check_update: () =>
        Promise.reject(
          shellError('updateCheckFailed', 'MailSave could not check for updates.', 'Check your internet connection.'),
        ),
    })
    const section = await updates()
    await user.click(section.getByRole('button', { name: 'Check for updates' }))
    expect(await section.findByRole('alert')).toHaveTextContent(
      'MailSave could not check for updates. Check your internet connection.',
    )
  })

  it('has automatic install off and checking on by default', async () => {
    renderWithShell(<SettingsScreen />)
    const section = await updates()
    expect(section.getByRole('switch', { name: 'Check for updates' })).toHaveAttribute('aria-checked', 'true')
    expect(section.getByRole('switch', { name: 'Install updates automatically' })).toHaveAttribute(
      'aria-checked',
      'false',
    )
  })

  it('saves Install updates automatically through the shell', async () => {
    const user = userEvent.setup()
    const shell = renderWithShell(<SettingsScreen />)
    const section = await updates()
    await user.click(section.getByRole('switch', { name: 'Install updates automatically' }))
    expect(shell.calls).toContainEqual({ command: 'update_settings', args: { change: { autoUpdate: true } } })
    expect(section.getByRole('switch', { name: 'Install updates automatically' })).toHaveAttribute('aria-checked', 'true')
  })

  it('toggles from the keyboard', async () => {
    const user = userEvent.setup()
    const shell = renderWithShell(<SettingsScreen />)
    const section = await updates()
    section.getByRole('switch', { name: 'Check for updates' }).focus()
    await user.keyboard(' ')
    expect(shell.calls).toContainEqual({ command: 'update_settings', args: { change: { checkForUpdates: false } } })
  })

  it('with checks turned off, cannot check and cannot auto-install, and says why', async () => {
    const user = userEvent.setup()
    const shell = renderWithShell(<SettingsScreen />, {}, { ...DEFAULT_SETTINGS, checkForUpdates: false })
    const section = await updates()
    const check = section.getByRole('button', { name: 'Check for updates' })
    expect(check).toHaveAttribute('aria-disabled', 'true')
    expect(check).toHaveAccessibleDescription(/Turn on "Check for updates"/)
    await user.click(check)
    const auto = section.getByRole('switch', { name: 'Install updates automatically' })
    expect(auto).toHaveAttribute('aria-disabled', 'true')
    await user.click(auto)
    expect(shell.calls.map((c) => c.command)).not.toContain('check_update')
    expect(shell.calls.map((c) => c.command)).not.toContain('update_settings')
  })

  it('says so when a switch cannot be saved, and leaves it as it was', async () => {
    const user = userEvent.setup()
    renderWithShell(<SettingsScreen />, {
      update_settings: () => Promise.reject(shellError('settingsNotSaved', 'MailSave could not save your settings.')),
    })
    const section = await updates()
    await user.click(section.getByRole('switch', { name: 'Install updates automatically' }))
    expect(await section.findByRole('alert')).toHaveTextContent('could not save your settings')
    expect(section.getByRole('switch', { name: 'Install updates automatically' })).toHaveAttribute(
      'aria-checked',
      'false',
    )
  })
})

describe('Settings: loading and About', () => {
  it('shows version, licence and build in About', async () => {
    renderWithShell(<SettingsScreen />)
    const about = within(await screen.findByRole('region', { name: 'About' }))
    expect(await about.findByText('MIT or Apache 2.0, whichever you prefer')).toBeInTheDocument()
    expect(about.getByText('abc1234')).toBeInTheDocument()
  })

  it('says when the settings could not be loaded', async () => {
    renderWithShell(<SettingsScreen />, {
      get_settings: () => Promise.reject(shellError('settingsUnreadable', 'The settings file could not be read.')),
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('The settings file could not be read.')
  })

  it('says when the build facts could not be read', async () => {
    renderWithShell(<SettingsScreen />, { app_info: () => Promise.reject(new Error('gone')) })
    const about = within(await screen.findByRole('region', { name: 'About' }))
    expect(await about.findByRole('alert')).toHaveTextContent('gone')
  })
})
