import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { engine } from '../test/engineFixtures'
import { shellError } from '../test/fakeTransport'
import { renderWithShell } from '../test/render'
import { App } from './App'
import { SCREENS } from './navigation'

describe('App frame', () => {
  it('opens on the Dashboard with an honest empty state', async () => {
    renderWithShell(<App />)
    expect(screen.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeInTheDocument()
    expect(await screen.findByRole('heading', { name: 'No accounts yet' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Dashboard' })).toHaveAttribute('aria-current', 'page')
  })

  it('shows Migrate and Restore as unavailable, reachable and explained, and Back up as needing an account', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />)
    await screen.findByRole('heading', { name: 'No accounts yet' })
    for (const name of ['Migrate', 'Restore']) {
      const button = screen.getByRole('button', { name })
      expect(button).toHaveAttribute('aria-disabled', 'true')
      expect(button).toHaveAccessibleDescription(/Not built yet/)
      expect(button).not.toBeDisabled()
      await user.click(button)
    }
    const backUp = screen.getByRole('button', { name: 'Back up' })
    expect(backUp).toHaveAttribute('aria-disabled', 'true')
    expect(backUp).toHaveAccessibleDescription('Add an account first to back it up.')
    await user.click(backUp)
    expect(screen.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeInTheDocument()
  })

  it('leads Back up on the Dashboard to choosing an account', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />, { list_accounts: () => engine.accountListMixed })
    await user.click(await screen.findByRole('button', { name: 'Back up' }))
    expect(screen.getByRole('heading', { level: 1, name: 'Accounts' })).toBeInTheDocument()
    expect(await screen.findByText('Choose the account to back up, then press its Back up button.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Back up Old box' }))
    expect(screen.getByRole('heading', { name: 'Back up Old box' })).toHaveFocus()
  })

  it('reaches every screen from the navigation and moves focus to it', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />)
    const nav = within(screen.getByRole('navigation', { name: 'Main' }))
    for (const target of SCREENS) {
      await user.click(nav.getByRole('button', { name: target.label }))
      expect(await screen.findByRole('heading', { level: 1, name: target.label })).toBeInTheDocument()
      expect(nav.getByRole('button', { name: target.label })).toHaveAttribute('aria-current', 'page')
    }
    expect(screen.getByRole('main')).toHaveFocus()
  })

  it('leads from the empty Dashboard to the Add account form', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />)
    await user.click(await screen.findByRole('button', { name: 'Add account' }))
    expect(screen.getByRole('heading', { level: 1, name: 'Accounts' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Add an account' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Accounts' })).toHaveAttribute('aria-current', 'page')
  })

  it('shows the real account count on the Dashboard and opens Accounts from it', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />, { list_accounts: () => engine.accountListMixed })
    expect(await screen.findByText(/accounts are saved\./)).toHaveTextContent(
      `${engine.accountListMixed.length} accounts are saved.`,
    )
    expect(screen.getByText(/uses? a weak security profile/)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Open Accounts' }))
    expect(await screen.findByRole('list', { name: 'Saved accounts' })).toBeInTheDocument()
  })

  it('opens Jobs from the Dashboard', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />, { list_accounts: () => engine.accountListMixed })
    await user.click(await screen.findByRole('button', { name: 'Open Jobs' }))
    expect(screen.getByRole('heading', { level: 1, name: 'Jobs' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Jobs' })).toHaveAttribute('aria-current', 'page')
  })

  it('says so when the Dashboard cannot load the accounts', async () => {
    renderWithShell(<App />, {
      list_accounts: () => Promise.reject(shellError('databaseFailed', 'MailSave could not open its database.')),
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('MailSave could not open its database.')
  })

  it('shows calm empty Archives and Jobs screens that lead to a first backup', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />)
    const nav = within(screen.getByRole('navigation', { name: 'Main' }))
    for (const [label, empty] of [
      ['Archives', 'No archives yet'],
      ['Jobs', 'No jobs yet'],
    ] as const) {
      await user.click(nav.getByRole('button', { name: label }))
      expect(await screen.findByRole('heading', { name: empty })).toBeInTheDocument()
      expect(screen.getByText(/from the Accounts screen/)).toBeInTheDocument()
    }
  })

  it('starts keyboard travel with a skip link to the content', async () => {
    const user = userEvent.setup()
    renderWithShell(<App />)
    await user.tab()
    expect(screen.getByRole('link', { name: 'Skip to content' })).toHaveFocus()
    await user.tab()
    expect(screen.getByRole('button', { name: 'Dashboard' })).toHaveFocus()
  })
})
