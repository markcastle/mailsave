import type { JobState } from '../../api'
import { stateText, stateTone } from './jobText'

const look = {
  plain: 'border-line bg-surface-raised text-fg',
  good: 'border-line bg-surface-raised text-success-fg',
  warning: 'border-warning-line bg-warning-bg text-warning-fg',
  danger: 'border-danger-line bg-danger-bg text-danger-fg',
}

/** A job's state as a badge. The words carry the meaning; the colour only repeats it. */
export function StateBadge({ state }: { state: JobState }) {
  return (
    <span className={`inline-flex rounded-full border px-2.5 py-0.5 text-xs font-semibold ${look[stateTone(state)]}`}>
      {stateText(state)}
    </span>
  )
}
