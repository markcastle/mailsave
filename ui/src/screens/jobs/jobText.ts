import type { BackupReport, JobState, JobSummary, VerificationReport } from '../../api'
import { formatTime } from '../accounts/format'

/** Each job state in plain words (spec section 11). */
const STATES: Record<JobState, string> = {
  draft: 'Draft',
  planning: 'Planning',
  ready: 'Ready',
  queued: 'Waiting for its turn',
  running: 'Copying',
  verifying: 'Checking what was stored',
  completed: 'Completed',
  completed_with_warnings: 'Completed with warnings',
  failed: 'Failed',
  pausing: 'Pausing after the message it is copying',
  paused: 'Paused',
  cancelling: 'Stopping after the message it is copying',
  cancelled: 'Cancelled',
  interrupted: 'Interrupted: MailSave closed while it ran',
  needs_attention: 'Needs your attention',
}

/** A job state as people read it. */
export function stateText(state: JobState): string {
  return STATES[state]
}

/** True while a program is working on the job, or the job waits for its turn. */
export function isActive(state: JobState): boolean {
  return ['draft', 'planning', 'ready', 'queued', 'running', 'verifying', 'pausing', 'cancelling'].includes(state)
}

/** True when the job can be paused now: it is copying. */
export function canPause(state: JobState): boolean {
  return state === 'running'
}

/** True when the job can be cancelled now. */
export function canCancel(state: JobState): boolean {
  return ['planning', 'queued', 'running', 'pausing', 'paused', 'interrupted', 'needs_attention'].includes(state)
}

/** The tone a state is shown in. Words carry the meaning; colour repeats it. */
export function stateTone(state: JobState): 'plain' | 'good' | 'warning' | 'danger' {
  switch (state) {
    case 'completed':
      return 'good'
    case 'completed_with_warnings':
    case 'paused':
    case 'interrupted':
    case 'needs_attention':
    case 'cancelled':
      return 'warning'
    case 'failed':
      return 'danger'
    default:
      return 'plain'
  }
}

/** What the "waiting" part of a state event means. */
export function waitingText(ahead: number): string {
  return ahead === 0
    ? 'Waiting: another job is running. This one starts when it finishes.'
    : `Waiting: ${ahead} ${ahead === 1 ? 'job is' : 'jobs are'} ahead of this one in the queue.`
}

/** When a job started or was created, in one line. */
export function whenText(job: JobSummary): string {
  if (job.finishedAt) return `Ended ${formatTime(job.finishedAt)}`
  if (job.startedAt) return `Started ${formatTime(job.startedAt)}`
  return `Created ${formatTime(job.createdAt)}`
}

/** The archive's folder name from its full path, for short labels. */
export function archiveName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] ?? path
}

/**
 * Where a job's mail is kept, for short labels: the archive's folder name,
 * or, for the jobs of a direct migration, its temporary store, whose own
 * name is two account IDs.
 */
export function storeName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean)
  const name = parts[parts.length - 1] ?? path
  return parts[parts.length - 2] === 'spool' && name.includes('-to-') ? "MailSave's temporary store (direct migration)" : name
}

/** True for a restore job; every other job is a backup. */
export function isRestore(job: JobSummary): boolean {
  return job.kind === 'restore'
}

/** "Backup of Ada" or "Restore into Ada". */
export function jobTitle(job: JobSummary): string {
  return isRestore(job) ? `Restore into ${job.accountName}` : `Backup of ${job.accountName}`
}

/** "Ada into Ada.mailarc" for a backup; "Ada.mailarc into Ada" for a restore. */
export function jobRoute(job: JobSummary): string {
  return isRestore(job)
    ? `${storeName(job.archivePath)} into ${job.accountName}`
    : `${job.accountName} into ${storeName(job.archivePath)}`
}

/** The verification levels as the specification names them (9.4). */
const LEVELS: Record<string, string> = {
  exact: 'exact (V4): every byte read back and its SHA-256 matched',
}

/** A verification level identifier in words; the identifier itself if it is new. */
export function levelText(level: string): string {
  return LEVELS[level] ?? level
}

/**
 * What a run's own verification reached, never more (UI-4, VF-5). A run
 * that stopped before checking says that nothing was checked.
 */
export function verificationText(verification: VerificationReport | null): string {
  if (!verification) {
    return 'Not checked: the job stopped before it could read back what it stored. Nothing is claimed as verified.'
  }
  const scope = verification.scope === 'this_run' ? 'the messages this run stored' : verification.scope
  const counted = `${verification.messagesIntact} of ${verification.messagesChecked}`
  if (verification.problems.length > 0) {
    return `Checked ${scope}: ${counted} intact. ${verification.problems.length} did not match. Level for the intact ones: ${levelText(verification.level)}.`
  }
  return `Verified ${scope}: ${counted}, level ${levelText(verification.level)}.`
}

/** The report's outcome in words. */
export function outcomeText(report: BackupReport): string {
  switch (report.outcome) {
    case 'completed':
      return 'The backup completed.'
    case 'completed_with_warnings':
      return 'The backup completed with warnings. Read them below.'
    case 'paused':
      return 'The backup is paused. Everything stored so far is kept; resume it to fetch the rest.'
    case 'cancelled':
      return 'The backup was cancelled. What it copied stays in the archive.'
    case 'interrupted':
      return 'MailSave ended while this backup ran. Everything the archive recorded is kept.'
    case 'needs_attention':
      return 'The backup stopped for something only you can settle.'
    case 'failed':
      return 'The backup failed.'
    default:
      return `The backup ended: ${report.outcome}.`
  }
}
