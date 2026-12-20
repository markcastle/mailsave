import { useEffect, useId, useRef, useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type AccountSummary,
  type ArchiveChoice,
  type JobSummary,
  type PlanOutcome,
} from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { JobMonitor } from '../jobs/JobMonitor'
import { ArchiveFields, archiveMissing } from './ArchiveFields'
import { FolderFields } from './FolderFields'
import { PlanReview } from './PlanReview'

type Step =
  | { kind: 'choose' }
  | { kind: 'planning' }
  | { kind: 'review'; outcome: Extract<PlanOutcome, { outcome: 'planned' }> }
  | { kind: 'starting'; outcome: Extract<PlanOutcome, { outcome: 'planned' }> }
  | { kind: 'running'; job: JobSummary }

/**
 * A backup of one account: choose the archive and the folders, read the
 * plan (the dry run, nothing written), confirm, then follow it live to its
 * report. Back keeps every choice. Once started, the job carries on if the
 * person leaves this screen; the Jobs screen shows it.
 */
export function BackupFlow({ account }: { account: AccountSummary }) {
  const api = useApi()
  const id = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  const [archive, setArchive] = useState<ArchiveChoice>({ kind: 'new', parent: '', name: account.displayName })
  const [folders, setFolders] = useState<string[] | null>(null)
  const [step, setStepState] = useState<Step>({ kind: 'choose' })
  const [missing, setMissing] = useState<string | undefined>(undefined)
  const [failure, setFailure] = useState<Extract<PlanOutcome, { outcome: 'failed' }> | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    heading.current?.focus()
  }, [])

  // Each step announces itself: focus goes to the heading, whose text names
  // the step. Planning and starting keep focus where it is.
  const setStep = (next: Step) => {
    setStepState(next)
    if (next.kind !== 'planning' && next.kind !== 'starting') heading.current?.focus()
  }

  const makePlan = async () => {
    const why = archiveMissing(archive) ?? (folders !== null && folders.length === 0 ? 'Tick at least one folder.' : undefined)
    setMissing(why)
    setFailure(null)
    setError(null)
    if (why) return
    setStep({ kind: 'planning' })
    try {
      const outcome = await api.planBackup({ accountId: account.id, archive, folders })
      if (outcome.outcome === 'planned') {
        setStep({ kind: 'review', outcome })
      } else {
        setFailure(outcome)
        setStep({ kind: 'choose' })
      }
    } catch (reason) {
      setError(describeError(toMailSaveError(reason)))
      setStep({ kind: 'choose' })
    }
  }

  const start = async (outcome: Extract<PlanOutcome, { outcome: 'planned' }>) => {
    setError(null)
    setStep({ kind: 'starting', outcome })
    try {
      setStep({ kind: 'running', job: await api.startBackup(outcome.plan.planId) })
    } catch (reason) {
      const problem = toMailSaveError(reason)
      setError(describeError(problem))
      // An old or used plan cannot start: make a new one from the same choices.
      setStep(problem.code === 'planExpired' ? { kind: 'choose' } : { kind: 'review', outcome })
    }
  }

  const title =
    step.kind === 'running'
      ? `Backing up ${account.displayName}`
      : step.kind === 'review' || step.kind === 'starting'
        ? `Check the plan for ${account.displayName}`
        : `Back up ${account.displayName}`

  return (
    <section aria-labelledby={`${id}-heading`} className="flex flex-col gap-5">
      <h2 id={`${id}-heading`} ref={heading} tabIndex={-1} className="text-lg font-semibold text-fg outline-none">
        {title}
      </h2>
      {error && (
        <Notice tone="danger" role="alert">
          <p>{error}</p>
        </Notice>
      )}
      {(step.kind === 'choose' || step.kind === 'planning') && (
        <form
          className="flex flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            if (step.kind === 'choose') void makePlan()
          }}
        >
          <p className="text-sm text-fg">
            MailSave copies the mail into an archive on your disk. It only reads from the server: nothing there is
            changed, moved or marked as read.
          </p>
          <ArchiveFields value={archive} onChange={setArchive} error={missing} />
          <FolderFields accountId={account.id} value={folders} onChange={setFolders} />
          {failure && (
            <Notice tone="danger" role="alert" title="The plan could not be made">
              <p>{failure.failure.message}</p>
              <p>
                <span className="font-medium">What you can do: </span>
                {failure.failure.remedy}
              </p>
              {failure.failure.needsYou && (
                <p>This needs you: the Accounts screen can test the connection and take a new password.</p>
              )}
            </Notice>
          )}
          <div role="status" className="text-sm text-fg">
            {step.kind === 'planning' && <p>Making the plan. Reading the folders; nothing is written.</p>}
          </div>
          <div>
            <Button type="submit" variant="primary" unavailable={step.kind === 'planning'}>
              Make a plan
            </Button>
          </div>
        </form>
      )}
      {(step.kind === 'review' || step.kind === 'starting') && (
        <>
          <PlanReview plan={step.outcome.plan} commands={step.outcome.commands} />
          <div className="flex flex-wrap gap-3">
            <Button variant="primary" unavailable={step.kind === 'starting'} onClick={() => void start(step.outcome)}>
              Start backup
            </Button>
            <Button unavailable={step.kind === 'starting'} onClick={() => setStep({ kind: 'choose' })}>
              Back
            </Button>
          </div>
        </>
      )}
      {step.kind === 'running' && <JobMonitor jobId={step.job.id} initial={step.job} />}
    </section>
  )
}
