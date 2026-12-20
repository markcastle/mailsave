import { act, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import type { FoldersOutcome } from '../../api'
import { INVENTORY_PROGRESS } from '../../api'
import { engine } from '../../test/engineFixtures'
import { shellError } from '../../test/fakeTransport'
import { renderWithShell } from '../../test/render'
import { FoldersView } from './FoldersView'

const account = engine.accountList[0]!

/** A promise the test resolves when it chooses. */
function later<T>() {
  let resolve: (value: T) => void = () => {}
  const promise = new Promise<T>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

function folderItems() {
  return within(screen.getByRole('list', { name: 'Folders' })).getAllByRole('listitem')
}

describe('Folders', () => {
  it('shows the tree with roles, where each role came from, and parents that only group', async () => {
    renderWithShell(<FoldersView account={account} />, { list_folders: () => engine.foldersTree })
    expect(await screen.findByRole('list', { name: 'Folders' })).toBeInTheDocument()
    const items = folderItems()
    expect(items.map((item) => item.textContent)).toEqual([
      'INBOX',
      'Projects (only holds other folders)',
      'Projects/Alpha',
      'été (Sent)',
      'Deleted Items (Trash, guessed from the name)',
    ])
    expect(items[2]!.style.paddingLeft).toBe('2.5rem')
    expect(items[0]!.style.paddingLeft).toBe('1rem')
    expect(screen.getByText(/All of them only read; nothing was changed on the server\./)).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Folders: Old box' })).toHaveFocus()
  })

  it('counts with progress per folder, can be stopped, and says what was counted', async () => {
    const user = userEvent.setup()
    const counting = later<FoldersOutcome>()
    const shell = renderWithShell(<FoldersView account={account} />, {
      list_folders: (args) => (args?.inventory ? counting.promise : engine.foldersTree),
      cancel_inventory: () => true,
    })
    await user.click(await screen.findByRole('button', { name: 'Count messages' }))
    const call = shell.calls.find((entry) => entry.command === 'list_folders' && entry.args?.inventory)
    const operationId = call?.args?.operationId as string
    expect(operationId).toMatch(/^count-[0-9a-f-]+$/)
    expect(shell.listening(INVENTORY_PROGRESS)).toBe(1)

    const counted = engine.foldersCancelled.outcome === 'listed' ? engine.foldersCancelled.report.folders : []
    act(() => {
      shell.emit(INVENTORY_PROGRESS, { ...engine.progressCounting, operationId })
      // An event of another operation is not this one's.
      shell.emit(INVENTORY_PROGRESS, { ...engine.progressCounted, operationId: 'count-other' })
    })
    expect(screen.getByRole('status')).toHaveTextContent('Counting folder 1 of 1: INBOX')
    act(() => {
      shell.emit(INVENTORY_PROGRESS, {
        ...engine.progressCounted,
        operationId,
        progress: { ...engine.progressCounted.progress, total: 5, folder: counted[0] },
      })
    })
    expect(folderItems()[0]).toHaveTextContent('2 messages, 1.2 KB')

    await user.click(screen.getByRole('button', { name: 'Stop counting' }))
    expect(shell.calls.find((entry) => entry.command === 'cancel_inventory')?.args).toEqual({ operationId })
    expect(screen.getByRole('status')).toHaveTextContent('Stopping after the folder being counted.')

    await act(async () => counting.resolve(engine.foldersCancelled))
    expect(screen.getByRole('status')).toHaveTextContent('Stopped at your request after 1 folder: 2 messages, 1.2 KB.')
    expect(folderItems()[2]).toHaveTextContent('Not counted: stopped at your request')
    expect(screen.getByText('Some folders are missing from these totals. Each folder above says why.')).toBeInTheDocument()
    expect(shell.listening(INVENTORY_PROGRESS)).toBe(0)
    expect(screen.getByRole('button', { name: 'Count messages' })).toBeInTheDocument()
  })

  it('shows totals and the folders that could not be counted', async () => {
    const user = userEvent.setup()
    renderWithShell(<FoldersView account={account} />, {
      list_folders: (args) => (args?.inventory ? engine.foldersTreeCounted : engine.foldersTree),
    })
    await user.click(await screen.findByRole('button', { name: 'Count messages' }))
    expect(await screen.findByText(/3 folders counted: 3 messages, 1\.7 KB\. 1 could not be counted\./)).toBeInTheDocument()
    const items = folderItems()
    expect(items[2]).toHaveTextContent('Could not be counted: The folder "Projects/Alpha" could not be opened')
    expect(items[1]).toHaveTextContent('Only holds other folders')
    expect(items[3]).toHaveTextContent('0 messages, 0 bytes')
    expect(items[4]).toHaveTextContent('1 message, 512 bytes')
    expect(screen.getByText(/EXAMINE x4, UID FETCH x4/)).toBeInTheDocument()
  })

  it('counts a mailbox completely', async () => {
    const user = userEvent.setup()
    renderWithShell(<FoldersView account={account} />, {
      list_folders: (args) => (args?.inventory ? engine.foldersCounted : engine.foldersListed),
    })
    await user.click(await screen.findByRole('button', { name: 'Count messages' }))
    expect(await screen.findByText('1 folder counted: 0 messages, 0 bytes.')).toBeInTheDocument()
    expect(screen.queryByText(/Some folders are missing/)).not.toBeInTheDocument()
  })

  it('shows where and why the connection stopped', async () => {
    renderWithShell(<FoldersView account={account} />, { list_folders: () => engine.foldersFailed })
    expect(await screen.findByRole('alert')).toHaveTextContent('Stopped while connecting')
  })

  it('says when the shell could not list the folders', async () => {
    renderWithShell(<FoldersView account={account} />, {
      list_folders: () => Promise.reject(shellError('accountNotFound', 'No saved account has this ID.')),
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('No saved account has this ID.')
  })

  it('says when counting could not run', async () => {
    const user = userEvent.setup()
    renderWithShell(<FoldersView account={account} />, {
      list_folders: (args) =>
        args?.inventory ? Promise.reject(shellError('invalidRequest', 'An operation with this ID is already running.')) : engine.foldersListed,
    })
    await user.click(await screen.findByRole('button', { name: 'Count messages' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('An operation with this ID is already running.')
  })
})
