import { useCallback, useEffect, useId, useRef, useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type AccountSummary,
  type ArchiveSummary,
  type JobSummary,
  type MappingForm,
  type RestorePlanOutcome,
} from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { TextField } from '../../components/TextField'
import { messages } from '../accounts/format'
import { JobMonitor } from '../jobs/JobMonitor'
import { DEFAULT_MAPPING, MappingFields, mappingMissing } from './MappingFields'
import { RestorePlanReview } from './RestorePlanReview'

type Planned = Extract<RestorePlanOutcome, { outcome: 'planned' }>

type Step =
  | { kind: 'choose' }
  | { kind: 'planning' }
  | { kind: 'review'; outcome: Planned }
  | { kind: 'starting'; outcome: Planned }
  | { kind: 'running'; job: JobSummary }

type Opened =
  | { state: 'none' }
  | { state: 'opening' }
  | { state: 'open'; summary: ArchiveSummary }
  | { state: 'failed'; text: string }

interface RestoreFlowProps {
  /** The saved accounts: one of them is the destination. */
  accounts: AccountSummary[]
  /** An archive to start with, when the person came from the Archives screen. */
  archivePath?: string | undefined
}

/**
 * A restore (spec 4.3): choose an archive, which of its accounts and
 * folders, and the account to restore into; say where the folders go; read
 * the plan (the dry run, nothing created or added); confirm; then follow
 * the job to its report. No connection to the original server is needed.
 * Back keeps every choice.
 */
