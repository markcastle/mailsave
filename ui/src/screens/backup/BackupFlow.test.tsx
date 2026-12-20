import { screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import type { PlanOutcome } from '../../api'
import { backup } from '../../test/backupFixtures'
import { engine } from '../../test/engineFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { BackupFlow } from './BackupFlow'

const account = engine.accountListMixed.find((item) => item.displayName === 'Old box')!
const planned = backup.planNew as Extract<PlanOutcome, { outcome: 'planned' }>

function flow(handlers: Parameters<typeof renderWithShell>[1] = {}) {
  return renderWithShell(<BackupFlow account={account} />, {
    choose_folder: () => '/home/ada/Mail',
    plan_backup: () => backup.planNew,
    start_backup: () => backup.jobStarted,
    get_job: () => ({ ...backup.jobDetailCompleted, job: backup.jobStarted, runningHere: true }),
    list_folders: () => engine.foldersListed,
    ...handlers,
  })
}

describe('Back up: choosing', () => {
  it('starts with a new archive named after the account and every folder', () => {
    flow()
    expect(screen.getByRole('heading', { name: 'Back up Old box' })).toHaveFocus()
    expect(screen.getByRole('radio', { name: 'A new archive' })).toBeChecked()
    expect(screen.getByLabelText('Archive name')).toHaveValue('Old box')
    expect(screen.getByLabelText('Archive name')).toHaveAccessibleDescription(/MailSave adds \.mailarc/)
    expect(screen.getByRole('radio', { name: 'Every folder, including Trash and Junk (recommended)' })).toBeChecked()
    expect(screen.getByText(/It only reads from the server/)).toBeInTheDocument()
  })

  it('says what is missing before asking the shell', async () => {
    const user = userEvent.setup()
    const { calls } = flow()
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Choose the folder to keep the new archive in.')
    await user.type(screen.getByLabelText('Folder to keep it in'), '/home/ada/Mail')
    await user.clear(screen.getByLabelText('Archive name'))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Give the new archive a name.')
    await user.click(screen.getByRole('radio', { name: /An existing archive/ }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Choose the archive folder.')
    expect(calls.some((call) => call.command === 'plan_backup')).toBe(false)
  })

  it('takes the folder from the system picker, and keeps the typed one when the picker is closed', async () => {
    const user = userEvent.setup()
    const answers = ['/home/ada/Mail', null, '/home/ada/Mail/Old.mailarc']
    const { calls } = flow({ choose_folder: () => answers.shift() })
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    expect(await screen.findByDisplayValue('/home/ada/Mail')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    expect(screen.getByLabelText('Folder to keep it in')).toHaveValue('/home/ada/Mail')
    await user.click(screen.getByRole('radio', { name: /An existing archive/ }))
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    expect(await screen.findByDisplayValue('/home/ada/Mail/Old.mailarc')).toBeInTheDocument()
    expect(calls.filter((call) => call.command === 'choose_folder').map((call) => call.args)).toEqual([
      { purpose: 'new_archive_parent' },
      { purpose: 'new_archive_parent' },
      { purpose: 'existing_archive' },
    ])
  })

  it('says when the picker cannot open', async () => {
    const user = userEvent.setup()
    flow({ choose_folder: () => Promise.reject(shellError('unexpected', 'No dialog here.')) })
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('No dialog here.')
  })

  it('lists the folders only when the person wants to choose, and sends the ticked ones', async () => {
    const user = userEvent.setup()
    const { calls } = flow()
    expect(calls.some((call) => call.command === 'list_folders')).toBe(false)
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await user.click(screen.getByRole('radio', { name: 'Only the folders I choose' }))
    const list = await screen.findByRole('list', { name: 'Folders to back up' })
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Tick at least one folder.')
    // Back to every folder and choosing again keeps the list it read.
    await user.click(screen.getByRole('radio', { name: 'Every folder, including Trash and Junk (recommended)' }))
    expect(screen.queryByRole('list', { name: 'Folders to back up' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('radio', { name: 'Only the folders I choose' }))
    expect(calls.filter((call) => call.command === 'list_folders')).toHaveLength(1)
    const boxes = within(screen.getByRole('list', { name: 'Folders to back up' })).getAllByRole('checkbox')
    expect(list).not.toBeInTheDocument()
    await user.click(boxes[0]!)
    await user.click(boxes[1]!)
    await user.click(boxes[1]!)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await screen.findByRole('heading', { name: 'Check the plan for Old box' })
    const plan = calls.find((call) => call.command === 'plan_backup')!
    expect(plan.args).toEqual({
      form: {
        accountId: account.id,
        archive: { kind: 'new', parent: '/home/ada/Mail', name: 'Old box' },
        folders: [engine.foldersListed.outcome === 'listed' ? engine.foldersListed.report.folders.find((f) => f.selectable)!.displayName : ''],
      },
    })
  })

  it('shows why the folders could not be listed', async () => {
    const user = userEvent.setup()
    const { unmount } = flow({ list_folders: () => engine.foldersFailed })
    await user.click(screen.getByRole('radio', { name: 'Only the folders I choose' }))
    expect(await screen.findByRole('alert')).toHaveTextContent(/Stopped while/)
    unmount()
    flow({ list_folders: () => Promise.reject(shellError('accountNotFound', 'No such account.')) })
    await user.click(screen.getByRole('radio', { name: 'Only the folders I choose' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('No such account.')
  })
})

describe('Back up: the plan', () => {
  it('shows the plan with the weak profile first, the estimate, the folders and the commands', async () => {
    const user = userEvent.setup()
    flow()
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(await screen.findByRole('heading', { name: 'Check the plan for Old box' })).toHaveFocus()
    const weak = screen.getByRole('alert')
    expect(weak).toHaveTextContent('This account uses a weak security profile')
    expect(weak).toHaveTextContent(/This connection is not encrypted/)
    expect(screen.getByText(/4 messages, about 392 bytes \(an estimate from the sizes the server announced\)/)).toBeInTheDocument()
    expect(screen.getByText(/465\.7 GB free on the archive's disk: enough\./)).toBeInTheDocument()
    expect(screen.getByText('/home/ada/Mail/Ada.mailarc (a new archive)')).toBeInTheDocument()
    const inbox = within(screen.getByRole('rowheader', { name: 'INBOX' }).closest('tr')!)
    expect(inbox.getAllByRole('cell').map((cell) => cell.textContent)).toEqual(['3', '0', '3', '297 bytes'])
    expect(screen.getByText(/Commands sent: LOGIN, LIST, EXAMINE x3, UID FETCH x4, LOGOUT/)).toBeInTheDocument()
  })

  it('shows low and unknown disk space, oversize messages, missing sizes, folders left out and other warnings', async () => {
    const user = userEvent.setup()
    const plan = planned.plan
    const outcome: PlanOutcome = {
      ...planned,
      plan: {
        ...plan,
        archiveExists: true,
        estimate: { ...plan.estimate, diskSpace: 'low', freeDiskBytes: 1024, messagesWithoutSize: 2 },
        folders: [{ ...plan.folders[0]!, messagesOverLimit: 1 }],
        skippedFolders: [
          { displayName: 'Archive', reason: 'not_selectable', detail: null },
          { displayName: 'Broken', reason: 'failed', detail: 'the server refused EXAMINE' },
        ],
        warnings: [{ code: 'low_disk_space', message: 'Free some space.' }],
      },
    }
    const answers: PlanOutcome[] = [
      outcome,
      { ...outcome, plan: { ...outcome.plan, estimate: { ...outcome.plan.estimate, diskSpace: 'unknown', freeDiskBytes: null } } },
      { ...outcome, plan: { ...outcome.plan, estimate: { ...outcome.plan.estimate, diskSpace: 'ok', freeDiskBytes: null } } },
      { ...outcome, plan: { ...outcome.plan, estimate: { ...outcome.plan.estimate, diskSpace: 'low', freeDiskBytes: null } } },
    ]
    flow({ plan_backup: () => answers.shift() })
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(await screen.findByText("Only 1.0 KB free on the archive's disk: probably not enough.")).toBeInTheDocument()
    expect(screen.getByText('The server gave no size for 2 messages, so the real total is larger.')).toBeInTheDocument()
    expect(screen.getByText('1 message over the 64.0 MB limit')).toBeInTheDocument()
    expect(screen.getByText('Archive: not_selectable')).toBeInTheDocument()
    expect(screen.getByText('Broken: the server refused EXAMINE')).toBeInTheDocument()
    expect(screen.getByText('Free some space.')).toBeInTheDocument()
    expect(screen.getByText('/home/ada/Mail/Ada.mailarc')).toBeInTheDocument()
    for (const text of [
      "MailSave could not find out how much space is free on the archive's disk.",
      "Enough free on the archive's disk: enough.",
      "Too little free on the archive's disk: probably not enough.",
    ]) {
      await user.click(screen.getByRole('button', { name: 'Back' }))
      await user.click(screen.getByRole('button', { name: 'Make a plan' }))
      expect(await screen.findByText(text)).toBeInTheDocument()
    }
  })

  it('shows a plan that could not be made as a result, with what to do', async () => {
    const user = userEvent.setup()
    const answers: PlanOutcome[] = [
      backup.planFoldersNotFound,
      { outcome: 'failed', failure: { class: 'network', code: 'refused', message: 'No answer.', remedy: 'Check the server.', needsYou: false } },
    ]
    flow({ plan_backup: () => answers.shift() })
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('The plan could not be made')
    expect(alert).toHaveTextContent('The account has no folder named Nowhere.What you can do: Choose the folders again from the list.')
    expect(alert).toHaveTextContent('This needs you')
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('No answer.'))
    expect(screen.getByRole('alert')).not.toHaveTextContent('This needs you')
  })

  it('shows an error from the shell and stays on the choices', async () => {
    const user = userEvent.setup()
    flow({ plan_backup: () => Promise.reject(backup.errorNotAnArchive) })
    await user.click(screen.getByRole('radio', { name: /An existing archive/ }))
    await user.type(screen.getByLabelText('Archive folder'), '/home/ada/Mail')
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('is not a MailSave archive')
    expect(screen.getByLabelText('Archive folder')).toHaveValue('/home/ada/Mail')
  })
})

describe('Back up: running', () => {
  it('starts the reviewed plan by its ID and follows the job', async () => {
    const user = userEvent.setup()
    const { calls } = flow()
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await user.click(await screen.findByRole('button', { name: 'Start backup' }))
    expect(await screen.findByRole('heading', { name: 'Backing up Old box' })).toHaveFocus()
    expect(calls.find((call) => call.command === 'start_backup')!.args).toEqual({ planId: planned.plan.planId })
    expect(screen.getAllByRole('status')[0]).toHaveTextContent('Planning')
  })

  it('goes back to the choices, kept, when the plan is too old, and stays on the plan for other errors', async () => {
    const user = userEvent.setup()
    const answers = [Promise.reject(backup.errorPlanExpired), Promise.reject(shellError('databaseFailed', 'Disk.'))]
    answers.forEach((answer) => answer.catch(() => undefined))
    flow({ start_backup: () => answers.shift() })
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await user.click(await screen.findByRole('button', { name: 'Start backup' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('This plan is no longer available')
    expect(screen.getByLabelText('Folder to keep it in')).toHaveValue('/home/ada/Mail')
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await user.click(await screen.findByRole('button', { name: 'Start backup' }))
    expect(await screen.findByText(/Disk\./)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Start backup' })).toBeInTheDocument()
  })

  it('keeps every choice when going back from the plan, ticked folders included', async () => {
    const user = userEvent.setup()
    const { calls } = flow()
    await user.click(screen.getByRole('button', { name: 'Choose folder' }))
    await user.click(screen.getByRole('radio', { name: 'Only the folders I choose' }))
    const list = await screen.findByRole('list', { name: 'Folders to back up' })
    await user.click(within(list).getAllByRole('checkbox')[0]!)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await user.click(await screen.findByRole('button', { name: 'Back' }))
    expect(screen.getByRole('heading', { name: 'Back up Old box' })).toHaveFocus()
    expect(screen.getByLabelText('Folder to keep it in')).toHaveValue('/home/ada/Mail')
    expect(screen.getByRole('radio', { name: 'Only the folders I choose' })).toBeChecked()
    const again = await screen.findByRole('list', { name: 'Folders to back up' })
    expect(within(again).getAllByRole('checkbox')[0]).toBeChecked()
    expect(calls.filter((call) => call.command === 'list_folders')).toHaveLength(2)
  })
})
