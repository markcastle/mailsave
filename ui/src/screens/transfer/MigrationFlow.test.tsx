import { act, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { MIGRATION_STEP, type MigrationOutcome } from '../../api'
import { engine } from '../../test/engineFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { transfer } from '../../test/transferFixtures'
import { MigrationFlow } from './MigrationFlow'

const accounts = engine.accountListMixed
const [first, second] = [accounts[0]!, accounts[1]!]

/** A `run_migration` that ends when the test says so. */
function pendingRun() {
  let end: (outcome: MigrationOutcome) => void = () => {}
  let fail: (reason: unknown) => void = () => {}
  const promise = new Promise<MigrationOutcome>((resolve, reject) => {
    end = resolve
    fail = reject
  })
  return { promise, end, fail }
}

function flow(handlers: Parameters<typeof renderWithShell>[1] = {}) {
  return renderWithShell(<MigrationFlow accounts={accounts} />, {
    choose_folder: () => '/home/ada/Mail',
    list_folders: () => engine.foldersListed,
    plan_migration: () => transfer.planMigrationFirst,
    run_migration: () => transfer.migrationViaArchive,
    get_job: (args) => ({ ...transfer.restoreJobDetail, job: { ...transfer.restoreJobDetail.job, id: args?.jobId as string } }),
    get_report: () => Promise.reject(shellError('reportUnavailable', 'No report.')),
    get_restore_report: () => transfer.restoreReport,
    ...handlers,
  })
}

/** Fills in a new archive and asks for the plan. */
async function planViaArchive(user: ReturnType<typeof userEvent.setup>) {
  await user.type(screen.getByLabelText('Folder to keep it in'), '/home/ada/Mail')
  await user.click(screen.getByRole('button', { name: 'Make a plan' }))
  await screen.findByRole('heading', { name: 'Check the migration plan' })
}

describe('Migrate: choosing', () => {
  it('starts with two different accounts, the archive route and honest words about what it does', () => {
    flow()
    expect(screen.getByRole('heading', { name: 'Migrate a mailbox' })).toHaveFocus()
    expect(screen.getByLabelText('Copy from')).toHaveValue(first.id)
    expect(screen.getByLabelText('Copy into')).toHaveValue(second.id)
    expect(screen.getByRole('radio', { name: /Through an archive \(recommended\)/ })).toBeChecked()
    expect(screen.getByRole('radio', { name: /Directly:.*No archive is kept, so no backup results\./ })).not.toBeChecked()
    expect(screen.getByLabelText('Archive name')).toHaveValue(first.displayName)
    expect(screen.getByRole('checkbox', { name: /Bring read, flagged and other marks/ })).toBeChecked()
    expect(screen.getByText(/It\s+changes no DNS or MX record/)).toBeInTheDocument()
  })

  it('says what is missing before asking the shell', async () => {
    const user = userEvent.setup()
    const { calls } = flow()
    await user.selectOptions(screen.getByLabelText('Copy into'), first.id)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Choose two different accounts.')
    await user.selectOptions(screen.getByLabelText('Copy into'), second.id)
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Choose the folder to keep the new archive in.')
    await user.click(screen.getByRole('radio', { name: /Directly/ }))
    await user.click(screen.getByRole('button', { name: 'Add a folder rule' }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Fill in both folders of each folder rule, or remove the rule.')
    expect(calls.some((call) => call.command === 'plan_migration')).toBe(false)
  })

  it('says which side could not be read, with what to do', async () => {
    const user = userEvent.setup()
    flow({
      plan_migration: () => ({
        outcome: 'failed',
        side: 'destination',
        failure: { class: 'auth', code: 'auth_failed', message: 'The server refused the password.', remedy: 'Enter it again.', needsYou: true },
      }),
    })
    await user.click(screen.getByRole('radio', { name: /Directly/ }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('The destination could not be read')
    expect(alert).toHaveTextContent('What you can do: Enter it again.')
    expect(alert).toHaveTextContent('This needs you')
  })
})

describe('Migrate: the plan', () => {
  it('shows the source, and says honestly that the folder mapping comes after the first fetch', async () => {
    const user = userEvent.setup()
    const { calls } = flow()
    await planViaArchive(user)
    expect(screen.getByRole('heading', { name: 'Check the migration plan' })).toHaveFocus()
    expect(within(screen.getByRole('region', { name: 'Plan' })).getByText(/4 messages, about 392 bytes/)).toBeInTheDocument()
    expect(screen.getByText(/Where each folder goes is worked out from the mail once it has been fetched/)).toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'Restore plan' })).not.toBeInTheDocument()
    expect(calls.find((call) => call.command === 'plan_migration')?.args).toEqual({
      form: {
        sourceAccountId: first.id,
        destinationAccountId: second.id,
        route: { mode: 'viaArchive', archive: { kind: 'new', parent: '/home/ada/Mail', name: first.displayName } },
        folders: null,
        mapping: {
          root: null,
          rules: [],
          useRoles: true,
          includeTrash: false,
          includeJunk: false,
          includeDeleted: false,
          onlyPresent: false,
          syncFlags: true,
        },
      },
    })
  })

  it('shows the destination too when the archive of an earlier pass is there', async () => {
    const user = userEvent.setup()
    flow({ plan_migration: () => transfer.planMigrationAgain })
    await planViaArchive(user)
    const restore = within(screen.getByRole('region', { name: 'Restore plan' }))
    expect(restore.getByText(/At most 0 messages of 4 messages in scope/)).toBeInTheDocument()
    expect(screen.getByText(/Mail the backup adds is restored as well\./)).toBeInTheDocument()
  })

  it('warns that a direct migration keeps no archive, with the real size of its temporary store', async () => {
    const user = userEvent.setup()
    const { calls } = flow({ plan_migration: () => transfer.planMigrationDirect })
    await user.click(screen.getByRole('radio', { name: /Directly/ }))
    await user.click(screen.getByRole('checkbox', { name: /Start over/ }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await screen.findByRole('heading', { name: 'Check the migration plan' })
    expect(screen.getByText('A direct migration keeps no archive')).toBeInTheDocument()
    expect(screen.getByText(/At most 2\.0 GB is kept on this computer at a time/)).toBeInTheDocument()
    expect(calls.find((call) => call.command === 'plan_migration')?.args).toMatchObject({
      form: { route: { mode: 'direct', startOver: true } },
    })
    await user.click(screen.getByRole('button', { name: 'Back' }))
    expect(screen.getByRole('checkbox', { name: /Start over/ })).toBeChecked()
  })
})

describe('Migrate: running', () => {
  it('follows the migration part by part, opens each part as a job and shows how it ended', async () => {
    const user = userEvent.setup()
    const run = pendingRun()
    const fake = flow({ run_migration: () => run.promise })
    await planViaArchive(user)
    await user.click(screen.getByRole('button', { name: 'Start migration' }))
    expect(await screen.findByRole('heading', { name: `Migrating ${first.displayName} into ${second.displayName}` })).toHaveFocus()
    const call = fake.calls.find((item) => item.command === 'run_migration')!
    const operationId = call.args?.operationId as string
    expect(operationId).toMatch(/^[a-z0-9-]{1,64}$/)
    expect(call.args?.form).toMatchObject({ sourceAccountId: first.id, destinationAccountId: second.id })
    expect(screen.getByText('Starting.')).toBeInTheDocument()
    await waitFor(() => expect(fake.listening(MIGRATION_STEP)).toBe(1))

    const outcome = transfer.migrationViaArchive
    // A step of another migration is not this one's.
    act(() => fake.emit(MIGRATION_STEP, { operationId: 'someone-else', revision: 1, step: { step: 'restoring' }, jobId: 'other' }))
    expect(screen.getByText('Starting.')).toBeInTheDocument()
    act(() => fake.emit(MIGRATION_STEP, { operationId, revision: 2, step: { step: 'backingUp' }, jobId: null }))
    expect(screen.getByText('Step 1 of 2: backing up the source into the archive.')).toBeInTheDocument()
    act(() => fake.emit(MIGRATION_STEP, { operationId, revision: 3, step: { step: 'backingUp' }, jobId: outcome.backupJob!.id }))
    await waitFor(() => expect(fake.calls.some((item) => item.command === 'get_job' && item.args?.jobId === outcome.backupJob!.id)).toBe(true))
    act(() => fake.emit(MIGRATION_STEP, { operationId, revision: 5, step: { step: 'restoring' }, jobId: outcome.restoreJob!.id }))
    // A late step is dropped.
    act(() => fake.emit(MIGRATION_STEP, { operationId, revision: 4, step: { step: 'backingUp' }, jobId: outcome.backupJob!.id }))
    expect(screen.getByText('Step 2 of 2: restoring the archive into the destination.')).toBeInTheDocument()
    expect(screen.getByText(/Pausing or cancelling the job below stops the migration/)).toBeInTheDocument()

    await act(async () => run.end(outcome))
    expect(await screen.findByRole('heading', { name: 'The migration completed.' })).toHaveFocus()
    expect(screen.getByText(/The archive \/home\/ada\/Mail\/Linus\.mailarc is kept: it is your backup of/)).toBeInTheDocument()
    expect(screen.getByText(/MailSave changed no DNS or MX record/)).toBeInTheDocument()
    expect(await screen.findByRole('heading', { name: 'The restore completed.' })).toBeInTheDocument()

    // The next pass adds to the archive this one made.
    await user.click(screen.getByRole('button', { name: 'Run it again or change it' }))
    expect(screen.getByRole('radio', { name: /An existing archive/ })).toBeChecked()
    expect(screen.getByLabelText('Archive folder')).toHaveValue('/home/ada/Mail/Linus.mailarc')
  })

  it('says where a migration stopped and why, and that running it again is safe', async () => {
    const user = userEvent.setup()
    flow({ run_migration: () => transfer.migrationStopped })
    await planViaArchive(user)
    await user.click(screen.getByRole('button', { name: 'Start migration' }))
    expect(await screen.findByRole('heading', { name: 'The migration stopped while writing to the destination.' })).toBeInTheDocument()
    expect(screen.getByText('The job is: needs your attention.')).toBeInTheDocument()
    expect(screen.getByText(/The destination mailbox is full\./)).toBeInTheDocument()
    expect(screen.getByText('Run the migration again to continue. Nothing is fetched or added twice.')).toBeInTheDocument()
  })

  it('reports the figures of a direct migration and that nothing is left behind', async () => {
    const user = userEvent.setup()
    flow({ plan_migration: () => transfer.planMigrationDirect, run_migration: () => transfer.migrationDirect })
    await user.click(screen.getByRole('radio', { name: /Directly/ }))
    await user.click(screen.getByRole('button', { name: 'Make a plan' }))
    await user.click(await screen.findByRole('button', { name: 'Start migration' }))
    const figures = within(await screen.findByRole('list', { name: 'What the direct migration did' }))
    expect(figures.getByText('4 messages fetched (392 bytes) in 1 round.')).toBeInTheDocument()
    expect(figures.getByText('4 messages added to the destination; 0 messages were already there.')).toBeInTheDocument()
    expect(figures.getByText('Nothing is left on this computer. No archive was kept, so this was not a backup.')).toBeInTheDocument()
    expect(screen.queryByText(/is kept: it is your backup/)).not.toBeInTheDocument()
  })

  it('goes back to the choices with the reason when the migration could not run', async () => {
    const user = userEvent.setup()
    flow({ run_migration: () => Promise.reject(shellError('invalidRequest', 'The source and the destination are the same mailbox.')) })
    await planViaArchive(user)
    await user.click(screen.getByRole('button', { name: 'Start migration' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('The source and the destination are the same mailbox.')
    expect(screen.getByRole('heading', { name: 'Migrate a mailbox' })).toBeInTheDocument()
  })
})
