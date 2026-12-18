import { act, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { UPDATE_AVAILABLE, type InstallRoute, type UpdateAvailableEvent } from '../api'
import { shellError } from '../test/fakeTransport'
import { renderWithShell } from '../test/render'
import { UpdateBanner } from './UpdateBanner'
import { installMessage } from './useInstallUpdate'
import { noInstallReason } from './UpdateOffer'

function offer(version: string, revision: number, installRoute: InstallRoute = 'inApp'): UpdateAvailableEvent {
  return {
    id: version,
    revision,
    currentVersion: '0.1.0',
    installRoute,
    update: { version, notesUrl: `https://github.com/markcastle/mailsave/releases/tag/v${version}`, publishedAt: null },
  }
}

async function renderBanner(handlers: Parameters<typeof renderWithShell>[1] = {}) {
  const shell = renderWithShell(<UpdateBanner />, handlers)
  await waitFor(() => expect(shell.listening(UPDATE_AVAILABLE)).toBe(1))
  return shell
}

describe('UpdateBanner', () => {
  it('shows nothing until the shell says an update is available', async () => {
    await renderBanner()
    expect(screen.queryByRole('region', { name: 'Update available' })).not.toBeInTheDocument()
  })

  it('says which version is available, with Install and What’s new', async () => {
    const shell = await renderBanner()
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    const banner = screen.getByRole('region', { name: 'Update available' })
    expect(banner).toHaveTextContent('MailSave 0.2.0 is available.')
    expect(screen.getByRole('button', { name: 'Install' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'What’s new in 0.2.0' })).toBeInTheDocument()
  })

  it('installs only when Install is pressed, and says what is happening', async () => {
    const user = userEvent.setup()
    const shell = await renderBanner({ install_update: () => ({ state: 'installing', version: '0.2.0' }) })
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    expect(shell.calls.some((c) => c.command === 'install_update')).toBe(false)

    await user.click(screen.getByRole('button', { name: 'Install' }))

    expect(await screen.findByRole('status')).toHaveTextContent('Installing MailSave 0.2.0. MailSave restarts')
    expect(shell.calls).toContainEqual({ command: 'install_update', args: { pauseFirst: false } })
  })

  it('passes on the shell’s message when the update waits for a job', async () => {
    const user = userEvent.setup()
    const shell = await renderBanner({
      install_update: () => ({ state: 'waitingForJob', message: 'MailSave will update once the running job finishes.' }),
    })
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    await user.click(screen.getByRole('button', { name: 'Install' }))
    expect(await screen.findByRole('status')).toHaveTextContent('once the running job finishes')
  })

  it('shows a failed install with the suggested next step', async () => {
    const user = userEvent.setup()
    const shell = await renderBanner({
      install_update: () =>
        Promise.reject(shellError('updateInstallFailed', 'MailSave could not install the update.', 'Try again.')),
    })
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    await user.click(screen.getByRole('button', { name: 'Install' }))
    expect(await screen.findByRole('status')).toHaveTextContent('MailSave could not install the update. Try again.')
  })

  it('opens the release notes through the shell', async () => {
    const user = userEvent.setup()
    const shell = await renderBanner({ open_release_notes: () => undefined })
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    await user.click(screen.getByRole('button', { name: 'What’s new in 0.2.0' }))
    expect(shell.calls).toContainEqual({ command: 'open_release_notes', args: { version: '0.2.0' } })
  })

  it('says so when the browser cannot be opened', async () => {
    const user = userEvent.setup()
    const shell = await renderBanner({
      open_release_notes: () => Promise.reject(shellError('browserNotOpened', 'MailSave could not open your web browser.')),
    })
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    await user.click(screen.getByRole('button', { name: 'What’s new in 0.2.0' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('could not open your web browser')
  })

  it('can be put away, and comes back only for a newer version', async () => {
    const user = userEvent.setup()
    const shell = await renderBanner()
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    await user.click(screen.getByRole('button', { name: /Not now/ }))
    expect(screen.queryByRole('region', { name: 'Update available' })).not.toBeInTheDocument()

    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 2)))
    expect(screen.queryByRole('region', { name: 'Update available' })).not.toBeInTheDocument()

    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.3.0', 3)))
    expect(screen.getByRole('region', { name: 'Update available' })).toHaveTextContent('MailSave 0.3.0 is available.')
  })

  it('ignores an older event that arrives late', async () => {
    const shell = await renderBanner()
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.3.0', 5)))
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 4)))
    expect(screen.getByRole('region', { name: 'Update available' })).toHaveTextContent('MailSave 0.3.0')
  })

  it('does not offer Install for a package-managed copy, and says how to update', async () => {
    const shell = await renderBanner()
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1, 'packageManager')))
    expect(screen.queryByRole('button', { name: 'Install' })).not.toBeInTheDocument()
    expect(screen.getByText(/installed as a package/)).toBeInTheDocument()
  })

  it('stops listening when it goes away', async () => {
    const shell = await renderBanner()
    shell.unmount()
    expect(shell.listening(UPDATE_AVAILABLE)).toBe(0)
  })

  it('the dismiss button names what it hides for screen readers', async () => {
    const shell = await renderBanner()
    act(() => shell.emit(UPDATE_AVAILABLE, offer('0.2.0', 1)))
    expect(screen.getByRole('button', { name: 'Not now, hide the MailSave 0.2.0 update' })).toBeInTheDocument()
  })
})

describe('install wording', () => {
  it('has a sentence for every state but idle', () => {
    expect(installMessage({ status: 'idle' })).toBeNull()
    expect(installMessage({ status: 'starting' })).toMatch(/Downloading/)
    expect(installMessage({ status: 'waiting', message: 'Wait.' })).toBe('Wait.')
    expect(installMessage({ status: 'failed', message: 'No.' })).toBe('No.')
  })

  it('explains every route that cannot install', () => {
    expect(noInstallReason('inApp')).toBeNull()
    expect(noInstallReason('packageManager')).toMatch(/package/)
    expect(noInstallReason('development')).toMatch(/development build/)
  })
})
