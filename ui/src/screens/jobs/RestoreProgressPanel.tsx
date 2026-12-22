import type { RestoreProgress } from '../../api'
import { formatBytes } from '../accounts/format'

/** What the restore is doing, in one sentence. */
export function restorePhaseText(progress: RestoreProgress): string {
  switch (progress.phase) {
    case 'connecting':
      return 'Connecting to the destination.'
    case 'copying':
      return progress.currentFolder
        ? `Restoring folder ${Math.min(progress.foldersDone + 1, progress.foldersTotal)} of ${progress.foldersTotal}: ${progress.currentFolder}.`
        : `Restoring. ${progress.foldersDone} of ${progress.foldersTotal} folders done.`
    case 'finishing':
      return `Finishing: ${progress.foldersDone} of ${progress.foldersTotal} folders handled.`
    default:
      return progress.phase
  }
}

/** Messages the run has dealt with, one way or another. */
function handled(progress: RestoreProgress): number {
  const counts = progress.counts
  return (
    counts.added +
    counts.alreadyRestored +
    counts.matchedExisting +
    counts.skippedDeleted +
    counts.skippedNotPresent +
    counts.failed +
    counts.unresolved
  )
}

/**
 * A restore's progress with real counts (UI-1), each on its own (UI-2).
 * "Checked" counts only messages that were fetched back and compared; a
 * message the server merely accepted is counted apart and never shown as
 * verified (UI-4). The totals come from the plan and are labelled as
 * estimates. The rate appears once it can be measured (UI-3).
 */
export function RestoreProgressPanel({ progress }: { progress: RestoreProgress }) {
  const counts = progress.counts
  const done = handled(progress)
  const expected = Math.max(progress.messagesExpected, done, 1)
  const rows: [string, string][] = [
    ['Added to the destination', `${counts.added} (${formatBytes(counts.bytesAdded)})`],
    ['Already restored earlier', String(counts.alreadyRestored)],
    ['Found there already, not added again', String(counts.matchedExisting)],
    ['Checked: the same bytes', String(counts.verifiedExact)],
    ['Checked: the same message', String(counts.verifiedEquivalent + counts.verifiedMetadata)],
    ['Accepted by the server, not checked', String(counts.acknowledgedOnly)],
    ['Marks brought up to date', String(counts.flagsUpdated)],
    ['Left out by your choices', String(counts.skippedDeleted + counts.skippedNotPresent)],
    ['Could not be added', String(counts.failed)],
    ['Uncertain: need a look', String(counts.unresolved)],
    ['In scope (estimate)', String(progress.messagesExpected)],
  ]
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-fg">{restorePhaseText(progress)}</p>
      <progress aria-label="Messages handled" className="h-2 w-full accent-accent" max={expected} value={Math.min(done, expected)} />
      <dl className="grid grid-cols-[1fr_max-content] gap-x-6 gap-y-1 text-sm">
        {rows.map(([label, value]) => {
          const bad = (label === 'Could not be added' && counts.failed > 0) || (label === 'Uncertain: need a look' && counts.unresolved > 0)
          return (
            <div key={label} className="contents">
              <dt className="text-muted-fg">{label}</dt>
              <dd className={`text-right text-fg ${bad ? 'font-semibold text-danger' : ''}`}>{value}</dd>
            </div>
          )
        })}
      </dl>
      <p className="text-sm text-muted-fg">
        About {formatBytes(progress.bytesExpected)} in scope, from the archive.{' '}
        {progress.bytesPerSecond !== null && `${formatBytes(progress.bytesPerSecond)} a second. `}
      </p>
    </div>
  )
}
