import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { VERIFY_PROGRESS } from '../../api'
import { backup } from '../../test/backupFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { ArchivesScreen } from './ArchivesScreen'
import { VerifyResult } from './VerifyPanel'

const known = backup.archiveList
const path = known[0]!.path

function card(name: string) {
  return within(screen.getByRole('article', { name }))
}

describe('Archives', () => {
  it('lists the archives with what they hold and whether they are complete', async () => {
    renderWithShell(<ArchivesScreen onRestore={() => {}} />, { list_archives: () => known })
    await screen.findByRole('article', { name: 'Ada.mailarc' })
    const ada = card('Ada.mailarc')
    expect(ada.getByText('/home/ada/Mail/Ada.mailarc')).toBeInTheDocument()
    expect(ada.getByText(/4 messages, 392 bytes\. Complete: the last backup of each account read every folder in full\./)).toBeInTheDocument()
    expect(ada.getByText('Ada at home')).toBeInTheDocument()
    expect(ada.getByText(/3 folders, last backup 2026-12-19 10:00 UTC, 1 run$/)).toBeInTheDocument()
  })

  it('leads from an archive to restoring from it', async () => {
    const user = userEvent.setup()
    const chosen: string[] = []
    renderWithShell(<ArchivesScreen onRestore={(archive) => chosen.push(archive)} />, { list_archives: () => known })
    await user.click(await screen.findByRole('button', { name: 'Restore from Ada.mailarc' }))
    expect(chosen).toEqual(['/home/ada/Mail/Ada.mailarc'])
  })

  it('labels an incomplete archive and one that cannot be opened', async () => {
    const summary = known[0]!.summary!
    const incomplete = {
      ...summary,
      complete: false,
      accounts: [{ ...summary.accounts[0]!, complete: false, lastRun: null, runs: 0, folders: [summary.accounts[0]!.folders[0]!] }],
    }
    renderWithShell(<ArchivesScreen onRestore={() => {}} />, {
      list_archives: () => [
        { path: '/x/Partial.mailarc', summary: incomplete, problem: null },
        { path: '/x/Broken.mailarc', summary: null, problem: 'The index cannot be read.' },
      ],
    })
    expect(await screen.findByText(/Incomplete: the last backup did not read every folder in full/)).toBeInTheDocument()
    expect(card('Partial.mailarc').getByText(/1 folder, never backed up, incomplete/)).toBeInTheDocument()
    expect(card('Broken.mailarc').getByText('This archive cannot be opened: The index cannot be read.')).toBeInTheDocument()
    expect(card('Broken.mailarc').queryByRole('button', { name: /Verify/ })).not.toBeInTheDocument()
  })

  it('verifies an archive with live progress and says every message is intact, at the level reached', async () => {
    const user = userEvent.setup()
    let finish: (value: unknown) => void = () => undefined
    const fake = renderWithShell(<ArchivesScreen onRestore={() => {}} />, {
      list_archives: () => known,
      verify_archive: () => new Promise((resolve) => (finish = resolve)),
    })
    await user.click(await screen.findByRole('button', { name: 'Verify Ada.mailarc' }))
    expect(screen.getByText('Reading every stored message to check it. Nothing is changed.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Verify Ada.mailarc' })).toHaveAttribute('aria-disabled', 'true')
    const operationId = fake.calls.find((call) => call.command === 'verify_archive')!.args!.operationId as string
    expect(operationId).toMatch(/^verify-/)
    await waitFor(() => expect(fake.listening(VERIFY_PROGRESS)).toBe(1))
    act(() => fake.emit(VERIFY_PROGRESS, { ...backup.verifyProgressDone, operationId, revision: 2, messagesChecked: 2 }))
    expect(screen.getByText('Checked 2 of 4 stored messages.')).toBeInTheDocument()
    // Late, or for another check: ignored.
    act(() => fake.emit(VERIFY_PROGRESS, { ...backup.verifyProgressDone, operationId, revision: 1, messagesChecked: 1 }))
    act(() => fake.emit(VERIFY_PROGRESS, { ...backup.verifyProgressDone, operationId: 'other', revision: 9, messagesChecked: 3 }))
    expect(screen.getByText('Checked 2 of 4 stored messages.')).toBeInTheDocument()
    expect(screen.getByRole('progressbar', { name: 'Messages checked' })).toHaveAttribute('value', '2')
    act(() => finish(backup.verifyClean))
    expect(await screen.findByText('Every stored message is intact')).toBeInTheDocument()
    expect(screen.getByText(/4 messages checked, 4 intact\. Level: exact \(V4\)/)).toBeInTheDocument()
    expect(fake.listening(VERIFY_PROGRESS)).toBe(0)
    expect(fake.calls.find((call) => call.command === 'verify_archive')!.args!.path).toBe(path)
  })

  it('tells damaged and missing messages apart and says plainly that nothing is repaired (A23)', async () => {
    const user = userEvent.setup()
    renderWithShell(<ArchivesScreen onRestore={() => {}} />, { list_archives: () => known, verify_archive: () => backup.verifyDamaged })
    await user.click(await screen.findByRole('button', { name: 'Verify Ada.mailarc' }))
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('Some stored messages are damaged or missing')
    expect(alert).toHaveTextContent('2 of 4 checked messages are intact. 1 damaged, 1 missing. 2 messages in the archive cannot be restored exactly.')
    const damaged = within(screen.getByRole('region', { name: 'Damaged: the file does not match its fingerprint' }))
    expect(damaged.getByText(/objects\/7c\/7ce205af/)).toBeInTheDocument()
    expect(damaged.getByText(/its 52 bytes hash to/)).toBeInTheDocument()
    const missing = within(screen.getByRole('region', { name: 'Missing: the file is not there' }))
    expect(missing.getByText(/objects\/8c\/8c9f04cd/)).toBeInTheDocument()
    expect(alert).toHaveTextContent('MailSave does not repair archives and has changed nothing.')
  })

  it('says when an archive cannot be checked', async () => {
    const user = userEvent.setup()
    renderWithShell(<ArchivesScreen onRestore={() => {}} />, {
      list_archives: () => known,
      verify_archive: () => Promise.reject(shellError('archiveFailed', 'The archive is locked.')),
    })
    await user.click(await screen.findByRole('button', { name: 'Verify Ada.mailarc' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('The archive could not be checkedThe archive is locked.')
  })

  it('opens an archive made elsewhere with the folder picker', async () => {
    const user = userEvent.setup()
    const other = { ...backup.archiveSummary, path: '/media/usb/Old.mailarc' }
    const answers = ['/media/usb/Old.mailarc', null, '/home/ada']
    const fake = renderWithShell(<ArchivesScreen onRestore={() => {}} />, {
      choose_folder: () => answers.shift(),
      inspect_archive: (args) => (args?.path === '/home/ada' ? Promise.reject(backup.errorNotAnArchive) : other),
    })
    expect(await screen.findByRole('heading', { name: 'No archives yet' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Open an archive' }))
    expect(await screen.findByRole('article', { name: 'Old.mailarc' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Open an archive' }))
    await user.click(screen.getByRole('button', { name: 'Open an archive' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('is not a MailSave archive')
    expect(fake.calls.filter((call) => call.command === 'choose_folder').map((call) => call.args)).toEqual([
      { purpose: 'existing_archive' },
      { purpose: 'existing_archive' },
      { purpose: 'existing_archive' },
    ])
    expect(screen.getAllByRole('article')).toHaveLength(1)
  })

  it('says when the archives cannot be listed', async () => {
    renderWithShell(<ArchivesScreen onRestore={() => {}} />, {
      list_archives: () => Promise.reject(shellError('databaseFailed', 'MailSave could not open its database.')),
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('MailSave could not open its database.')
  })
})

describe('VerifyResult', () => {
  it('mentions leftovers and foreign files without calling them damage', () => {
    render(<VerifyResult summary={{ ...backup.verifyClean, orphans: ['ab'], foreignFiles: ['notes.txt'] }} />)
    expect(screen.getByText(/1 message file is not in the index yet/)).toBeInTheDocument()
    expect(screen.getByText(/not part of the archive: notes\.txt/)).toBeInTheDocument()
  })

  it('shows files that could not be read and problems with the index', () => {
    render(
      <VerifyResult
        summary={{
          ...backup.verifyDamaged,
          unreadable: 1,
          orphans: ['a', 'b'],
          problems: [{ objectHash: 'ff', path: 'objects/ff/ff.eml', problem: 'unreadable', detail: 'a link', messagesAffected: 3 }],
          indexProblems: ['A row points nowhere.'],
        }}
      />,
    )
    expect(screen.getByRole('region', { name: 'Could not be read' })).toHaveTextContent('objects/ff/ff.eml: a link (3 archived messages affected)')
    expect(screen.getByText(/, 1 could not be read/)).toBeInTheDocument()
    expect(screen.getByRole('region', { name: 'Problems with the index' })).toHaveTextContent('A row points nowhere.')
  })
})
