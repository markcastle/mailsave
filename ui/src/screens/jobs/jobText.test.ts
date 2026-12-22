import { describe, expect, it } from 'vitest'
import type { JobState } from '../../api'
import { backup } from '../../test/backupFixtures'
import { transfer } from '../../test/transferFixtures'
import {
  archiveName,
  canCancel,
  canPause,
  isActive,
  isRestore,
  jobRoute,
  jobTitle,
  levelText,
  outcomeText,
  stateText,
  stateTone,
  storeName,
  verificationText,
  waitingText,
  whenText,
} from './jobText'

const ALL: JobState[] = [
  'draft',
  'planning',
  'ready',
  'queued',
  'running',
  'verifying',
  'completed',
  'completed_with_warnings',
  'failed',
  'pausing',
  'paused',
  'cancelling',
  'cancelled',
  'interrupted',
  'needs_attention',
]

describe('job words', () => {
  it('names every state in plain words and gives each a tone', () => {
    const words = ALL.map(stateText)
    expect(new Set(words).size).toBe(ALL.length)
    expect(stateText('queued')).toBe('Waiting for its turn')
    expect(stateText('interrupted')).toContain('MailSave closed while it ran')
    expect(ALL.map(stateTone)).toContain('good')
    expect(stateTone('failed')).toBe('danger')
    expect(stateTone('paused')).toBe('warning')
    expect(stateTone('running')).toBe('plain')
  })

  it('says which actions fit which state', () => {
    expect(ALL.filter(isActive)).toEqual(['draft', 'planning', 'ready', 'queued', 'running', 'verifying', 'pausing', 'cancelling'])
    expect(ALL.filter(canPause)).toEqual(['running'])
    expect(canCancel('paused') && canCancel('queued') && canCancel('interrupted')).toBe(true)
    expect(canCancel('completed') || canCancel('verifying') || canCancel('cancelled')).toBe(false)
  })

  it('names a job by its kind and says which way the mail goes', () => {
    const restore = transfer.restoreJobStarted
    const backedUp = transfer.migrationViaArchive.backupJob!
    expect(isRestore(restore) && !isRestore(backedUp)).toBe(true)
    expect(jobTitle(restore)).toBe('Restore into Ada at work')
    expect(jobTitle(backedUp)).toBe('Backup of Linus at home')
    expect(jobRoute(restore)).toBe('Ada.mailarc into Ada at work')
    expect(jobRoute(backedUp)).toBe('Linus at home into Linus.mailarc')
    // The jobs of a direct migration: not two account IDs for a name.
    const direct = transfer.migrationDirect
    expect(jobRoute(direct.backupJob!)).toBe("Linus at home into MailSave's temporary store (direct migration)")
    expect(jobRoute(direct.restoreJob!)).toBe("MailSave's temporary store (direct migration) into Linus at the club")
    expect(storeName('C:\\Users\\ada\\MailSave\\spool\\a-to-b.mailarc')).toBe("MailSave's temporary store (direct migration)")
    expect(storeName('/home/ada/spool/Mine.mailarc')).toBe('Mine.mailarc')
  })

  it('says honestly what waiting means', () => {
    expect(waitingText(0)).toBe('Waiting: another job is running. This one starts when it finishes.')
    expect(waitingText(1)).toBe('Waiting: 1 job is ahead of this one in the queue.')
    expect(waitingText(3)).toBe('Waiting: 3 jobs are ahead of this one in the queue.')
  })

  it('dates a job by its latest moment and names an archive by its folder', () => {
    const job = backup.jobStarted
    expect(whenText(job)).toBe('Created 2026-12-19 10:00 UTC')
    expect(whenText({ ...job, startedAt: '2026-12-19T11:00:00Z' })).toBe('Started 2026-12-19 11:00 UTC')
    expect(whenText(backup.eventFinished.job)).toBe('Ended 2026-12-19 10:00 UTC')
    expect(archiveName('/home/ada/Mail/Ada.mailarc')).toBe('Ada.mailarc')
    expect(archiveName('C:\\Mail\\Ada.mailarc\\')).toBe('Ada.mailarc')
    expect(archiveName('')).toBe('')
  })

  it('never claims a verification that did not happen (UI-4)', () => {
    expect(verificationText(null)).toContain('Nothing is claimed as verified')
    const done = backup.reportCompleted.verification
    expect(verificationText(done)).toBe(
      'Verified the messages this run stored: 4 of 4, level exact (V4): every byte read back and its SHA-256 matched.',
    )
    const bad = { ...done!, messagesIntact: 3, problems: [{ folder: 'INBOX', objectHash: 'ab', problem: 'corrupt' }] }
    expect(verificationText(bad)).toContain('3 of 4 intact. 1 did not match.')
    expect(verificationText({ ...done!, scope: 'whole_archive' })).toContain('Verified whole_archive')
    expect(levelText('equivalent')).toBe('equivalent')
  })

  it('words every outcome of a report', () => {
    const report = backup.reportCompleted
    const outcomes = ['completed', 'completed_with_warnings', 'paused', 'cancelled', 'interrupted', 'needs_attention', 'failed', 'odd']
    const words = outcomes.map((outcome) => outcomeText({ ...report, outcome }))
    expect(new Set(words).size).toBe(outcomes.length)
    expect(words.at(-1)).toBe('The backup ended: odd.')
    expect(outcomeText(backup.reportPaused)).toContain('Everything stored so far is kept')
  })
})
