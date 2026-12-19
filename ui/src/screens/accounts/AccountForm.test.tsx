import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import type { AccountForm as AccountFormRequest, AccountSummary } from '../../api'
import { engine } from '../../test/engineFixtures'
import { renderWithShell } from '../../test/render'
import { AccountForm, defaultPort } from './AccountForm'

const PLAINTEXT_EXPOSURE = engine.profileOptions.find((option) => option.choice === 'plaintext')!.exposure!

function renderForm(
  handlers: Parameters<typeof renderWithShell>[1] = {},
  props: { account?: AccountSummary; preset?: 'legacy_tls' | 'plaintext' } = {},
) {
  const onSaved = vi.fn<(account: AccountSummary, warnings: string[]) => void>()
  const onCancel = vi.fn<() => void>()
  const shell = renderWithShell(
    <AccountForm
      account={props.account}
      preset={props.preset}
      profiles={engine.profileOptions}
      onSaved={onSaved}
      onCancel={onCancel}
    />,
    { save_account: () => engine.savedPlaintext, ...handlers },
  )
  return { ...shell, onSaved, onCancel }
}

async function fillIn(user: ReturnType<typeof userEvent.setup>) {
  await user.type(screen.getByLabelText('Name'), 'Old box')
  await user.type(screen.getByLabelText('Server'), '127.0.0.1')
  await user.type(screen.getByLabelText('User name'), 'ada')
}

function saved(calls: { command: string; args: Record<string, unknown> | undefined }[]) {
  return calls.filter((call) => call.command === 'save_account').map((call) => call.args as { form: AccountFormRequest; password: string | null })
}

