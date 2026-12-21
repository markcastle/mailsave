import { act, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { JOB_FINISHED, JOB_PROGRESS, JOB_STATE } from '../../api'
import { backup, copyingProgress } from '../../test/backupFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { transfer } from '../../test/transferFixtures'
import { JobMonitor } from './JobMonitor'

const started = backup.jobStarted
const running = backup.eventStateRunning.job

function status() {
  return screen.getAllByRole('status')[0]!
}

describe('JobMonitor: a job this window runs', () => {
  it('follows the job live, announces its state and shows the report when it ends', async () => {
    const fake = renderWithShell(<JobMonitor jobId={started.id} initial={started} />, {
      get_job: () => ({ ...backup.jobDetailCompleted, job: running, runningHere: true }),
      get_report: () => backup.reportCompleted,
    })
    expect(status()).toHaveTextContent('Planning')
    await waitFor(() => expect(fake.listening(JOB_FINISHED)).toBe(1))
    expect(await screen.findByText('Copying')).toBeInTheDocument()
    expect(status()).toHaveAttribute('aria-live', 'polite')
    expect(screen.getByText('Ada at home into Ada.mailarc')).toBeInTheDocument()

    act(() => fake.emit(JOB_PROGRESS, { revision: 5, progress: copyingProgress({ revision: 5 }) }))
    expect(screen.getByText('Copying folder 2 of 3: Sent.')).toBeInTheDocument()
    // A late snapshot is dropped; one for another job is ignored.
    act(() => fake.emit(JOB_PROGRESS, { revision: 6, progress: copyingProgress({ revision: 4, currentFolder: 'Old' }) }))
    act(() => fake.emit(JOB_PROGRESS, { revision: 7, progress: copyingProgress({ revision: 9, jobId: 'other', currentFolder: 'Other' }) }))
    expect(screen.getByText('Copying folder 2 of 3: Sent.')).toBeInTheDocument()
    act(() => fake.emit(JOB_STATE, { ...backup.eventStateRunning, job: { ...running, id: 'other', state: 'failed' } }))
    expect(screen.getByText('Copying')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Pause' })).toBeInTheDocument()

    act(() => fake.emit(JOB_FINISHED, backup.eventFinished))
    expect(await screen.findByRole('heading', { name: 'The backup completed.' })).toBeInTheDocument()
    expect(status()).toHaveTextContent('Completed')
    expect(screen.queryByRole('progressbar')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Pause' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Cancel backup' })).not.toBeInTheDocument()
  })

  it('says honestly that a job waits for another one (J-1), and does not offer Pause while it waits', async () => {
    const waiting = backup.eventStateWaiting
    const fake = renderWithShell(<JobMonitor jobId={waiting.job.id} />, {
      get_job: () => ({ ...backup.jobDetailCompleted, job: waiting.job, runningHere: true }),
    })
    expect(screen.getByText('Loading the job.')).toBeInTheDocument()
    await waitFor(() => expect(fake.listening(JOB_STATE)).toBe(1))
    act(() => fake.emit(JOB_STATE, waiting))
    expect(await screen.findByText('Waiting: another job is running. This one starts when it finishes.')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Pause' })).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Cancel backup' })).toHaveAccessibleDescription(
      /Neither removes anything already in the archive/,
    )
  })

  it('pauses after the message in hand, offers Stop now while it pauses, then Resume', async () => {
    const user = userEvent.setup()
    const pausing = backup.pauseRequested.job
    const paused = backup.jobDetailPaused.job
    const fake = renderWithShell(<JobMonitor jobId={pausing.id} initial={{ ...pausing, requested: null }} />, {
      get_job: () => ({ ...backup.jobDetailPaused, job: { ...pausing, requested: null }, runningHere: true }),
      pause_job: () => backup.pauseRequested,
      stop_job_now: () => undefined,
      get_report: () => backup.reportPaused,
      resume_job: () => ({ ...paused, state: 'queued', resumable: false }),
    })
    await waitFor(() => expect(fake.calls.some((call) => call.command === 'get_job')).toBe(true))
    await user.click(await screen.findByRole('button', { name: 'Pause' }))
    expect(await screen.findByText('Pausing after the message being copied. The archive stays consistent.')).toBeInTheDocument()
    expect(status()).toHaveTextContent('Copying: pause asked for')
    expect(screen.queryByRole('button', { name: 'Pause' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Stop now' }))
    expect(await screen.findByText(/Stopping now, without waiting for the message in flight/)).toBeInTheDocument()
    expect(fake.calls.filter((call) => call.command === 'stop_job_now')).toEqual([
      { command: 'stop_job_now', args: { jobId: pausing.id } },
    ])

    act(() =>
      fake.emit(JOB_FINISHED, { revision: 9, job: paused, hasReport: true, problem: null }),
    )
    expect(await screen.findByRole('heading', { name: /The backup is paused/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Stop now' })).not.toBeInTheDocument()
    expect(screen.queryByText(/Stopping now/)).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Resume' }))
    expect(await screen.findByText('Resumed. Only what the archive does not hold yet is fetched.')).toBeInTheDocument()
    expect(status()).toHaveTextContent('Waiting for its turn')
    expect(screen.queryByRole('heading', { name: /The backup is paused/ })).not.toBeInTheDocument()
  })

  it('shows MailSave\'s own trouble with a job, and a refused request, without hiding them', async () => {
    const user = userEvent.setup()
    const fake = renderWithShell(<JobMonitor jobId={running.id} initial={running} />, {
      get_job: () => ({ ...backup.jobDetailCompleted, job: running, runningHere: true }),
      pause_job: () => Promise.reject(backup.errorJobStateConflict),
    })
    await user.click(await screen.findByRole('button', { name: 'Pause' }))
    expect(await screen.findByRole('alert')).toHaveTextContent(/is completed: it is finished; there is nothing to stop/)
    await waitFor(() => expect(fake.listening(JOB_FINISHED)).toBe(1))
    act(() =>
      fake.emit(JOB_FINISHED, {
        revision: 3,
        job: { ...running, state: 'failed', errorMessage: 'The server went away. Try again later.' },
        hasReport: false,
        problem: 'MailSave could not keep its own record of this job up to date.',
      }),
    )
    expect(await screen.findByText('MailSave could not keep its own record of this job up to date.')).toBeInTheDocument()
    expect(screen.getByText('The server went away. Try again later.')).toBeInTheDocument()
    expect(status()).toHaveTextContent('Failed')
  })
})

describe('JobMonitor: a job opened from the list', () => {
  it('cancels a paused job at once, keeping what it copied', async () => {
    const user = userEvent.setup()
    const paused = backup.jobDetailPaused.job
    renderWithShell(<JobMonitor jobId={paused.id} initial={paused} />, {
      get_job: () => backup.jobDetailPaused,
      get_report: () => backup.reportPaused,
      cancel_job: () => ({ ...backup.cancelPaused, job: { ...backup.cancelPaused.job, id: paused.id } }),
    })
    expect(await screen.findByRole('heading', { name: /The backup is paused/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Stop now' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Cancel backup' }))
    expect(await screen.findByText('The job is cancelled. What it copied stays in the archive.')).toBeInTheDocument()
    expect(status()).toHaveTextContent('Cancelled')
    expect(screen.queryByRole('button', { name: 'Resume' })).not.toBeInTheDocument()
  })

  it('asks a job in another program to stop at its next safe boundary', async () => {
    const user = userEvent.setup()
    renderWithShell(<JobMonitor jobId={running.id} initial={running} />, {
      get_job: () => ({ ...backup.jobDetailCompleted, job: running, runningHere: false }),
      cancel_job: () => ({ immediate: false, job: { ...running, requested: 'cancel' } }),
    })
    await user.click(await screen.findByRole('button', { name: 'Cancel backup' }))
    expect(await screen.findByText('Stopping after the message being copied. What was copied stays in the archive.')).toBeInTheDocument()
    expect(status()).toHaveTextContent('Copying: cancel asked for')
    expect(screen.queryByRole('button', { name: 'Stop now' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Cancel backup' })).not.toBeInTheDocument()
  })

  it('says when a job has no report because it never ran', async () => {
    const cancelled = backup.eventFinishedCancelledQueued.job
    renderWithShell(<JobMonitor jobId={cancelled.id} />, {
      get_job: () => ({ ...backup.jobDetailCompleted, job: cancelled }),
      get_report: () => Promise.reject(shellError('reportUnavailable', 'This job has no report because it never started copying.')),
    })
    expect(await screen.findByText(/No report: This job has no report because it never started copying\./)).toBeInTheDocument()
  })

  it('says so when the job cannot be loaded', async () => {
    renderWithShell(<JobMonitor jobId="gone" />, {
      get_job: () => Promise.reject(shellError('jobNotFound', 'There is no job with this ID.')),
    })
    expect(await screen.findByText(/There is no job with this ID\./)).toBeInTheDocument()
  })

  it('lets a pause request for a paused job be told apart from one that took effect at once', async () => {
    const user = userEvent.setup()
    renderWithShell(<JobMonitor jobId={running.id} initial={running} />, {
      get_job: () => ({ ...backup.jobDetailCompleted, job: running, runningHere: false }),
      pause_job: () => ({ immediate: true, job: { ...running, state: 'paused', resumable: true } }),
    })
    await user.click(await screen.findByRole('button', { name: 'Pause' }))
    expect(await screen.findByText('The job is paused.')).toBeInTheDocument()
  })
})

describe('JobMonitor: a restore job', () => {
  const restore = transfer.restoreJobDetail.job
  const stopped = { ...restore, state: 'needs_attention' as const, resumable: true, errorMessage: 'The destination mailbox is full.' }

  it('shows the restore\'s own report, in a restore\'s words, and never asks for a backup report', async () => {
    const fake = renderWithShell(<JobMonitor jobId={restore.id} />, {
      get_job: () => transfer.restoreJobDetail,
      get_restore_report: () => transfer.restoreReport,
    })
    expect(await screen.findByRole('region', { name: 'Restore into Ada at work' })).toBeInTheDocument()
    expect(await screen.findByRole('heading', { name: 'The restore completed.' })).toBeInTheDocument()
    expect(screen.getByText('Ada.mailarc into Ada at work')).toBeInTheDocument()
    expect(screen.getAllByText(/created by this restore/)).toHaveLength(2)
    expect(fake.calls.some((call) => call.command === 'get_report')).toBe(false)
  })

  it('resumes a restore that stopped for the person, and cancels one in a restore\'s words', async () => {
    const user = userEvent.setup()
    const fake = renderWithShell(<JobMonitor jobId={restore.id} initial={stopped} />, {
      get_job: () => ({ ...transfer.restoreJobDetail, job: stopped }),
      get_restore_report: () => ({ ...transfer.restoreReport, outcome: 'needs_attention' }),
      resume_job: () => ({ ...restore, state: 'queued', resumable: false }),
      cancel_job: () => ({ immediate: false, job: { ...restore, state: 'running', requested: 'cancel' } }),
    })
    expect(await screen.findByRole('heading', { name: 'The restore stopped for something only you can settle.' })).toBeInTheDocument()
    expect(screen.getByText('The destination mailbox is full.')).toBeInTheDocument()
    expect(screen.getByText(/Neither removes anything from the destination\./)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Resume' }))
    expect(await screen.findByText('Resumed. Each message is looked for at the destination first; nothing is added twice.')).toBeInTheDocument()
    expect(fake.calls.find((call) => call.command === 'resume_job')?.args).toEqual({ jobId: restore.id })
    await user.click(screen.getByRole('button', { name: 'Cancel restore' }))
    expect(await screen.findByText('Stopping after the message being added. What was added stays at the destination.')).toBeInTheDocument()
  })

  it('lists what could not be added and what is uncertain, and says a broken destination rule out loud', async () => {
    const note = { folder: 'INBOX', archiveUid: 2, objectHash: 'ab'.repeat(32), code: 'append_refused', reason: 'The server refused it.' }
    renderWithShell(<JobMonitor jobId={restore.id} />, {
      get_job: () => transfer.restoreJobDetail,
      get_restore_report: () => ({
        ...transfer.restoreReport,
        outcome: 'completed_with_warnings',
        failures: [note],
        failuresNotListed: 2,
        unresolved: [{ ...note, archiveUid: 3, code: 'unknown_outcome', reason: 'The connection dropped while it was sent.' }],
        warnings: ['The destination does not keep custom marks.'],
        commands: { ...transfer.restoreReport.commands, withinDestinationRule: false, violations: ['EXPUNGE'] },
      }),
    })
    expect(await screen.findByRole('heading', { name: 'The restore completed with warnings. Read them below.' })).toBeInTheDocument()
    expect(screen.getByText('3 messages could not be added')).toBeInTheDocument()
    expect(screen.getByText('1 message is uncertain')).toBeInTheDocument()
    expect(screen.getByText('INBOX, archived message 2: The server refused it.')).toBeInTheDocument()
    expect(screen.getByText('INBOX, archived message 3: The connection dropped while it was sent.')).toBeInTheDocument()
    expect(screen.getByText(/2 more are not listed here/)).toBeInTheDocument()
    expect(screen.getByText('The destination does not keep custom marks.')).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('MailSave sent a command a restore must never send')
    expect(screen.getByRole('alert')).toHaveTextContent('EXPUNGE')
  })

  it('exports a restore\'s report through the same save dialog', async () => {
    const user = userEvent.setup()
    const fake = renderWithShell(<JobMonitor jobId={restore.id} />, {
      get_job: () => transfer.restoreJobDetail,
      get_restore_report: () => transfer.restoreReport,
      export_report: () => ({ ...backup.exportedJson, path: '/home/ada/restore.csv', format: 'csv' }),
    })
    await user.click(await screen.findByRole('button', { name: 'Export report as CSV' }))
    expect(await screen.findByText('Saved the report as CSV to /home/ada/restore.csv.')).toBeInTheDocument()
    expect(fake.calls.find((call) => call.command === 'export_report')?.args).toEqual({ jobId: restore.id, format: 'csv' })
  })
})
