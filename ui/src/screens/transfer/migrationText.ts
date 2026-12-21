import type { MigrationOutcome, MigrationStep } from '../../api'
import { formatBytes, messages } from '../accounts/format'
import { stateText } from '../jobs/jobText'

/** The part of a migration that is in hand, in one sentence. */
export function stepText(step: MigrationStep): string {
  switch (step.step) {
    case 'backingUp':
      return 'Step 1 of 2: backing up the source into the archive.'
    case 'restoring':
      return 'Step 2 of 2: restoring the archive into the destination.'
    case 'deliveringLeftover':
      return 'Delivering what an earlier run fetched and had not delivered yet.'
    case 'fetching':
      return `Round ${step.round}: fetching up to ${formatBytes(step.budgetBytes)} from the source.`
    case 'delivering':
      return `Round ${step.round}: delivering to the destination.`
    case 'removed':
      return step.keptMessages > 0
        ? `Removed ${messages(step.messages)} from this computer after safe delivery; ${messages(step.keptMessages)} kept until they are delivered.`
        : `Removed ${messages(step.messages)} from this computer after safe delivery.`
  }
}

/** How a migration ended, as a heading. */
export function endTitle(outcome: MigrationOutcome): string {
  switch (outcome.end) {
    case 'completed':
      return 'The migration completed.'
    case 'completed_with_warnings':
      return 'The migration completed with warnings. Read the reports below.'
    case 'stopped_at_source':
      return 'The migration stopped while reading the source.'
    case 'stopped_at_destination':
      return 'The migration stopped while writing to the destination.'
    case 'no_room':
      return 'The migration stopped: too little free disk space.'
  }
}

/** What a stopped migration is waiting for, and that running it again is safe. */
export function endDetail(outcome: MigrationOutcome): string[] {
  const lines: string[] = []
  const job = outcome.end === 'stopped_at_source' ? outcome.backupJob : outcome.restoreJob
  if (outcome.end === 'stopped_at_source' || outcome.end === 'stopped_at_destination') {
    if (job) lines.push(`The job is: ${stateText(job.state).toLowerCase()}.`)
    if (outcome.reason) lines.push(outcome.reason)
    lines.push('Run the migration again to continue. Nothing is fetched or added twice.')
  }
  if (outcome.end === 'no_room' && outcome.direct) {
    const { freeBytes, neededBytes } = outcome.direct
    if (freeBytes !== null && neededBytes !== null) {
      lines.push(
        `The disk that holds MailSave's data has ${formatBytes(freeBytes)} free, and a round needs at least ${formatBytes(neededBytes)}.`,
      )
    }
    lines.push('Free some space and run the migration again.')
  }
  return lines
}

/** The figures of a direct migration, one sentence each. */
export function directLines(outcome: MigrationOutcome): string[] {
  const direct = outcome.direct
  if (!direct) return []
  const lines = [
    `${messages(direct.fetchedMessages)} fetched (${formatBytes(direct.fetchedBytes)}) in ${direct.rounds} ${direct.rounds === 1 ? 'round' : 'rounds'}.`,
    `${messages(direct.delivered.added)} added to the destination; ${messages(direct.delivered.alreadyRestored + direct.delivered.matchedExisting)} were already there.`,
  ]
  if (direct.delivered.failed + direct.delivered.unresolved > 0) {
    lines.push(
      `${messages(direct.delivered.failed)} could not be added and ${messages(direct.delivered.unresolved)} are uncertain. The restore's report lists them.`,
    )
  }
  lines.push(
    direct.keptMessages > 0
      ? `${messages(direct.keptMessages)} (${formatBytes(direct.keptBytes)}) are still on this computer because they are not safely delivered. The next run delivers them first.`
      : 'Nothing is left on this computer. No archive was kept, so this was not a backup.',
  )
  return lines
}
