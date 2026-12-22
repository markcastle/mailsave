import { useEffect, useId, useRef, useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type AccountSummary,
  type ArchiveChoice,
  type MappingForm,
  type MigrationForm,
  type MigrationOutcome,
  type MigrationPlanOutcome,
  type MigrationStep,
} from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { formatBytes } from '../accounts/format'
import { ArchiveFields, archiveMissing } from '../backup/ArchiveFields'
import { FolderFields } from '../backup/FolderFields'
import { PlanReview } from '../backup/PlanReview'
import { JobMonitor } from '../jobs/JobMonitor'
import { DEFAULT_MAPPING, MappingFields, mappingMissing } from './MappingFields'
import { RestorePlanReview } from './RestorePlanReview'
import { directLines, endDetail, endTitle, stepText } from './migrationText'

type Planned = Extract<MigrationPlanOutcome, { outcome: 'planned' }>

type Step =
  | { kind: 'choose' }
  | { kind: 'planning' }
  | { kind: 'review'; outcome: Planned; form: MigrationForm }
  | { kind: 'running'; form: MigrationForm; operationId: string }
  | { kind: 'ended'; outcome: MigrationOutcome }

let operations = 0

/** A new ID for a migration this window runs: letters, digits and hyphens. */
function nextOperationId(): string {
  operations += 1
  return `migration-${Date.now().toString(36)}-${operations}`
}

function accountLabel(account: AccountSummary): string {
  return `${account.displayName} (${account.username} at ${account.host})`
}

/**
 * A migration (spec 4.4): choose the two accounts, how the mail travels
 * (through an archive that is kept, or directly with no archive), the
 * folders and where they go; read the plan; confirm; then follow it part
 * by part. Each part is an ordinary job, so it is paused, cancelled and
 * reported like any job. Running a migration again continues it and, later,
 * copies new mail and brings flags up to date. MailSave changes no DNS or
 * MX record and promises no zero downtime (MG-1).
 */
