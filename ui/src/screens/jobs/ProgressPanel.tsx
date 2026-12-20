import type { BackupProgress } from '../../api'
import { formatBytes, messages } from '../accounts/format'

/** "about 2 minutes", "about 45 seconds". Only ever shown when the engine gave a figure. */
function duration(seconds: number): string {
  if (seconds < 90) return `about ${seconds} ${seconds === 1 ? 'second' : 'seconds'}`
  const minutes = Math.round(seconds / 60)
  if (minutes < 90) return `about ${minutes} minutes`
  return `about ${Math.round(minutes / 60)} hours`
}

/** What the run is doing, in one sentence. */
export function phaseText(progress: BackupProgress): string {
  switch (progress.phase) {
    case 'connecting':
      return 'Connecting to the server.'
    case 'copying':
      return progress.currentFolder
        ? `Copying folder ${Math.min(progress.foldersDone + 1, progress.foldersTotal)} of ${progress.foldersTotal}: ${progress.currentFolder}.`
        : `Copying. ${progress.foldersDone} of ${progress.foldersTotal} folders done.`
    case 'verifying':
      return 'Reading back every message this run stored, to check it.'
    case 'finished':
      return `Finished: ${progress.foldersDone} of ${progress.foldersTotal} folders handled.`
    default:
      return progress.phase
  }
}

/**
 * A backup's progress with real counts (UI-1). Each count is shown on its
 * own (UI-2); totals that come from the plan are labelled as estimates; the
 * rate and time left appear only once the engine says they mean something
 * (UI-3). The numbers update a few times a second, so they are not in a
 * live region: the screen announces state changes instead.
 */
export function ProgressPanel({ progress }: { progress: BackupProgress }) {
  const counts = progress.messages
  const handled = counts.stored + counts.alreadyPresent + counts.rebound + counts.failed + counts.vanished
  const expected = handled + progress.messagesPending
  const rows: [string, string][] = [
    ['Found on the server', String(counts.discovered)],
    ['Copied into the archive', `${counts.stored} (${formatBytes(progress.bytesStored)})`],
    ['Already in the archive', String(counts.alreadyPresent + counts.rebound)],
    ['Flags brought up to date', String(counts.flagsUpdated)],
    ['Gone from the server before they were copied', String(counts.vanished)],
    ['Could not be copied', String(counts.failed)],
    ['Left for the next run', String(counts.skipped)],
    [progress.totalsAreEstimates ? 'Still to do (estimate)' : 'Still to do', messages(progress.messagesPending)],
  ]
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-fg">{phaseText(progress)}</p>
      <progress
        aria-label="Messages handled"
        className="h-2 w-full accent-accent"
        max={Math.max(expected, 1)}
        value={progress.phase === 'finished' ? Math.max(expected, 1) : handled}
      />
      <dl className="grid grid-cols-[1fr_max-content] gap-x-6 gap-y-1 text-sm">
        {rows.map(([label, value]) => (
          <div key={label} className="contents">
            <dt className="text-muted-fg">{label}</dt>
            <dd className={`text-right text-fg ${label === 'Could not be copied' && counts.failed > 0 ? 'font-semibold text-danger' : ''}`}>
              {value}
            </dd>
          </div>
        ))}
      </dl>
      <p className="text-sm text-muted-fg">
        {progress.totalsAreEstimates &&
          `About ${formatBytes(progress.bytesExpected)} expected in all, from the sizes the server announced. `}
        {progress.bytesPerSecond !== null && `${formatBytes(progress.bytesPerSecond)} a second. `}
        {progress.secondsRemaining !== null && `${duration(progress.secondsRemaining)} left. `}
      </p>
    </div>
  )
}
