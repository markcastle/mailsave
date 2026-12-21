import { useEffect, useState } from 'react'
import { describeError, toMailSaveError, useApi, type ArchiveSummary, type KnownArchive, type MailSaveError } from '../../api'
import { Button } from '../../components/Button'
import { EmptyState } from '../../components/EmptyState'
import { Notice } from '../../components/Notice'
import { PageHeader } from '../../components/PageHeader'
import { formatBytes, formatTime, messages } from '../accounts/format'
import { archiveName } from '../jobs/jobText'
import { VerifyPanel } from './VerifyPanel'

type Loaded = { state: 'loading' } | { state: 'ready'; archives: KnownArchive[] } | { state: 'failed'; error: MailSaveError }

function ArchiveDetails({ summary }: { summary: ArchiveSummary }) {
  return (
    <>
      <p className="mt-1 text-sm text-fg">
        {messages(summary.storedMessages)}, {formatBytes(summary.storedBytes)}.{' '}
        {summary.complete
          ? 'Complete: the last backup of each account read every folder in full.'
          : 'Incomplete: the last backup did not read every folder in full. Everything in it is real and can be restored.'}
      </p>
      <ul className="mt-2 flex flex-col gap-1 text-sm">
        {summary.accounts.map((account) => (
          <li key={account.id}>
            <span className="font-medium text-fg">{account.label}</span>{' '}
            <span className="text-muted-fg">
              ({account.username} at {account.server}): {account.folders.length}{' '}
              {account.folders.length === 1 ? 'folder' : 'folders'},{' '}
              {account.lastRun
                ? `last backup ${formatTime(account.lastRun.startedAt)}, ${account.runs} ${account.runs === 1 ? 'run' : 'runs'}`
                : 'never backed up'}
              {!account.complete && ', incomplete'}
            </span>
          </li>
        ))}
      </ul>
    </>
  )
}

interface ArchiveCardProps {
  path: string
  summary: ArchiveSummary | null
  problem: string | null
  onRestore(path: string): void
}

function ArchiveCard({ path, summary, problem, onRestore }: ArchiveCardProps) {
  const name = archiveName(path)
  return (
    <article aria-labelledby={`archive-${path}`} className="rounded-lg border border-line bg-surface px-5 py-4">
      <h2 id={`archive-${path}`} className="text-base font-semibold text-fg">
        {name}
      </h2>
      <p className="break-all text-sm text-muted-fg">{path}</p>
      {summary && <ArchiveDetails summary={summary} />}
      {problem && (
        <Notice tone="danger">
          <p>This archive cannot be opened: {problem}</p>
        </Notice>
      )}
      {summary && (
        <div className="mt-4 flex flex-col gap-4">
          <div>
            <Button aria-label={`Restore from ${name}`} onClick={() => onRestore(path)}>
              Restore from this archive
            </Button>
          </div>
          <VerifyPanel path={path} label={name} />
        </div>
      )}
    </article>
  )
}

/**
 * Archives: the ones this computer's backups wrote to, each with what it
 * holds, whether it is complete, Verify and Restore. An archive made
 * elsewhere is opened with the system's folder picker. There is no message
 * viewer.
 */
export function ArchivesScreen({ onRestore }: { onRestore(path: string): void }) {
  const api = useApi()
  const [loaded, setLoaded] = useState<Loaded>({ state: 'loading' })
  const [opened, setOpened] = useState<ArchiveSummary[]>([])
  const [openError, setOpenError] = useState<string | null>(null)

  useEffect(() => {
    let live = true
    api.listArchives().then(
      (archives) => live && setLoaded({ state: 'ready', archives }),
      (reason: unknown) => live && setLoaded({ state: 'failed', error: toMailSaveError(reason) }),
    )
    return () => {
      live = false
    }
  }, [api])

  const open = async () => {
    setOpenError(null)
    try {
      const path = await api.chooseFolder('existing_archive')
      if (path === null) return
      const summary = await api.inspectArchive(path)
      setOpened((before) => [summary, ...before.filter((item) => item.path !== summary.path)])
    } catch (reason) {
      setOpenError(describeError(toMailSaveError(reason)))
    }
  }

  const known = loaded.state === 'ready' ? loaded.archives : []
  const extra = opened.filter((summary) => !known.some((archive) => archive.path === summary.path))
  return (
    <>
      <PageHeader title="Archives" summary="Folders on your disk where MailSave keeps copies of your mail." />
      <div className="flex flex-col gap-4">
        <div>
          <Button onClick={() => void open()}>Open an archive</Button>
        </div>
        {openError && (
          <Notice tone="danger" role="alert">
            <p>{openError}</p>
          </Notice>
        )}
        {loaded.state === 'loading' && <p className="text-sm text-muted-fg">Loading the archives.</p>}
        {loaded.state === 'failed' && (
          <Notice tone="danger" role="alert" title="The archives could not be loaded">
            <p>{describeError(loaded.error)}</p>
          </Notice>
        )}
        {loaded.state === 'ready' && known.length === 0 && extra.length === 0 && (
          <EmptyState title="No archives yet">
            <p>An archive is made by the first backup of an account. Start one from the Accounts screen.</p>
            <p>An archive made on another computer can be opened with Open an archive.</p>
          </EmptyState>
        )}
        {(known.length > 0 || extra.length > 0) && (
          <ul aria-label="Archives" className="flex flex-col gap-4">
            {extra.map((summary) => (
              <li key={summary.path}>
                <ArchiveCard path={summary.path} summary={summary} problem={null} onRestore={onRestore} />
              </li>
            ))}
            {known.map((archive) => (
              <li key={archive.path}>
                <ArchiveCard path={archive.path} summary={archive.summary} problem={archive.problem} onRestore={onRestore} />
              </li>
            ))}
          </ul>
        )}
      </div>
    </>
  )
}
