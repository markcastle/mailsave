import { act, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { JOB_FINISHED, RESTORE_PROGRESS, type RestorePlanOutcome } from '../../api'
import { backup } from '../../test/backupFixtures'
import { engine } from '../../test/engineFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { transfer } from '../../test/transferFixtures'
import { RestoreFlow } from './RestoreFlow'

const accounts = engine.accountListMixed
const archive = '/home/ada/Mail/Ada.mailarc'
const planned = transfer.planRestore as Extract<RestorePlanOutcome, { outcome: 'planned' }>
const job = transfer.restoreJobStarted

/** The flow, opened on `archivePath`, or with no archive chosen yet for `null`. */
function flow(handlers: Parameters<typeof renderWithShell>[1] = {}, archivePath: string | null = archive) {
  return renderWithShell(<RestoreFlow accounts={accounts} archivePath={archivePath ?? undefined} />, {
    choose_folder: () => archive,
    inspect_archive: () => backup.archiveSummary,
    plan_restore: () => transfer.planRestore,
    start_restore: () => job,
    get_job: () => ({ ...transfer.restoreJobDetail, job, runningHere: true }),
    get_restore_report: () => transfer.restoreReport,
    ...handlers,
  })
}

describe('Restore: choosing', () => {
  it('opens the archive it was given and shows what it holds', async () => {
    flow()
    expect(screen.getByRole('heading', { name: 'Restore from an archive' })).toHaveFocus()
    expect(await screen.findByText(/Ada at home \(ada at 127\.0\.0\.1:11143\): 3 folders\./)).toBeInTheDocument()
    expect(screen.getByRole('radio', { name: /Every archived folder/ })).toBeChecked()
    expect(screen.getByLabelText('Restore into')).toHaveValue(accounts[0]!.id)
    expect(screen.getByText(/nothing at the destination is deleted, moved or overwritten/)).toBeInTheDocument()
  })

  it('takes the archive from the system picker and says when a folder is not an archive', async () => {
    const user = userEvent.setup()
    const answers: unknown[] = [null, archive]
    const { calls } = flow(
      {
        choose_folder: () => answers.shift(),
        inspect_archive: (args) =>
          args?.path === archive ? backup.archiveSummary : Promise.reject(shellError('archiveFailed', 'Not a MailSave archive.')),
      },
      null,
    )
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    expect(screen.getByLabelText('Archive folder')).toHaveValue('')
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    expect(await screen.findByDisplayValue(archive)).toBeInTheDocument()
    expect(await screen.findByText(/3 folders\./)).toBeInTheDocument()
    await user.clear(screen.getByLabelText('Archive folder'))
    await user.type(screen.getByLabelText('Archive folder'), '/home/ada/Documents')
    await user.tab()
    expect(await screen.findByRole('alert')).toHaveTextContent('This archive cannot be opened')
    expect(screen.getByRole('alert')).toHaveTextContent('Not a MailSave archive.')
    expect(calls.filter((call) => call.command === 'inspect_archive')).toHaveLength(2)
  })

  it('says what is missing before asking the shell', async () => {
    const user = userEvent.setup()
    const { calls } = flow({}, null)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Choose the archive folder.')
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await screen.findByText(/3 folders\./)
    await user.click(screen.getByRole('radio', { name: 'Only the folders I choose' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Tick at least one folder.')
    await user.click(within(screen.getByRole('list', { name: 'Folders to restore' })).getByRole('checkbox', { name: /Sent/ }))
    await user.click(screen.getByRole('button', { name: 'Add a folder rule' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Fill in both folders of each folder rule, or remove the rule.')
    expect(calls.some((call) => call.command === 'plan_restore')).toBe(false)
  })

  it('sends exactly what was chosen: folders, destination, new root, options and rules', async () => {
    const user = userEvent.setup()
    const { calls } = flow()
    await screen.findByText(/3 folders\./)
    await user.click(screen.getByRole('radio', { name: 'Only the folders I choose' }))
    const folders = within(screen.getByRole('list', { name: 'Folders to restore' }))
    await user.click(folders.getByRole('checkbox', { name: /INBOX/ }))
    await user.click(folders.getByRole('checkbox', { name: /Sent/ }))
    await user.click(folders.getByRole('checkbox', { name: /INBOX/ }))
    await user.selectOptions(screen.getByLabelText('Restore into'), accounts[1]!.id)
    await user.type(screen.getByLabelText('Put everything under a new folder'), 'Restored Mail')
    await user.click(screen.getByRole('checkbox', { name: 'Include the Trash folder' }))
    await user.click(screen.getByRole('checkbox', { name: /Only mail that was still on the server/ }))
    await user.click(screen.getByRole('button', { name: 'Add a folder rule' }))
    await user.click(screen.getByRole('button', { name: 'Add a folder rule' }))
    await user.type(screen.getByLabelText('Rule 1: archived folder'), 'Sent')
    await user.type(screen.getByLabelText('Rule 1: goes to'), 'Sent Items')
    await user.click(screen.getByRole('button', { name: 'Remove rule 2' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await screen.findByRole('heading', { name: 'Check the restore plan' })
    expect(calls.find((call) => call.command === 'plan_restore')?.args).toEqual({
      form: {
        archivePath: archive,
        archivedAccount: backup.archiveSummary.accounts[0]!.id,
        destinationAccountId: accounts[1]!.id,
        folders: ['Sent'],
        mapping: {
          root: 'Restored Mail',
          rules: [{ source: 'Sent', destination: 'Sent Items' }],
          useRoles: true,
          includeTrash: true,
          includeJunk: false,
          includeDeleted: false,
          onlyPresent: true,
          syncFlags: false,
        },
      },
    })
  })

  it('lets the person choose which archived account when the archive holds several', async () => {
    const user = userEvent.setup()
    const first = backup.archiveSummary.accounts[0]!
    const second = { ...first, id: 'second-account', label: 'Grace at home' }
    const { calls } = flow({ inspect_archive: () => ({ ...backup.archiveSummary, accounts: [first, second] }) })
    const group = await screen.findByRole('radiogroup', { name: 'Archived account' })
    expect(within(group).getByRole('radio', { name: /Ada at home/ })).toBeChecked()
    await user.click(within(group).getByRole('radio', { name: /Grace at home/ }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await screen.findByRole('heading', { name: 'Check the restore plan' })
    expect(calls.find((call) => call.command === 'plan_restore')?.args).toMatchObject({ form: { archivedAccount: 'second-account' } })
  })

  it('shows why a plan could not be made, with what to do, and keeps the choices', async () => {
    const user = userEvent.setup()
    flow({
      plan_restore: () => ({
        outcome: 'failed',
        failure: { class: 'auth', code: 'auth_failed', message: 'The server refused the password.', remedy: 'Enter the password again.', needsYou: true },
      }),
    })
    await screen.findByText(/3 folders\./)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('The plan could not be made')
    expect(alert).toHaveTextContent('The server refused the password.')
    expect(alert).toHaveTextContent('What you can do: Enter the password again.')
    expect(screen.getByLabelText('Archive folder')).toHaveValue(archive)
  })
})

describe('Restore: the plan', () => {
  it('shows where each folder goes, what would be added and every warning, before anything is added', async () => {
    const user = userEvent.setup()
    flow()
    await screen.findByText(/3 folders\./)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(await screen.findByRole('heading', { name: 'Check the restore plan' })).toHaveFocus()
    const plan = within(screen.getByRole('region', { name: 'Restore plan' }))
    expect(plan.getByRole('alert')).toHaveTextContent('The destination uses a weak security profile')
    expect(plan.getByText(/At most 4 messages of 4 messages in scope/)).toBeInTheDocument()
    expect(plan.getByText(/an estimate: each message is looked for at the destination first/)).toBeInTheDocument()
    const rows = within(plan.getByRole('table')).getAllByRole('row')
    expect(rows[1]).toHaveTextContent('INBOXINBOXexists, the inbox300')
    expect(rows[2]).toHaveTextContent('SentSentwould be created, same name100')
    expect(plan.getByText(/created and added nothing/)).toBeInTheDocument()
    expect(plan.getByText(/An archive is not a snapshot of one moment/)).toBeInTheDocument()
    expect(plan.getByText(/All of them only read/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Start restore' })).not.toHaveAttribute('aria-disabled')
  })

  it('does not start while a folder mapping needs a decision, and says how to settle it (A24)', async () => {
    const user = userEvent.setup()
    const { calls } = flow({ plan_restore: () => transfer.planRestoreConflict })
    await screen.findByText(/3 folders\./)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    const conflict = (await screen.findAllByRole('alert')).find((alert) => alert.textContent?.includes('needs your decision'))!
    expect(conflict).toHaveTextContent('1 folder mapping needs your decision')
    expect(conflict).toHaveTextContent('"Sent" and "Projects" would both go to the same destination folder.')
    expect(conflict).toHaveTextContent('add a folder rule for each of these folders')
    const start = screen.getByRole('button', { name: 'Start restore' })
    expect(start).toHaveAttribute('aria-disabled', 'true')
    expect(start).toHaveAccessibleDescription(/Not available until every folder mapping above is settled/)
    await user.click(start)
    expect(calls.some((call) => call.command === 'start_restore')).toBe(false)
    await user.click(screen.getByRole('button', { name: 'Back' }))
    expect(screen.getByRole('heading', { name: 'Restore from an archive' })).toHaveFocus()
    expect(screen.getByLabelText('Archive folder')).toHaveValue(archive)
  })

  it('goes back to choosing when the plan is too old to start', async () => {
    const user = userEvent.setup()
    flow({ start_restore: () => Promise.reject(backup.errorPlanExpired) })
    await screen.findByText(/3 folders\./)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await user.click(await screen.findByRole('button', { name: 'Start restore' }))
    expect(await screen.findByRole('heading', { name: 'Restore from an archive' })).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent(backup.errorPlanExpired.message)
  })
})

describe('Restore: running', () => {
  it('starts the reviewed plan by its ID and follows the job to its report', async () => {
    const user = userEvent.setup()
    const fake = flow()
    await screen.findByText(/3 folders\./)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await user.click(await screen.findByRole('button', { name: 'Start restore' }))
    expect(await screen.findByRole('heading', { name: `Restoring into ${accounts[0]!.displayName}` })).toHaveFocus()
    expect(fake.calls.find((call) => call.command === 'start_restore')?.args).toEqual({ planId: planned.plan.planId })
    const monitor = within(await screen.findByRole('region', { name: 'Restore into Ada at work' }))
    expect(monitor.getByText('Ada.mailarc into Ada at work')).toBeInTheDocument()
    await waitFor(() => expect(fake.listening(JOB_FINISHED)).toBe(1))

    const progress = transfer.eventRestoreProgress.progress
    act(() =>
      fake.emit(RESTORE_PROGRESS, {
        revision: 3,
        progress: { ...progress, phase: 'copying', foldersDone: 1, currentFolder: 'Sent', counts: { ...progress.counts, added: 3 } },
      }),
    )
    expect(monitor.getByText('Restoring folder 2 of 3: Sent.')).toBeInTheDocument()
    expect(monitor.getByRole('progressbar', { name: 'Messages handled' })).toHaveAttribute('value', '3')
    expect(monitor.getByText('Accepted by the server, not checked').nextSibling).toHaveTextContent('0')

    act(() => fake.emit(JOB_FINISHED, transfer.eventRestoreFinished))
    expect(await monitor.findByRole('heading', { name: 'The restore completed.' })).toBeInTheDocument()
    const report = within(monitor.getByRole('region', { name: 'Report' }))
    expect(report.getByText('All 4 added messages were fetched back and are exact copies (V4).')).toBeInTheDocument()
    expect(report.getByText(/A restore only reads, creates folders and adds messages; nothing at the/)).toBeInTheDocument()
    expect(within(report.getByRole('table')).getAllByRole('row').at(-1)).toHaveTextContent('All folders44000392 bytes added')
    expect(fake.calls.some((call) => call.command === 'get_report')).toBe(false)
  })
})