export function MigrationFlow({ accounts }: { accounts: AccountSummary[] }) {
  const api = useApi()
  const id = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  const [source, setSource] = useState(accounts[0]?.id ?? '')
  const [destination, setDestination] = useState(accounts[1]?.id ?? '')
  const [direct, setDirect] = useState(false)
  const [startOver, setStartOver] = useState(false)
  const [archive, setArchive] = useState<ArchiveChoice>({ kind: 'new', parent: '', name: accounts[0]?.displayName ?? '' })
  const [folders, setFolders] = useState<string[] | null>(null)
  // A migration brings flags up to date on its reruns (FS-1).
  const [mapping, setMapping] = useState<MappingForm>({ ...DEFAULT_MAPPING, syncFlags: true })
  const [step, setStepState] = useState<Step>({ kind: 'choose' })
  const [missing, setMissing] = useState<string | undefined>(undefined)
  const [failure, setFailure] = useState<Extract<MigrationPlanOutcome, { outcome: 'failed' }> | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [current, setCurrent] = useState<MigrationStep | null>(null)
  const [jobId, setJobId] = useState<string | null>(null)
  const live = useRef(true)

  useEffect(() => {
    live.current = true
    heading.current?.focus()
    return () => {
      live.current = false
    }
  }, [])

  const setStep = (next: Step) => {
    setStepState(next)
    if (next.kind !== 'planning') heading.current?.focus()
  }

  const operationId = step.kind === 'running' ? step.operationId : null
  useEffect(() => {
    if (operationId === null) return
    let listening = true
    let stop: (() => void) | undefined
    let latest = 0
    void api
      .onMigrationStep((event) => {
        if (event.operationId !== operationId || event.revision < latest) return
        latest = event.revision
        setCurrent(event.step)
        if (event.jobId !== null) setJobId(event.jobId)
      })
      .then((unlisten) => {
        if (listening) stop = unlisten
        else unlisten()
      })
    return () => {
      listening = false
      stop?.()
    }
  }, [api, operationId])

  const form = (): MigrationForm => ({
    sourceAccountId: source,
    destinationAccountId: destination,
    route: direct ? { mode: 'direct', startOver } : { mode: 'viaArchive', archive },
    folders,
    mapping,
  })

  const makePlan = async () => {
    const why = !source || !destination
      ? 'Choose the account to copy from and the account to copy into.'
      : source === destination
        ? 'Choose two different accounts.'
        : (direct ? undefined : archiveMissing(archive)) ??
          (folders !== null && folders.length === 0 ? 'Tick at least one folder.' : mappingMissing(mapping))
    setMissing(why)
    setFailure(null)
    setError(null)
    if (why) return
    const asked = form()
    setStep({ kind: 'planning' })
    try {
      const outcome = await api.planMigration(asked)
      if (outcome.outcome === 'planned') {
        setStep({ kind: 'review', outcome, form: asked })
      } else {
        setFailure(outcome)
        setStep({ kind: 'choose' })
      }
    } catch (reason) {
      setError(describeError(toMailSaveError(reason)))
      setStep({ kind: 'choose' })
    }
  }

  const start = (asked: MigrationForm) => {
    const operation = nextOperationId()
    setError(null)
    setCurrent(null)
    setJobId(null)
    setStep({ kind: 'running', form: asked, operationId: operation })
    api.runMigration(asked, operation).then(
      (outcome) => {
        if (!live.current) return
        // The next pass adds to the archive this one made.
        if (outcome.archivePath !== null) setArchive({ kind: 'existing', path: outcome.archivePath })
        setStartOver(false)
        setJobId(outcome.restoreJob?.id ?? outcome.backupJob?.id ?? null)
        setStep({ kind: 'ended', outcome })
      },
      (reason: unknown) => {
        if (!live.current) return
        setError(describeError(toMailSaveError(reason)))
        setStep({ kind: 'choose' })
      },
    )
  }

  const sourceAccount = accounts.find((item) => item.id === source)
  const destinationAccount = accounts.find((item) => item.id === destination)
  const names = `${sourceAccount?.displayName ?? 'the source'} into ${destinationAccount?.displayName ?? 'the destination'}`
  const title =
    step.kind === 'running'
      ? `Migrating ${names}`
      : step.kind === 'ended'
        ? endTitle(step.outcome)
        : step.kind === 'review'
          ? 'Check the migration plan'
          : 'Migrate a mailbox'
  const conflicts = step.kind === 'review' ? (step.outcome.destination?.conflicts.length ?? 0) : 0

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
            MailSave copies the mail of one account into another. It only reads from the source, and at the destination
            it only creates folders and adds messages: nothing is deleted, moved or overwritten on either side. It
            changes no DNS or MX record; mail that arrives at the source later is copied by running the migration again.
          </p>
          <div className="flex flex-wrap gap-4">
            <div className="min-w-64 flex-1">
              <label htmlFor={`${id}-source`} className="block text-sm font-medium text-fg">
                Copy from
              </label>
              <select
                id={`${id}-source`}
                className="focus-ring mt-1 block w-full rounded-md border border-line bg-surface px-3 py-2 text-sm text-fg"
                value={source}
                onChange={(event) => {
                  setSource(event.target.value)
                  setFolders(null)
                }}
              >
                {accounts.map((item) => (
                  <option key={item.id} value={item.id}>
                    {accountLabel(item)}
                  </option>
                ))}
              </select>
            </div>
            <div className="min-w-64 flex-1">
              <label htmlFor={`${id}-destination`} className="block text-sm font-medium text-fg">
                Copy into
              </label>
              <select
                id={`${id}-destination`}
                className="focus-ring mt-1 block w-full rounded-md border border-line bg-surface px-3 py-2 text-sm text-fg"
                value={destination}
                onChange={(event) => setDestination(event.target.value)}
              >
                {accounts.map((item) => (
                  <option key={item.id} value={item.id}>
                    {accountLabel(item)}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <fieldset className="flex flex-col gap-2">
            <legend className="text-sm font-medium text-fg">How the mail travels</legend>
            <label className="flex items-start gap-2 text-sm text-fg">
              <input
                type="radio"
                name={`${id}-route`}
                className="focus-ring mt-0.5"
                checked={!direct}
                onChange={() => setDirect(false)}
              />
              <span>
                Through an archive (recommended): back up, check, then restore. You keep the archive as a backup. Needs
                free disk space of about the size of the mailbox.
              </span>
            </label>
            <label className="flex items-start gap-2 text-sm text-fg">
              <input
                type="radio"
                name={`${id}-route`}
                className="focus-ring mt-0.5"
                checked={direct}
                onChange={() => setDirect(true)}
              />
              <span>
                Directly: messages pass through a small temporary store on this computer and are removed once they are
                safely delivered. Little disk space is needed. No archive is kept, so no backup results.
              </span>
            </label>
          </fieldset>
          {direct ? (
            <label className="flex items-start gap-2 text-sm text-fg">
              <input
                type="checkbox"
                className="focus-ring mt-0.5"
                checked={startOver}
                onChange={(event) => setStartOver(event.target.checked)}
              />
              <span>
                Start over: forget what earlier direct migrations between these two accounts fetched, and look at every
                message again. Use this if mail was deleted at the destination and should come back. Mail that is there
                is found by its content and not added twice.
              </span>
            </label>
          ) : (
            <ArchiveFields value={archive} onChange={setArchive} />
          )}
          {source && <FolderFields key={source} accountId={source} value={folders} onChange={setFolders} />}
          <MappingFields value={mapping} onChange={setMapping} origin="source" />
          {missing && (
            <p role="alert" className="text-sm font-medium text-danger">
              {missing}
            </p>
          )}
          {failure && (
            <Notice
              tone="danger"
              role="alert"
              title={`The ${failure.side === 'source' ? 'source' : 'destination'} could not be read`}
            >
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
            {step.kind === 'planning' && <p>Making the plan. Reading only; nothing is written anywhere.</p>}
          </div>
          <div>
            <Button type="submit" variant="primary" unavailable={step.kind === 'planning'}>
              Make a plan
            </Button>
          </div>
        </form>
      )}
      {step.kind === 'review' && (
        <>
          {step.outcome.spoolBytes !== null && (
            <Notice tone="warning" title="A direct migration keeps no archive">
              <p>
                At most {formatBytes(step.outcome.spoolBytes)} is kept on this computer at a time, and removed once it
                is safely delivered. No backup results.
              </p>
            </Notice>
          )}
          <h3 className="text-base font-semibold text-fg">From the source</h3>
          <PlanReview plan={step.outcome.source} commands={step.outcome.commands} />
          <h3 className="text-base font-semibold text-fg">Into the destination</h3>
          {step.outcome.destination ? (
            <>
              <p className="text-sm text-fg">
                This is the restore of what the archive holds now. Mail the backup adds is restored as well.
              </p>
              <RestorePlanReview plan={step.outcome.destination} commands={null} />
            </>
          ) : (
            <p className="text-sm text-fg">
              Where each folder goes is worked out from the mail once it has been fetched: Sent, Drafts and the like go
              to the destination's own folders of that kind, the rest keep their names, and missing folders are created
              then. If a folder cannot be placed safely, the migration stops before anything is added to it and says
              which folder rule is needed.
            </p>
          )}
          <div className="flex flex-wrap gap-3">
            <Button
              variant="primary"
              unavailable={conflicts > 0}
              aria-describedby={conflicts > 0 ? `${id}-conflicts` : undefined}
              onClick={() => start(step.form)}
            >
              Start migration
            </Button>
            <Button onClick={() => setStep({ kind: 'choose' })}>Back</Button>
          </div>
          {conflicts > 0 && (
            <p id={`${id}-conflicts`} className="text-sm text-muted-fg">
              Not available until every folder mapping above is settled by a folder rule.
            </p>
          )}
        </>
      )}
      {step.kind === 'running' && (
        <>
          <div role="status" aria-live="polite" className="text-sm text-fg">
            <p>{current ? stepText(current) : 'Starting.'}</p>
          </div>
          <p className="text-sm text-muted-fg">
            Each part is a job of its own. Pausing or cancelling the job below stops the migration; run it again to
            continue. It carries on if you leave this screen, and its jobs are in the Jobs list.
          </p>
          {jobId && <JobMonitor key={jobId} jobId={jobId} />}
        </>
      )}
      {step.kind === 'ended' && (
        <>
          {endDetail(step.outcome).length > 0 && (
            <Notice tone="warning" role="status">
              {endDetail(step.outcome).map((line) => (
                <p key={line}>{line}</p>
              ))}
            </Notice>
          )}
          {directLines(step.outcome).length > 0 && (
            <ul aria-label="What the direct migration did" className="list-disc pl-5 text-sm text-fg">
              {directLines(step.outcome).map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          )}
          {step.outcome.archivePath !== null && (
            <p className="break-all text-sm text-fg">
              The archive {step.outcome.archivePath} is kept: it is your backup of {sourceAccount?.displayName ?? 'the source'}.
            </p>
          )}
          <p className="text-sm text-muted-fg">
            MailSave changed no DNS or MX record. Mail that arrives at the source later is copied by running the
            migration again, which also brings read and flagged marks up to date.
          </p>
          <div>
            <Button onClick={() => setStep({ kind: 'choose' })}>Run it again or change it</Button>
          </div>
          {jobId && <JobMonitor key={jobId} jobId={jobId} />}
        </>
      )}
    </section>
  )
}
