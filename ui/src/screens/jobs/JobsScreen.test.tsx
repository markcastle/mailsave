import { act, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { JOB_FINISHED, JOB_STATE } from '../../api'
import { backup } from '../../test/backupFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { transfer } from '../../test/transferFixtures'
import { JobsScreen } from './JobsScreen'

describe('Jobs', () => {
  it('lists every job, newest first, with its state in words and whether it can be resumed', async () => {
    renderWithShell(<JobsScreen />, { list_jobs: () => backup.jobList })
    const list = await screen.findByRole('list', { name: 'Jobs' })
    const items = within(list).getAllByRole('article')
    expect(items).toHaveLength(3)
    expect(within(items[0]!).getByText('Cancelled')).toBeInTheDocument()
    expect(within(items[0]!).getByText(/Ada at home into Second\.mailarc/)).toBeInTheDocument()
    expect(within(items[1]!).getByText('Paused')).toBeInTheDocument()
    expect(within(items[1]!).getByText('Can be resumed. Only what is missing is fetched.')).toBeInTheDocument()
    expect(within(items[1]!).getByRole('button', { name: 'Open the backup: Ada at home into Slow.mailarc' })).toHaveTextContent(
      'Open to resume',
    )
    expect(within(items[2]!).getByText('Completed')).toBeInTheDocument()
  })

  it('lists restores and the jobs of a migration by what they are', async () => {
    const direct = transfer.migrationDirect
    const stopped = { ...transfer.migrationStopped.restoreJob!, resumable: true }
    renderWithShell(<JobsScreen />, { list_jobs: () => [stopped, direct.restoreJob!, direct.backupJob!] })
    const items = within(await screen.findByRole('list', { name: 'Jobs' })).getAllByRole('article')
    expect(within(items[0]!).getByRole('heading', { name: 'Restore into Margaret at work' })).toBeInTheDocument()
    expect(within(items[0]!).getByText('Can be resumed. Nothing is added twice.')).toBeInTheDocument()
    expect(within(items[0]!).getByRole('button', { name: 'Open the restore: Margaret.mailarc into Margaret at work' })).toBeInTheDocument()
    expect(within(items[1]!).getByText(/MailSave's temporary store \(direct migration\) into Linus at the club/)).toBeInTheDocument()
    expect(within(items[2]!).getByRole('heading', { name: 'Backup of Linus at home' })).toBeInTheDocument()
  })

  it('keeps the list up to date from job events', async () => {
    const fake = renderWithShell(<JobsScreen />, { list_jobs: () => backup.jobList })
    await screen.findByRole('list', { name: 'Jobs' })
    await waitFor(() => expect(fake.listening(JOB_FINISHED)).toBe(1))
    act(() => fake.emit(JOB_STATE, backup.eventStateRunning))
    act(() => fake.emit(JOB_STATE, { ...backup.eventStateWaiting, job: { ...backup.eventStateWaiting.job, id: 'new-job' } }))
    const items = within(screen.getByRole('list', { name: 'Jobs' })).getAllByRole('article')
    expect(items).toHaveLength(4)
    expect(within(items[0]!).getByText('Waiting for its turn')).toBeInTheDocument()
    expect(within(items[3]!).getByText('Copying')).toBeInTheDocument()
    act(() => fake.emit(JOB_FINISHED, backup.eventFinished))
    expect(within(screen.getAllByRole('article')[3]!).getByText('Completed')).toBeInTheDocument()
  })

  it('opens a job into its live view and report, and comes back to a fresh list', async () => {
    const user = userEvent.setup()
    const fake = renderWithShell(<JobsScreen />, {
      list_jobs: () => backup.jobList,
      get_job: () => backup.jobDetailPaused,
      get_report: () => backup.reportPaused,
    })
    await user.click(await screen.findByRole('button', { name: /into Slow\.mailarc/ }))
    expect(await screen.findByRole('heading', { name: /The backup is paused/ })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Resume' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Back to jobs' }))
    expect(await screen.findByRole('list', { name: 'Jobs' })).toBeInTheDocument()
    expect(fake.calls.filter((call) => call.command === 'list_jobs')).toHaveLength(2)
  })

  it('leads an empty list to the Accounts screen and says when the list cannot be loaded', async () => {
    const { unmount } = renderWithShell(<JobsScreen />)
    expect(await screen.findByRole('heading', { name: 'No jobs yet' })).toBeInTheDocument()
    unmount()
    renderWithShell(<JobsScreen />, {
      list_jobs: () => Promise.reject(shellError('databaseFailed', 'MailSave could not open its database.')),
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('MailSave could not open its database.')
  })

  it('says when going back to the list fails', async () => {
    const user = userEvent.setup()
    let calls = 0
    renderWithShell(<JobsScreen />, {
      list_jobs: () => (calls++ === 0 ? backup.jobList : Promise.reject(shellError('databaseFailed', 'Gone.'))),
      get_job: () => backup.jobDetailPaused,
      get_report: () => backup.reportPaused,
    })
    await user.click(await screen.findByRole('button', { name: /into Slow\.mailarc/ }))
    await user.click(await screen.findByRole('button', { name: 'Back to jobs' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('Gone.')
  })
})
