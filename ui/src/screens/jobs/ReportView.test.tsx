import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import type { BackupReport } from '../../api'
import { backup } from '../../test/backupFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { ReportView } from './ReportView'

function rowOf(name: string) {
  return within(screen.getByRole('rowheader', { name }).closest('tr')!)
}

describe('ReportView', () => {
  it('shows a completed backup with per-folder counts, the level reached and the advice', () => {
    renderWithShell(<ReportView report={backup.reportCompleted} />)
    expect(screen.getByRole('heading', { name: 'The backup completed.' })).toBeInTheDocument()
    expect(screen.getByText('Ada at home (ada at 127.0.0.1:11143)')).toBeInTheDocument()
    expect(screen.getByText('/home/ada/Mail/Ada.mailarc')).toBeInTheDocument()
    expect(screen.getByText(/Verified the messages this run stored: 4 of 4, level exact \(V4\)/)).toBeInTheDocument()
    expect(screen.getByText('Plaintext: not encrypted').parentElement).toHaveTextContent('Warning: Plaintext: not encrypted')
    expect(screen.getByText(/Change this account's password/)).toBeInTheDocument()
    const inbox = rowOf('INBOX')
    expect(inbox.getAllByRole('cell').map((cell) => cell.textContent)).toEqual(['3', '3', '0', '0', '0', '0', 'Done'])
    expect(rowOf('All folders').getByText('392 bytes copied')).toBeInTheDocument()
    expect(screen.getByText(/Commands sent: LOGIN x2, LIST, EXAMINE x6/)).toBeInTheDocument()
    expect(screen.queryByText(/incomplete/)).not.toBeInTheDocument()
    expect(screen.queryByText(/could not be copied/)).not.toBeInTheDocument()
  })

  it('says a paused run was not verified and that the archive is incomplete', () => {
    renderWithShell(<ReportView report={backup.reportPaused} />)
    expect(screen.getByText(/Not checked: the job stopped before it could read back what it stored/)).toBeInTheDocument()
    expect(screen.getByText(/The archive is incomplete: this run did not read every folder in full/)).toBeInTheDocument()
    expect(rowOf('INBOX').getByText('Stopped part way')).toBeInTheDocument()
    expect(rowOf('INBOX').getByText(/The run was stopped before this folder was finished/)).toBeInTheDocument()
  })

  it('hides no failure: messages, vanished ones, mismatches, warnings, oddities and the error', () => {
    const report: BackupReport = {
      ...backup.reportCompleted,
      outcome: 'completed_with_warnings',
      failures: [{ folder: 'INBOX', uid: 7, code: 'too_large', reason: 'it is larger than the limit', announcedBytes: 2048 }],
      failuresNotListed: 2,
      vanished: [{ folder: 'Sent', uid: 3, code: 'source_vanished', reason: 'it was deleted on the server', announcedBytes: null }],
      vanishedNotListed: 0,
      warnings: ['The archive could not be closed cleanly: disk.'],
      quirks: [{ kind: 'missing_size', count: 2 }],
      error: { class: 'network', code: 'dropped', message: 'The server went away.', remedy: 'Try again later.' },
      verification: {
        ...backup.reportCompleted.verification!,
        problems: [{ folder: 'INBOX', objectHash: 'abcdef0123456789', problem: 'corrupt' }],
      },
      folders: backup.reportCompleted.folders.map((folder, index) =>
        index === 0 ? { ...folder, state: 'failed', counts: { ...folder.counts, failed: 3 } } : index === 1 ? { ...folder, state: 'skipped' } : { ...folder, state: 'not_reached' },
      ),
    }
    renderWithShell(<ReportView report={report} />)
    expect(screen.getByRole('heading', { name: /completed with warnings/ })).toBeInTheDocument()
    expect(screen.getByText('3 messages could not be copied')).toBeInTheDocument()
    expect(screen.getByText('INBOX, message 7: it is larger than the limit (the server announced 2.0 KB)')).toBeInTheDocument()
    expect(screen.getByText(/2 more are not listed here/)).toBeInTheDocument()
    expect(screen.getByText('Sent, message 3: it was deleted on the server')).toBeInTheDocument()
    expect(screen.getByText('INBOX: corrupt (abcdef012345)')).toBeInTheDocument()
    expect(screen.getByText('The archive could not be closed cleanly: disk.')).toBeInTheDocument()
    expect(screen.getByText('Server oddities handled: missing_size (2).')).toBeInTheDocument()
    const alert = screen.getAllByRole('alert').find((element) => element.textContent?.includes('Why it stopped'))
    expect(alert).toHaveTextContent('The server went away.What you can do: Try again later.')
    expect(rowOf('INBOX').getByText('Failed')).toBeInTheDocument()
    expect(rowOf('INBOX').getAllByRole('cell')[3]).toHaveClass('text-danger')
    expect(rowOf('Sent').getByText('Skipped')).toBeInTheDocument()
    expect(rowOf('Projects').getByText('Not reached')).toBeInTheDocument()
  })

  it('shows a folder state it does not know as it is', () => {
    const report = { ...backup.reportCompleted, folders: [{ ...backup.reportCompleted.folders[0]!, state: 'odd' }] }
    renderWithShell(<ReportView report={report} />)
    expect(rowOf('INBOX').getByText('odd')).toBeInTheDocument()
  })

  it('exports the report as JSON or CSV to the file the person picks, and says when nothing was saved', async () => {
    const user = userEvent.setup()
    const answers = [backup.exportedJson, null]
    const { calls } = renderWithShell(<ReportView report={backup.reportCompleted} />, {
      export_report: () => answers.shift(),
    })
    await user.click(screen.getByRole('button', { name: 'Export report as JSON' }))
    expect(await screen.findByText('Saved the report as JSON to /home/ada/Mail/report.json.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Export report as CSV' }))
    expect(await screen.findByText('Not saved: no file was chosen.')).toBeInTheDocument()
    expect(calls.filter((call) => call.command === 'export_report').map((call) => call.args)).toEqual([
      { jobId: backup.reportCompleted.jobId, format: 'json' },
      { jobId: backup.reportCompleted.jobId, format: 'csv' },
    ])
  })

  it('never writes over a file, and says so', async () => {
    const user = userEvent.setup()
    renderWithShell(<ReportView report={backup.reportCompleted} />, {
      export_report: () => Promise.reject(backup.errorFileExists),
    })
    await user.click(screen.getByRole('button', { name: 'Export report as CSV' }))
    expect(await screen.findByText(/already exists, so the report was not written\. Choose another file name/)).toHaveClass(
      'text-danger',
    )
  })

  it('keeps an unexpected export failure visible', async () => {
    const user = userEvent.setup()
    renderWithShell(<ReportView report={backup.reportCompleted} />, {
      export_report: () => Promise.reject(shellError('exportFailed', 'The disk is full.')),
    })
    await user.click(screen.getByRole('button', { name: 'Export report as JSON' }))
    expect(await screen.findByText('The disk is full.')).toBeInTheDocument()
  })
})
