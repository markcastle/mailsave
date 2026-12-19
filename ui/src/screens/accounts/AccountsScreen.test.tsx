import { screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { engine } from '../../test/engineFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { AccountsScreen } from './AccountsScreen'

const accounts = engine.accountListMixed

function card(name: string) {
  return within(screen.getByRole('article', { name }))
}

describe('Accounts: the list', () => {
  it('shows each account with its server, user, badge, last test and actions', async () => {
    renderWithShell(<AccountsScreen />, { list_accounts: () => accounts })
    expect(await screen.findByRole('list', { name: 'Saved accounts' })).toBeInTheDocument()
    expect(screen.getAllByRole('article')).toHaveLength(accounts.length)

    const old = card('Old box')
    expect(old.getByText('127.0.0.1:11143')).toBeInTheDocument()
    expect(old.getByText('ada')).toBeInTheDocument()
    expect(old.getByText('ada@old.example')).toBeInTheDocument()
    expect(old.getByText('Passed, 2026-12-19 10:00 UTC')).toBeInTheDocument()
    expect(old.getByText("Saved in this computer's credential store")).toBeInTheDocument()
    for (const action of ['Test', 'Folders', 'Edit', 'Remove']) {
      expect(old.getByRole('button', { name: new RegExp(`^${action}`) })).toBeInTheDocument()
    }

    expect(card('Gone').getByText('Failed while connecting, 2026-12-19 10:00 UTC')).toBeInTheDocument()
    expect(card('Home server').getByText('Pinned certificate')).toBeInTheDocument()
    expect(card('Museum').getByText('Strict')).toBeInTheDocument()
  })

  it('gives weak profiles a permanent warning badge in words, not only colour (SEC-5)', async () => {
    renderWithShell(<AccountsScreen />, { list_accounts: () => accounts })
    const badge = (await screen.findByRole('article', { name: 'Old box' })).querySelector('span.rounded-full')
    expect(badge).toHaveTextContent('Warning: Plaintext: not encrypted')
    expect(card('Museum').queryByText(/Warning:/)).not.toBeInTheDocument()
  })

  it('says that a Microsoft 365 account cannot sign in yet', async () => {
    const microsoft = { ...engine.accountList[0]!, authMode: 'microsoft_oauth' }
    renderWithShell(<AccountsScreen />, { list_accounts: () => [microsoft] })
    expect(await screen.findByText('Microsoft 365 sign-in (arrives in a later version)')).toBeInTheDocument()
  })

  it('says when a password is kept only until MailSave closes', async () => {
    const session = { ...engine.accountList[0]!, secretStorage: 'session_only' }
    renderWithShell(<AccountsScreen />, { list_accounts: () => [session] })
    expect(await screen.findByText('Not saved: kept only until MailSave closes')).toBeInTheDocument()
  })

  it('leads an empty list to Add account', async () => {
    const user = userEvent.setup()
    renderWithShell(<AccountsScreen />)
    expect(await screen.findByRole('heading', { name: 'No accounts yet' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    expect(screen.getByRole('heading', { name: 'Add an account' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Back to accounts' }))
    expect(await screen.findByRole('heading', { name: 'No accounts yet' })).toBeInTheDocument()
  })

  it('says so when the accounts cannot be loaded', async () => {
    renderWithShell(<AccountsScreen />, {
      list_accounts: () => Promise.reject(shellError('databaseFailed', 'MailSave could not open its database.')),
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('MailSave could not open its database.')
  })

  it('opens the edit form filled in from the account', async () => {
    const user = userEvent.setup()
    renderWithShell(<AccountsScreen />, { list_accounts: () => accounts })
    await user.click(await screen.findByRole('button', { name: 'Edit Old box' }))
    expect(screen.getByRole('heading', { name: 'Edit Old box' })).toBeInTheDocument()
    expect(screen.getByLabelText('Server')).toHaveValue('127.0.0.1')
    expect(screen.getByLabelText('Port')).toHaveValue('11143')
    expect(screen.getByRole('radio', { name: /^Plaintext/ })).toBeChecked()
    expect(screen.getByLabelText('Password')).toHaveValue('')
    expect(screen.getByLabelText('Password')).toHaveAccessibleDescription(/Leave empty to keep/)
  })
})

describe('Accounts: adding', () => {
  it('adds an account through the form and shows it in the list with the engine warnings', async () => {
    const user = userEvent.setup()
    let listed: typeof accounts = []
    renderWithShell(<AccountsScreen startWithAdd />, {
      list_accounts: () => listed,
      save_account: () => {
        listed = engine.accountList
        return { ...engine.savedPlaintext, warnings: ['A warning from the engine.'] }
      },
    })
    expect(screen.getByRole('heading', { name: 'Add an account' })).toBeInTheDocument()
    await user.type(screen.getByLabelText('Name'), 'Old box')
    await user.type(screen.getByLabelText('Server'), '127.0.0.1')
    await user.type(screen.getByLabelText('User name'), 'ada')
    await user.click(screen.getByRole('checkbox', { name: 'Do not save the password' }))
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    expect(await screen.findByRole('status')).toHaveTextContent('Saved Old box.A warning from the engine.')
    expect(await screen.findByRole('article', { name: 'Old box' })).toBeInTheDocument()
  })

  it('still offers the form when the profile list cannot be read', async () => {
    renderWithShell(<AccountsScreen startWithAdd />, {
      list_security_profiles: () => Promise.reject(new Error('gone')),
    })
    expect(await screen.findByRole('heading', { name: 'Add an account' })).toBeInTheDocument()
  })

  it('opens the test and the folders of an account and comes back', async () => {
    const user = userEvent.setup()
    renderWithShell(<AccountsScreen />, {
      list_accounts: () => accounts,
      test_account: () => engine.testPassed,
      list_folders: () => engine.foldersListed,
    })
    await user.click(await screen.findByRole('button', { name: 'Test Old box' }))
    expect(await screen.findByText('The connection test passed.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Back to accounts' }))
    await user.click(await screen.findByRole('button', { name: 'Folders of Old box' }))
    expect(await screen.findByRole('heading', { name: 'Folders: Old box' })).toBeInTheDocument()
  })

  it('says when the list cannot be reloaded after a change', async () => {
    const user = userEvent.setup()
    let first = true
    renderWithShell(<AccountsScreen />, {
      list_accounts: () => {
        if (first) {
          first = false
          return accounts
        }
        return Promise.reject(shellError('databaseFailed', 'MailSave could not open its database.'))
      },
      remove_account: () => engine.removed,
    })
    await user.click(await screen.findByRole('button', { name: 'Remove Museum' }))
    await user.click(screen.getByRole('button', { name: 'Remove account' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('MailSave could not open its database.')
  })
})

describe('Accounts: removing', () => {
  it('confirms, says archives and reports are untouched, and removes', async () => {
    const user = userEvent.setup()
    let listed = accounts
    const shell = renderWithShell(<AccountsScreen />, {
      list_accounts: () => listed,
      remove_account: () => {
        listed = accounts.filter((account) => account.displayName !== 'Old box')
        return engine.removed
      },
    })
    await user.click(await screen.findByRole('button', { name: 'Remove Old box' }))
    const dialog = screen.getByRole('dialog', { name: 'Remove Old box?' })
    expect(dialog).toHaveAccessibleDescription(/Archives, the mail on the server and reports are not touched\./)
    expect(within(dialog).getByRole('button', { name: 'Cancel' })).toHaveFocus()
    await user.click(within(dialog).getByRole('button', { name: 'Remove account' }))
    expect(await screen.findByRole('status')).toHaveTextContent(
      'Removed Old box and its saved password. Archives, mail on the server and reports were not touched.',
    )
    const removed = shell.calls.find((call) => call.command === 'remove_account')
    expect(removed?.args).toEqual({ id: accounts.find((account) => account.displayName === 'Old box')?.id })
    await waitFor(() => expect(screen.queryByRole('article', { name: 'Old box' })).not.toBeInTheDocument())
    expect(screen.getByRole('button', { name: 'Add account' })).toHaveFocus()
  })

  it('closes on Escape without removing, and gives focus back', async () => {
    const user = userEvent.setup()
    const shell = renderWithShell(<AccountsScreen />, { list_accounts: () => accounts })
    const remove = await screen.findByRole('button', { name: 'Remove Museum' })
    await user.click(remove)
    await user.keyboard('{Escape}')
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(remove).toHaveFocus()
    expect(shell.calls.some((call) => call.command === 'remove_account')).toBe(false)
  })

  it('shows why a removal failed', async () => {
    const user = userEvent.setup()
    renderWithShell(<AccountsScreen />, {
      list_accounts: () => accounts,
      remove_account: () => Promise.reject(engine.errorAccountNotFound),
    })
    await user.click(await screen.findByRole('button', { name: 'Remove Museum' }))
    await user.click(screen.getByRole('button', { name: 'Remove account' }))
    expect(await screen.findByRole('alert')).toHaveTextContent(/No saved account has the ID/)
  })

  it('passes on the engine warnings of a removal', async () => {
    const user = userEvent.setup()
    renderWithShell(<AccountsScreen />, {
      list_accounts: () => accounts,
      remove_account: () => ({ ...engine.removed, warnings: ['The saved password could not be removed.'] }),
    })
    await user.click(await screen.findByRole('button', { name: 'Remove Museum' }))
    await user.click(screen.getByRole('button', { name: 'Remove account' }))
    expect(await screen.findByText('The saved password could not be removed.')).toBeInTheDocument()
  })
})