describe('Account form', () => {
  it('starts on Strict with implicit TLS on port 993 (AC-2)', () => {
    renderForm()
    expect(screen.getByRole('radio', { name: /^Strict/ })).toBeChecked()
    expect(screen.getByRole('radio', { name: /implicit TLS/ })).toBeChecked()
    expect(screen.getByLabelText('Port')).toHaveValue('993')
    expect(defaultPort('strict', 'starttls')).toBe(143)
    expect(defaultPort('plaintext', 'implicit_tls')).toBe(143)
  })

  it('moves the usual port with the connection type, and keeps a port the person typed', async () => {
    const user = userEvent.setup()
    renderForm()
    await user.click(screen.getByRole('radio', { name: /STARTTLS/ }))
    expect(screen.getByLabelText('Port')).toHaveValue('143')
    await user.clear(screen.getByLabelText('Port'))
    await user.type(screen.getByLabelText('Port'), '10143')
    await user.click(screen.getByRole('radio', { name: /implicit TLS/ }))
    expect(screen.getByLabelText('Port')).toHaveValue('10143')
  })

  it('says what is missing, marks the fields and sends nothing', async () => {
    const user = userEvent.setup()
    const shell = renderForm()
    await user.clear(screen.getByLabelText('Port'))
    await user.type(screen.getByLabelText('Port'), '70000')
    await user.type(screen.getByLabelText('Server'), 'two words')
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    const alert = screen.getByRole('alert')
    expect(alert).toHaveTextContent('Enter a name for the account.')
    expect(alert).toHaveTextContent('A server name has no spaces.')
    expect(alert).toHaveTextContent('Enter a port from 1 to 65535.')
    expect(alert).toHaveTextContent('Enter the user name you sign in with.')
    expect(alert).toHaveTextContent('Enter the password, or choose not to save it.')
    expect(alert.parentElement).toHaveFocus()
    expect(screen.getByLabelText('Name')).toHaveAttribute('aria-invalid', 'true')
    expect(screen.getByLabelText('Name')).toHaveAccessibleDescription(/Enter a name for the account\./)
    expect(saved(shell.calls)).toHaveLength(0)
    await user.clear(screen.getByLabelText('Server'))
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    expect(screen.getByRole('alert')).toHaveTextContent("Enter the mail server's name or address.")
  })

  it('sends the password once, separately from the form, and forgets it', async () => {
    const user = userEvent.setup()
    const shell = renderForm()
    await fillIn(user)
    await user.type(screen.getByLabelText('Password'), 'pa55word')
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    const [request] = saved(shell.calls)
    expect(request?.password).toBe('pa55word')
    expect(request?.form).toEqual({
      id: null,
      displayName: 'Old box',
      emailLabel: null,
      host: '127.0.0.1',
      port: 993,
      security: 'strict',
      connection: 'implicit_tls',
      keepPinnedCertificate: true,
      riskAccepted: false,
      username: 'ada',
      passwordStorage: 'credential_store',
    })
    expect(JSON.stringify(request?.form)).not.toContain('pa55word')
    expect(shell.onSaved).toHaveBeenCalledWith(engine.savedPlaintext.account, [])
  })

  it('keeps the password only for this session when asked, and then does not require it (AC-5)', async () => {
    const user = userEvent.setup()
    const shell = renderForm()
    await fillIn(user)
    await user.click(screen.getByRole('checkbox', { name: 'Do not save the password' }))
    expect(screen.getByRole('checkbox', { name: 'Do not save the password' })).toHaveAccessibleDescription(
      /only until it closes/,
    )
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    const [request] = saved(shell.calls)
    expect(request?.form.passwordStorage).toBe('session_only')
    expect(request?.password).toBeNull()
  })

  it('offers Microsoft 365 sign-in honestly as not available yet', () => {
    renderForm()
    const microsoft = screen.getByRole('radio', { name: 'With Microsoft 365 sign-in' })
    expect(microsoft).toBeDisabled()
    expect(microsoft).toHaveAccessibleDescription('Microsoft 365 sign-in arrives in a later version.')
    expect(screen.getByRole('radio', { name: 'With a password' })).toBeChecked()
  })

  it('asks for a separate acknowledgement before Plaintext, in the engine’s words (SEC-5)', async () => {
    const user = userEvent.setup()
    const shell = renderForm()
    await user.click(screen.getByRole('radio', { name: /^Plaintext/ }))
    let dialog = screen.getByRole('dialog', { name: 'Use Plaintext for this account?' })
    expect(dialog).toHaveAccessibleDescription(new RegExp(PLAINTEXT_EXPOSURE.slice(0, 40)))
    expect(within(dialog).getByRole('button', { name: 'Keep Strict' })).toHaveFocus()

    // Declining changes nothing.
    await user.click(within(dialog).getByRole('button', { name: 'Keep Strict' }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('radio', { name: /^Strict/ })).toBeChecked()

    await user.click(screen.getByRole('radio', { name: /^Plaintext/ }))
    dialog = screen.getByRole('dialog', { name: 'Use Plaintext for this account?' })
    await user.click(within(dialog).getByRole('button', { name: 'I understand, use Plaintext' }))
    expect(screen.getByRole('radio', { name: /^Plaintext/ })).toBeChecked()
    expect(screen.getByText('Plaintext is weak')).toBeInTheDocument()
    expect(screen.getByLabelText('Port')).toHaveValue('143')
    expect(screen.queryByRole('group', { name: 'Connection type' })).not.toBeInTheDocument()

    await fillIn(user)
    await user.type(screen.getByLabelText('Password'), 'x')
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    const [request] = saved(shell.calls)
    expect(request?.form.security).toBe('plaintext')
    expect(request?.form.riskAccepted).toBe(true)
  })

  it('does not ask again for the weak profile an account already has', async () => {
    const user = userEvent.setup()
    renderForm({}, { account: engine.accountList[0]! })
    await user.click(screen.getByRole('radio', { name: /^Strict/ }))
    await user.click(screen.getByRole('radio', { name: /^Plaintext/ }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('radio', { name: /^Plaintext/ })).toBeChecked()
  })

  it('opens on a suggested profile only through the acknowledgement step (SEC-1)', async () => {
    const user = userEvent.setup()
    const museum = engine.accountListMixed.find((account) => account.displayName === 'Museum')!
    renderForm({}, { account: museum, preset: 'legacy_tls' })
    const dialog = screen.getByRole('dialog', { name: 'Use Legacy TLS for this account?' })
    expect(screen.getByRole('radio', { name: /^Strict/ })).toBeChecked()
    await user.click(within(dialog).getByRole('button', { name: 'I understand, use Legacy TLS' }))
    expect(screen.getByRole('radio', { name: /^Legacy TLS/ })).toBeChecked()
    expect(screen.getByText('Legacy TLS is weak')).toBeInTheDocument()
  })

  it('offers to keep or forget a pinned certificate when editing', async () => {
    const user = userEvent.setup()
    const shell = renderForm({ save_account: () => ({ account: engine.pinned, warnings: [] }) }, { account: engine.pinned })
    const keep = screen.getByRole('checkbox', { name: 'Keep the pinned certificate' })
    expect(keep).toBeChecked()
    await user.click(keep)
    await user.click(screen.getByRole('button', { name: 'Save changes' }))
    const [request] = saved(shell.calls)
    expect(request?.form.id).toBe(engine.pinned.id)
    expect(request?.form.keepPinnedCertificate).toBe(false)
    expect(request?.password).toBeNull()
  })

  it('offers session-only storage when the credential store is locked, and saves nothing before (A13)', async () => {
    const user = userEvent.setup()
    let attempts = 0
    const shell = renderForm({
      save_account: () => {
        attempts += 1
        return attempts === 1 ? Promise.reject(engine.errorCredentialStoreUnavailable) : engine.savedPlaintext
      },
    })
    await fillIn(user)
    await user.type(screen.getByLabelText('Password'), 'secret-1')
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('The password could not be saved')
    expect(alert).toHaveTextContent('the collection is locked')
    expect(shell.onSaved).not.toHaveBeenCalled()
    await user.click(within(alert).getByRole('button', { name: 'Keep the password only until MailSave closes' }))
    const [, second] = saved(shell.calls)
    expect(second?.form.passwordStorage).toBe('session_only')
    expect(second?.password).toBe('secret-1')
    expect(shell.onSaved).toHaveBeenCalled()
  })

  it('forgets the password when the person declines session-only storage', async () => {
    const user = userEvent.setup()
    renderForm({ save_account: () => Promise.reject(engine.errorCredentialStoreUnavailable) })
    await fillIn(user)
    await user.type(screen.getByLabelText('Password'), 'secret-2')
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    await user.click(await screen.findByRole('button', { name: 'Not now' }))
    expect(screen.getByLabelText('Password')).toHaveValue('')
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  })

  it('shows the engine’s reason when it refuses the account, and clears the password', async () => {
    const user = userEvent.setup()
    renderForm({ save_account: () => Promise.reject(engine.errorInvalidAccount) })
    await fillIn(user)
    await user.type(screen.getByLabelText('Password'), 'secret-3')
    await user.click(screen.getByRole('button', { name: 'Add account' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('The display name is not valid')
    expect(screen.getByLabelText('Password')).toHaveValue('')
  })

  it('can be left with Cancel', async () => {
    const user = userEvent.setup()
    const shell = renderForm()
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(shell.onCancel).toHaveBeenCalled()
  })
})
