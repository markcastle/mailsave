import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { backup } from '../test/backupFixtures'
import { engine } from '../test/engineFixtures'
import { shellError } from '../test/fakeTransport'
import { renderWithShell } from '../test/render'
import { Dashboard } from './Dashboard'

function dashboard(handlers: Parameters<typeof renderWithShell>[1] = {}) {
  const props = { onAddAccount: vi.fn<() => void>(), onOpenAccounts: vi.fn<() => void>(), onBackUp: vi.fn<() => void>(), onMigrate: vi.fn<() => void>(), onRestore: vi.fn<() => void>(), onOpenJobs: vi.fn<() => void>() }
  return { ...renderWithShell(<Dashboard {...props} />, { list_accounts: () => engine.accountListMixed, ...handlers }), props }
}

describe('Dashboard', () => {
  it('shows the latest three jobs with their state, and opens Jobs and the backup flow', async () => {
    const user = userEvent.setup()
    const four = [...backup.jobList, { ...backup.jobList[2]!, id: 'older', accountName: 'Oldest' }]
    const { props } = dashboard({ list_jobs: () => four })
    const recent = await screen.findByRole('list', { name: 'Recent jobs' })
    const items = within(recent).getAllByRole('listitem')
    expect(items).toHaveLength(3)
    expect(items[1]).toHaveTextContent('Ada at home into Slow.mailarc. Started 2026-12-19 10:00 UTC.Paused')
    await user.click(screen.getAllByRole('button', { name: 'Open Jobs' })[0]!)
    expect(props.onOpenJobs).toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Back up' }))
    expect(props.onBackUp).toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Migrate' }))
    expect(props.onMigrate).toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Restore' }))
    expect(props.onRestore).toHaveBeenCalled()
  })

  it('says that a migration needs two accounts when only one is saved', async () => {
    const user = userEvent.setup()
    const { props } = dashboard({ list_accounts: () => engine.accountListMixed.slice(0, 1) })
    const migrate = await screen.findByRole('button', { name: 'Migrate' })
    expect(migrate).toHaveAttribute('aria-disabled', 'true')
    expect(migrate).toHaveAccessibleDescription(/needs two saved accounts/)
    await user.click(migrate)
    expect(props.onMigrate).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: 'Restore' })).not.toHaveAttribute('aria-disabled')
  })

  it('says so when there are no jobs yet', async () => {
    dashboard()
    expect(await screen.findByText('No jobs yet.')).toBeInTheDocument()
    expect(screen.queryByText(/needs? you/)).not.toBeInTheDocument()
  })

  it('raises a banner for jobs that were interrupted, failed or need a decision', async () => {
    const user = userEvent.setup()
    const jobs = [
      { ...backup.jobList[0]!, state: 'interrupted' as const },
      { ...backup.jobList[1]!, state: 'failed' as const },
    ]
    const { props } = dashboard({ list_jobs: () => jobs })
    const banner = await screen.findByText('2 jobs need you')
    expect(banner.parentElement).toHaveTextContent('Interrupted jobs are never resumed by themselves.')
    await user.click(within(banner.parentElement!).getByRole('button', { name: 'Open Jobs' }))
    expect(props.onOpenJobs).toHaveBeenCalled()
  })

  it('names one job that needs you in the singular', async () => {
    dashboard({ list_jobs: () => [{ ...backup.jobList[0]!, state: 'needs_attention' as const }] })
    expect(await screen.findByText('1 job needs you')).toBeInTheDocument()
  })

  it('says so when the jobs cannot be loaded', async () => {
    dashboard({ list_jobs: () => Promise.reject(shellError('databaseFailed', 'The jobs table is damaged.')) })
    expect(await screen.findByRole('alert')).toHaveTextContent('The jobs could not be loadedThe jobs table is damaged.')
  })
})