export function RestoreFlow({ accounts, archivePath }: RestoreFlowProps) {
  const api = useApi()
  const id = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  const [path, setPath] = useState(archivePath ?? '')
  const [opened, setOpened] = useState<Opened>({ state: 'none' })
  const [archived, setArchived] = useState<string | null>(null)
  const [folders, setFolders] = useState<string[] | null>(null)
  const [destination, setDestination] = useState(accounts[0]?.id ?? '')
  const [mapping, setMapping] = useState<MappingForm>(DEFAULT_MAPPING)
  const [step, setStepState] = useState<Step>({ kind: 'choose' })
  const [missing, setMissing] = useState<string | undefined>(undefined)
  const [failure, setFailure] = useState<Extract<RestorePlanOutcome, { outcome: 'failed' }> | null>(null)
  const [error, setError] = useState<string | null>(null)

  const setStep = (next: Step) => {
    setStepState(next)
    if (next.kind !== 'planning' && next.kind !== 'starting') heading.current?.focus()
  }

  const open = useCallback(
    async (folder: string) => {
      if (!folder.trim()) {
        setOpened({ state: 'none' })
        return
      }
      setOpened({ state: 'opening' })
      try {
        const summary = await api.inspectArchive(folder.trim())
        setOpened({ state: 'open', summary })
        setArchived(summary.accounts[0]?.id ?? null)
        setFolders(null)
      } catch (reason) {
        setOpened({ state: 'failed', text: describeError(toMailSaveError(reason)) })
      }
    },
    [api],
  )

  const startedWith = useRef(archivePath)
  useEffect(() => {
    heading.current?.focus()
    if (startedWith.current) void open(startedWith.current)
  }, [open])

  const pick = async () => {
    setError(null)
    try {
      const chosen = await api.chooseFolder('existing_archive')
      if (chosen === null) return
      setPath(chosen)
      await open(chosen)
    } catch (reason) {
      setError(describeError(toMailSaveError(reason)))
    }
  }

  const summary = opened.state === 'open' ? opened.summary : null
  const account = summary?.accounts.find((item) => item.id === archived) ?? null

  const makePlan = async () => {
    const why = !path.trim()
      ? 'Choose the archive folder.'
      : !destination
        ? 'Choose the account to restore into.'
        : folders !== null && folders.length === 0
          ? 'Tick at least one folder.'
          : mappingMissing(mapping)
    setMissing(why)
    setFailure(null)
    setError(null)
    if (why) return
    setStep({ kind: 'planning' })
    try {
      const outcome = await api.planRestore({
        archivePath: path.trim(),
        archivedAccount: archived,
        destinationAccountId: destination,
        folders,
        mapping,
      })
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

  const start = async (outcome: Planned) => {
    setError(null)
    setStep({ kind: 'starting', outcome })
    try {
      setStep({ kind: 'running', job: await api.startRestore(outcome.plan.planId) })
    } catch (reason) {
      const problem = toMailSaveError(reason)
      setError(describeError(problem))
      setStep(problem.code === 'planExpired' ? { kind: 'choose' } : { kind: 'review', outcome })
    }
  }

  const toggle = (name: string, on: boolean) => {
    const current = folders ?? []
    setFolders(on ? [...current, name] : current.filter((item) => item !== name))
  }

  const destinationName = accounts.find((item) => item.id === destination)?.displayName
  const title =
    step.kind === 'running'
      ? `Restoring into ${destinationName ?? 'the account'}`
      : step.kind === 'review' || step.kind === 'starting'
        ? 'Check the restore plan'
        : 'Restore from an archive'
  const conflicts = step.kind === 'review' || step.kind === 'starting' ? step.outcome.plan.conflicts.length : 0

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
            MailSave adds the archived mail to an account. Each message is looked for there first, so nothing is added
            twice, and nothing at the destination is deleted, moved or overwritten.
          </p>
          <fieldset className="flex flex-col gap-3">
            <legend className="text-sm font-medium text-fg">Archive</legend>
            <div className="flex flex-wrap items-start gap-3">
              <TextField
                className="min-w-64 flex-1"
                label="Archive folder"
                value={path}
                onChange={setPath}
                onBlur={() => {
                  if (path.trim() !== (summary?.path ?? '')) void open(path)
                }}
                hint="The folder whose name ends in .mailarc."
              />
              <Button className="mt-6" onClick={() => void pick()}>
                Choose folder
              </Button>
            </div>
            <div role="status" className="text-sm text-fg">
              {opened.state === 'opening' && <p>Opening the archive.</p>}
            </div>
            {opened.state === 'failed' && (
              <Notice tone="danger" role="alert" title="This archive cannot be opened">
                <p>{opened.text}</p>
              </Notice>
            )}
            {summary && summary.accounts.length === 0 && (
              <Notice tone="warning">
                <p>This archive holds no mail yet. Back up an account into it first.</p>
              </Notice>
            )}
            {summary && summary.accounts.length > 1 && (
              <div role="radiogroup" aria-label="Archived account" className="flex flex-col gap-2">
                {summary.accounts.map((item) => (
                  <label key={item.id} className="flex items-start gap-2 text-sm text-fg">
                    <input
                      type="radio"
                      name={`${id}-archived`}
                      className="focus-ring mt-0.5"
                      checked={archived === item.id}
                      onChange={() => {
                        setArchived(item.id)
                        setFolders(null)
                      }}
                    />
                    <span>
                      {item.label} <span className="text-muted-fg">({item.username} at {item.server})</span>
                    </span>
                  </label>
                ))}
              </div>
            )}
            {account && (
              <p className="text-sm text-muted-fg">
                {account.label} ({account.username} at {account.server}): {account.folders.length}{' '}
                {account.folders.length === 1 ? 'folder' : 'folders'}.
                {!account.complete && ' Its last backup did not read every folder in full; what is there can be restored.'}
              </p>
            )}
          </fieldset>
          {account && (
            <fieldset className="flex flex-col gap-3">
              <legend className="text-sm font-medium text-fg">Folders</legend>
              <div className="flex flex-col gap-2">
                <label className="flex items-start gap-2 text-sm text-fg">
                  <input
                    type="radio"
                    name={`${id}-folders`}
                    className="focus-ring mt-0.5"
                    checked={folders === null}
                    onChange={() => setFolders(null)}
                  />
                  <span>Every archived folder, except Trash and Junk unless included below</span>
                </label>
                <label className="flex items-start gap-2 text-sm text-fg">
                  <input
                    type="radio"
                    name={`${id}-folders`}
                    className="focus-ring mt-0.5"
                    checked={folders !== null}
                    onChange={() => setFolders([])}
                  />
                  <span>Only the folders I choose</span>
                </label>
              </div>
              {folders !== null && (
                <ul aria-label="Folders to restore" className="flex flex-col gap-1 rounded-lg border border-line bg-surface px-4 py-3">
                  {account.folders.map((folder) => (
                    <li key={folder.wireNameHex} style={{ paddingLeft: `${folder.depth * 1.5}rem` }}>
                      <label className="flex items-center gap-2 text-sm text-fg">
                        <input
                          type="checkbox"
                          className="focus-ring"
                          checked={folders.includes(folder.displayName)}
                          onChange={(event) => toggle(folder.displayName, event.target.checked)}
                        />
                        <span>
                          {folder.displayName} <span className="text-muted-fg">({messages(folder.messages)})</span>
                        </span>
                      </label>
                    </li>
                  ))}
                </ul>
              )}
            </fieldset>
          )}
          <div>
            <label htmlFor={`${id}-destination`} className="block text-sm font-medium text-fg">
              Restore into
            </label>
            <select
              id={`${id}-destination`}
              className="focus-ring mt-1 block w-full max-w-sm rounded-md border border-line bg-surface px-3 py-2 text-sm text-fg"
              value={destination}
              onChange={(event) => setDestination(event.target.value)}
            >
              {accounts.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.displayName} ({item.username} at {item.host})
                </option>
              ))}
            </select>
          </div>
          <MappingFields value={mapping} onChange={setMapping} origin="archived" />
          {missing && (
            <p role="alert" className="text-sm font-medium text-danger">
              {missing}
            </p>
          )}
          {failure && (
            <Notice tone="danger" role="alert" title="The plan could not be made">
              <p>{failure.failure.message}</p>
              <p>
                <span className="font-medium">What you can do: </span>
                {failure.failure.remedy}
              </p>
            </Notice>
          )}
          <div role="status" className="text-sm text-fg">
            {step.kind === 'planning' && (
              <p>Making the plan. Reading the archive and listing the destination's folders; nothing is added.</p>
            )}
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
          <RestorePlanReview plan={step.outcome.plan} commands={step.outcome.commands} />
          <div className="flex flex-wrap gap-3">
            <Button
              variant="primary"
              unavailable={step.kind === 'starting' || conflicts > 0}
              aria-describedby={conflicts > 0 ? `${id}-conflicts` : undefined}
              onClick={() => {
                if (conflicts === 0) void start(step.outcome)
              }}
            >
              Start restore
            </Button>
            <Button unavailable={step.kind === 'starting'} onClick={() => setStep({ kind: 'choose' })}>
              Back
            </Button>
          </div>
          {conflicts > 0 && (
            <p id={`${id}-conflicts`} className="text-sm text-muted-fg">
              Not available until every folder mapping above is settled by a folder rule.
            </p>
          )}
        </>
      )}
      {step.kind === 'running' && <JobMonitor jobId={step.job.id} initial={step.job} />}
    </section>
  )
}
