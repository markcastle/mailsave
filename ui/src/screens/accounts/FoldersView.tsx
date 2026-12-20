import { useCallback, useEffect, useId, useRef, useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type AccountSummary,
  type FolderInventoryReport,
  type FolderListReport,
  type FolderReport,
  type FoldersOutcome,
  type InventoryProgress,
  type MailSaveError,
} from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { CommandsLine, FailureNotice, securityText } from './ConnectionTest'
import { formatBytes, messages, roleText } from './format'

type Listing =
  | { state: 'loading' }
  | { state: 'listed'; report: FolderListReport }
  | { state: 'failed'; outcome: Extract<FoldersOutcome, { outcome: 'failed' }> }
  | { state: 'error'; error: MailSaveError }

/** An ID for one inventory, so its progress events and its cancel can be told apart. */
function newOperationId(): string {
  return `count-${crypto.randomUUID()}`
}

function inventoryText(inventory: FolderInventoryReport): string {
  switch (inventory.state) {
    case 'scanned':
      return `${messages(inventory.messages)}, ${formatBytes(inventory.announcedBytes)}`
    case 'failed':
      return `Could not be counted: ${inventory.error ?? 'the server refused'}`
    case 'not_selectable':
      return 'Only holds other folders'
    case 'cancelled':
      return 'Not counted: stopped at your request'
    case 'not_reached':
      return 'Not counted: the connection ended earlier'
    default:
      return inventory.state
  }
}

function FolderTree({
  folders,
  counting,
}: {
  folders: FolderReport[]
  counting: number | null
}) {
  return (
    <ul aria-label="Folders" className="flex flex-col divide-y divide-line rounded-lg border border-line bg-surface text-sm">
      {folders.map((folder, index) => {
        const role = roleText(folder.role, folder.roleSource)
        return (
          <li
            key={folder.wireNameHex}
            className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 px-4 py-2"
            style={{ paddingLeft: `${1 + folder.depth * 1.5}rem` }}
          >
            <span className="text-fg">
              <span className="font-medium">{folder.displayName}</span>
              {role && <span className="text-muted-fg"> ({role})</span>}
              {!folder.selectable && !folder.inventory && (
                <span className="text-muted-fg"> (only holds other folders)</span>
              )}
            </span>
            <span className="text-muted-fg">
              {folder.inventory ? inventoryText(folder.inventory) : counting === index + 1 ? 'Counting' : ''}
            </span>
          </li>
        )
      })}
    </ul>
  )
}

/**
 * An account's folders with their roles, and "Count messages": the
 * inventory, read-only, with progress per folder, a way to stop it, the
 * totals, and the line that says only reading commands were sent.
 */
export function FoldersView({ account }: { account: AccountSummary }) {
  const api = useApi()
  const id = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  const [listing, setListing] = useState<Listing>({ state: 'loading' })
  const [operation, setOperation] = useState<string | null>(null)
  const [stopping, setStopping] = useState(false)
  const [progress, setProgress] = useState<InventoryProgress | null>(null)
  const [counted, setCounted] = useState<Map<number, FolderInventoryReport>>(new Map())

  const show = useCallback((outcome: FoldersOutcome) => {
    setListing(
      outcome.outcome === 'listed' ? { state: 'listed', report: outcome.report } : { state: 'failed', outcome },
    )
  }, [])

  useEffect(() => {
    heading.current?.focus()
    let live = true
    api.listFolders(account.id).then(
      (outcome) => live && show(outcome),
      (reason: unknown) => live && setListing({ state: 'error', error: toMailSaveError(reason) }),
    )
    return () => {
      live = false
    }
  }, [api, account.id, show])

  const count = async () => {
    const operationId = newOperationId()
    setOperation(operationId)
    setStopping(false)
    setProgress(null)
    setCounted(new Map())
    const unlisten = await api.onInventoryProgress((event) => {
      if (event.operationId !== operationId) return
      setProgress(event.progress)
      const inventory = event.progress.folder.inventory
      if (event.progress.stage === 'counted' && inventory) {
        setCounted((before) => new Map(before).set(event.progress.position, inventory))
      }
    })
    try {
      show(await api.listFolders(account.id, { inventory: true, operationId }))
    } catch (reason) {
      setListing({ state: 'error', error: toMailSaveError(reason) })
    } finally {
      unlisten()
      setOperation(null)
      setProgress(null)
    }
  }

  const stop = async () => {
    if (!operation) return
    setStopping(true)
    await api.cancelInventory(operation)
  }

  const report = listing.state === 'listed' ? listing.report : null
  // While counting, the folders as listed, with each counted one filled in.
  const folders = report
    ? report.folders.map((folder, index) => {
        const live = counted.get(index + 1)
        return operation && live ? { ...folder, inventory: live } : folder
      })
    : []
  const totals = report?.totals ?? null

  return (
    <section aria-labelledby={`${id}-heading`} className="flex flex-col gap-4">
      <h2 id={`${id}-heading`} ref={heading} tabIndex={-1} className="text-lg font-semibold text-fg outline-none">
        Folders: {account.displayName}
      </h2>
      <div role="status" className="text-sm text-fg">
        {listing.state === 'loading' && <p>Listing the folders. Only read-only commands are sent.</p>}
        {operation && (
          <p>
            {stopping
              ? 'Stopping after the folder being counted.'
              : progress
                ? `Counting folder ${progress.position} of ${progress.total}: ${progress.folder.displayName}`
                : 'Counting the messages in each folder.'}
          </p>
        )}
        {!operation && totals && (
          <p className="font-medium">
            {report?.cancelled
              ? `Stopped at your request after ${totals.foldersScanned} ${totals.foldersScanned === 1 ? 'folder' : 'folders'}: `
              : `${totals.foldersScanned} ${totals.foldersScanned === 1 ? 'folder' : 'folders'} counted: `}
            {messages(totals.messages)}, {formatBytes(totals.announcedBytes)}.
            {totals.foldersFailed > 0 && ` ${totals.foldersFailed} could not be counted.`}
            {totals.foldersNotScanned > 0 && !report?.cancelled && ` ${totals.foldersNotScanned} were not reached.`}
          </p>
        )}
      </div>
      {listing.state === 'error' && (
        <Notice tone="danger" role="alert" title="The folders could not be listed">
          <p>{describeError(listing.error)}</p>
        </Notice>
      )}
      {listing.state === 'failed' && <FailureNotice failure={listing.outcome.failure} />}
      {report && (
        <>
          <FolderTree folders={folders} counting={operation ? (progress?.position ?? null) : null} />
          <div className="flex flex-wrap gap-3">
            {operation ? (
              <Button unavailable={stopping} onClick={() => void stop()}>
                Stop counting
              </Button>
            ) : (
              <Button variant="primary" onClick={() => void count()}>
                Count messages
              </Button>
            )}
          </div>
          {totals && !report.complete && !operation && (
            <Notice tone="warning">
              <p>Some folders are missing from these totals. Each folder above says why.</p>
            </Notice>
          )}
          <p className="text-sm text-fg">Security: {securityText(report.security)}</p>
          <CommandsLine commands={report.commands} />
          <p className="text-sm text-muted-fg">
            Counting opens each folder read-only and adds up the sizes the server announces. Nothing is downloaded
            and nothing is marked as read.
          </p>
        </>
      )}
    </section>
  )
}
