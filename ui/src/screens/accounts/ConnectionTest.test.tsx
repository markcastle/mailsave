import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import type { AccountSummary, ConnectionTestReport, SecurityChoice } from '../../api'
import { engine } from '../../test/engineFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { AccountsScreen } from './AccountsScreen'
import { ConnectionTest } from './ConnectionTest'

const byName = (name: string) => engine.accountListMixed.find((account) => account.displayName === name)!

function renderTest(account: AccountSummary, reports: ConnectionTestReport[], handlers: Parameters<typeof renderWithShell>[1] = {}) {
  const queue = [...reports]
  const onEdit = vi.fn<(preset?: SecurityChoice) => void>()
  const onAccountChanged = vi.fn<() => void>()
  const shell = renderWithShell(<ConnectionTest account={account} onEdit={onEdit} onAccountChanged={onAccountChanged} />, {
    test_account: () => queue.shift() ?? reports[reports.length - 1],
    ...handlers,
  })
  return { ...shell, onEdit, onAccountChanged }
}

describe('Connection test', () => {
  it('shows all seven phases as passed, the security used and the read-only commands', async () => {
    const shell = renderTest(engine.accountList[0]!, [engine.testPassed])
    expect(await screen.findByText('The connection test passed.')).toBeInTheDocument()
    const phases = within(screen.getByRole('list', { name: 'Phases' })).getAllByRole('listitem')
    expect(phases).toHaveLength(7)
    expect(phases[0]).toHaveTextContent('Passedfinding the server: an address was given')
    expect(phases[5]).toHaveTextContent('signing in: signed in with LOGIN')
    expect(screen.getByText('Security: none, this connection is not encrypted.')).toBeInTheDocument()
    expect(screen.getByText(/Commands sent: LOGIN, CAPABILITY, LIST, LOGOUT\. All of them only read/)).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Connection test: Old box' })).toHaveFocus()
    expect(shell.onAccountChanged).toHaveBeenCalled()
    expect(screen.queryByRole('button', { name: 'Diagnose' })).not.toBeInTheDocument()
  })

  it('names the failed phase, the cause and the remedy, and marks later phases not reached', async () => {
    renderTest(byName('Old box'), [engine.testAuthenticationFailed])
    expect(await screen.findByText('The connection test failed while signing in.')).toBeInTheDocument()
    const alert = screen.getByRole('alert')
    expect(alert).toHaveTextContent('Stopped while signing in')
    expect(alert).toHaveTextContent('invalid credentials')
    expect(alert).toHaveTextContent('What you can do:')
    const phases = within(screen.getByRole('list', { name: 'Phases' })).getAllByRole('listitem')
    expect(phases[5]).toHaveTextContent(/^Failed/)
    expect(phases[6]).toHaveTextContent(/^Not reached/)
  })

  it('reports a refused connection at the connecting phase, with no suggestion', async () => {
    renderTest(byName('Gone'), [engine.testConnectionRefused])
    expect(await screen.findByText('The connection test failed while connecting.')).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('refused the connection')
    expect(screen.queryByText('A different security profile would work')).not.toBeInTheDocument()
  })

  it('suggests Legacy TLS without switching, and opens the edit form on it only through the acknowledgement', async () => {
    const user = userEvent.setup()
    const museum = byName('Museum')
    const shell = renderWithShell(<AccountsScreen />, {
      list_accounts: () => engine.accountListMixed,
      test_account: () => engine.testTlsTooOld,
    })
    await user.click(await screen.findByRole('button', { name: 'Test Museum' }))
    expect(await screen.findAllByText(/The Legacy TLS security profile can connect to this server/)).not.toHaveLength(0)
    expect(screen.getByText('MailSave does not change the profile by itself. The choice is yours.')).toBeInTheDocument()
    expect(shell.calls.some((call) => call.command === 'save_account')).toBe(false)
    await user.click(screen.getByRole('button', { name: 'Edit to use Legacy TLS' }))
    expect(screen.getByRole('heading', { name: `Edit ${museum.displayName}` })).toBeInTheDocument()
    expect(screen.getByRole('dialog', { name: 'Use Legacy TLS for this account?' })).toBeInTheDocument()
  })

  it('suggests Plaintext when the server offers no encryption', async () => {
    const shell = renderTest(byName('No STARTTLS'), [engine.testTlsNotOffered])
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Edit to use Plaintext' }))
    expect(shell.onEdit).toHaveBeenCalledWith('plaintext')
  })

  it('shows a rejected certificate in the pinning dialog and pins exactly it (SEC-4)', async () => {
    const user = userEvent.setup()
    const certificate = engine.testCertificateRejected.failure!.certificate!
    const shell = renderTest(byName('Home server'), [engine.testCertificateRejected, engine.testPinnedPassed], {
      pin_certificate: () => engine.pinned,
    })
    await user.click(await screen.findByRole('button', { name: 'Review the certificate' }))
    const dialog = within(screen.getByRole('dialog', { name: "Review the server's certificate" }))
    expect(dialog.getByText('It is signed by itself, not by an authority this computer trusts.')).toBeInTheDocument()
    expect(dialog.getAllByText('CN=localhost')).toHaveLength(2)
    expect(dialog.getByText('2026-12-18 10:00 UTC')).toBeInTheDocument()
    expect(dialog.getByText('2027-03-19 10:00 UTC')).toBeInTheDocument()
    expect(dialog.getByText('localhost, 127.0.0.1')).toBeInTheDocument()
    expect(dialog.getByText(certificate.sha256Fingerprint)).toBeInTheDocument()
    expect(dialog.getByRole('button', { name: 'Cancel' })).toHaveFocus()

    await user.click(dialog.getByRole('button', { name: 'Accept and pin this certificate' }))
    const pin = shell.calls.find((call) => call.command === 'pin_certificate')
    expect(pin?.args).toEqual({ id: byName('Home server').id, fingerprint: certificate.sha256Fingerprint })
    expect(await screen.findByText('The connection test passed.')).toBeInTheDocument()
    expect(screen.getByText(/Pinned\. MailSave now accepts only this certificate/)).toBeInTheDocument()
  })

  it('pins nothing when the person cancels', async () => {
    const user = userEvent.setup()
    const shell = renderTest(byName('Home server'), [engine.testCertificateRejected])
    await user.click(await screen.findByRole('button', { name: 'Review the certificate' }))
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Review the certificate' })).toHaveFocus()
    expect(shell.calls.some((call) => call.command === 'pin_certificate')).toBe(false)
  })

  it('shows the old and the new fingerprint when a pinned certificate changed, and asks again', async () => {
    const user = userEvent.setup()
    const failure = engine.testCertificateChanged.failure!
    renderTest(byName('Home server'), [engine.testCertificateChanged])
    await user.click(await screen.findByRole('button', { name: 'Review the certificate' }))
    const dialog = within(screen.getByRole('dialog', { name: "The server's certificate has changed" }))
    expect(dialog.getByText(failure.pinnedFingerprint!)).toBeInTheDocument()
    expect(dialog.getByText(failure.certificate!.sha256Fingerprint)).toBeInTheDocument()
    expect(dialog.getByText(/routine renewal or someone intercepting/)).toBeInTheDocument()
    expect(dialog.getByRole('button', { name: 'Accept the new certificate' })).toBeInTheDocument()
  })

  it('says why nothing was pinned when the server presents another certificate meanwhile', async () => {
    const user = userEvent.setup()
    renderTest(byName('Home server'), [engine.testCertificateRejected], {
      pin_certificate: () => Promise.reject(engine.errorCertificateChanged),
    })
    await user.click(await screen.findByRole('button', { name: 'Review the certificate' }))
    await user.click(screen.getByRole('button', { name: 'Accept and pin this certificate' }))
    const alerts = await screen.findAllByRole('alert')
    expect(alerts.some((alert) => /Nothing was pinned: the server now presents a different certificate/.test(alert.textContent ?? ''))).toBe(true)
  })

  it('offers the opt-in diagnostic after a failed secure connection, explains it first, then shows what it found', async () => {
    const user = userEvent.setup()
    const shell = renderTest(byName('Museum'), [engine.testTlsTooOld], {
      diagnose_account: () => engine.diagnosis,
    })
    await user.click(await screen.findByRole('button', { name: 'Diagnose' }))
    const dialog = screen.getByRole('dialog', { name: 'Diagnose this server?' })
    expect(dialog).toHaveAccessibleDescription(/weaker settings than this account allows.*No password is sent/)
    expect(shell.calls.some((call) => call.command === 'diagnose_account')).toBe(false)
    await user.click(within(dialog).getByRole('button', { name: 'Run the diagnosis' }))
    expect(await screen.findByText(/The server agreed to TLS 1\.0 with/)).toBeInTheDocument()
    expect(screen.getByText(/Only the Legacy TLS profile can connect to it\./)).toBeInTheDocument()
    expect(screen.getByText('It is signed by itself, not by an authority this computer trusts.')).toBeInTheDocument()
  })

  it('reports a diagnostic that could not reach the server, or failed', async () => {
    const user = userEvent.setup()
    renderTest(byName('Museum'), [engine.testTlsTooOld], {
      diagnose_account: () => ({ outcome: 'failed', failure: engine.testConnectionRefused.failure }),
    })
    await user.click(await screen.findByRole('button', { name: 'Diagnose' }))
    await user.click(screen.getByRole('button', { name: 'Run the diagnosis' }))
    expect(await screen.findByText('The diagnosis could not reach the server')).toBeInTheDocument()
  })

  it('reports a diagnostic the shell refused', async () => {
    const user = userEvent.setup()
    renderTest(byName('Museum'), [engine.testTlsTooOld], {
      diagnose_account: () => Promise.reject(engine.errorAccountNotFound),
    })
    await user.click(await screen.findByRole('button', { name: 'Diagnose' }))
    await user.click(screen.getByRole('button', { name: 'Run the diagnosis' }))
    expect(await screen.findByText('The diagnosis could not run')).toBeInTheDocument()
  })

  it('asks for a password that is not saved, writes it once and tests again', async () => {
    const user = userEvent.setup()
    const session = { ...byName('Old box'), secretStorage: 'session_only' }
    const shell = renderTest(session, [engine.testPasswordMissing, engine.testPassed], {
      set_account_password: () => session,
    })
    const field = await screen.findByLabelText('Password for ada')
    expect(field).toHaveAccessibleDescription('Kept only until MailSave closes.')
    await user.type(field, 'typed-once')
    await user.click(screen.getByRole('button', { name: 'Use this password and test again' }))
    expect(shell.calls.find((call) => call.command === 'set_account_password')?.args).toEqual({
      id: session.id,
      password: 'typed-once',
    })
    expect(await screen.findByText('The connection test passed.')).toBeInTheDocument()
  })

  it('says when the password could not be kept', async () => {
    const user = userEvent.setup()
    renderTest(byName('Old box'), [engine.testPasswordMissing], {
      set_account_password: () => Promise.reject(engine.errorCredentialStoreUnavailable),
    })
    await user.type(await screen.findByLabelText('Password for ada'), 'x')
    await user.click(screen.getByRole('button', { name: 'Use this password and test again' }))
    const alerts = await screen.findAllByRole('alert')
    expect(alerts.some((alert) => /credential store is not available/.test(alert.textContent ?? ''))).toBe(true)
  })

  it('says when the test itself could not run, and can be tried again', async () => {
    const user = userEvent.setup()
    let calls = 0
    renderTest(byName('Old box'), [], {
      test_account: () => {
        calls += 1
        return calls === 1 ? Promise.reject(shellError('databaseFailed', 'MailSave could not open its database.')) : engine.testPassed
      },
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('MailSave could not open its database.')
    await user.click(screen.getByRole('button', { name: 'Test again' }))
    expect(await screen.findByText('The connection test passed.')).toBeInTheDocument()
  })

  it('makes a broken read-only rule impossible to miss', async () => {
    const broken = {
      ...engine.testPassed,
      commands: { ...engine.testPassed.commands, readOnly: false, violations: ['UID STORE'] },
    }
    renderTest(byName('Old box'), [broken])
    expect(await screen.findByRole('alert')).toHaveTextContent('MailSave sent a command that could change the mailbox')
  })
})
