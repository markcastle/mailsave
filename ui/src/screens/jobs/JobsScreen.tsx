import { useCallback, useEffect, useState } from 'react'
import { describeError, toMailSaveError, useApi, type JobSummary, type MailSaveError } from '../../api'
import { Button } from '../../components/Button'
import { EmptyState } from '../../components/EmptyState'
import { Notice } from '../../components/Notice'
import { PageHeader } from '../../components/PageHeader'
import { JobMonitor } from './JobMonitor'
import { StateBadge } from './StateBadge'
import { isRestore, jobRoute, jobTitle, whenText } from './jobText'

type Loaded = { state: 'loading' } | { state: 'ready'; jobs: JobSummary[] } | { state: 'failed'; error: MailSaveError }

/** Puts `job` in the list in place of its older copy, or first if it is new. */
function merge(jobs: JobSummary[], job: JobSummary): JobSummary[] {
  return jobs.some((item) => item.id === job.id) ? jobs.map((item) => (item.id === job.id ? job : item)) : [job, ...jobs]
}

/**
 * Jobs: every backup and restore, newest first, with its state in words.
 * A migration is in the list as the backups and restores it ran. Interrupted
 * and paused jobs say they can be resumed, and are never resumed by
 * themselves (J-4). A job opens into its live view and report.
 */
export function JobsScreen() {
  const api = useApi()
  const [loaded, setLoaded] = useState<Loaded>({ state: 'loading' })
  const [open, setOpen] = useState<JobSummary | null>(null)

  const reload = useCallback(async () => {
    try {
      setLoaded({ state: 'ready', jobs: await api.listJobs() })
    } catch (reason) {
      setLoaded({ state: 'failed', error: toMailSaveError(reason) })
    }
  }, [api])

  useEffect(() => {
    let live = true
    const stops: (() => void)[] = []
    const update = (job: JobSummary) =>
      setLoaded((before) => (before.state === 'ready' ? { state: 'ready', jobs: merge(before.jobs, job) } : before))
    void (async () => {
      stops.push(
        await api.onJobState((event) => update(event.job)),
        await api.onJobFinished((event) => update(event.job)),
      )
      if (!live) stops.forEach((stop) => stop())
    })()
    api.listJobs().then(
      (jobs) => live && setLoaded({ state: 'ready', jobs }),
      (reason: unknown) => live && setLoaded({ state: 'failed', error: toMailSaveError(reason) }),
    )
    return () => {
      live = false
      stops.forEach((stop) => stop())
    }
  }, [api])

  const jobs = loaded.state === 'ready' ? loaded.jobs : []
  return (
    <>
      <PageHeader title="Jobs" summary="Backups and restores: running, waiting and finished, with their reports." />
      {open ? (
        <div className="flex flex-col gap-4">
          <div>
            <Button
              variant="link"
              onClick={() => {
                setOpen(null)
                void reload()
              }}
            >
              Back to jobs
            </Button>
          </div>
          <JobMonitor jobId={open.id} initial={open} />
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          {loaded.state === 'loading' && <p className="text-sm text-muted-fg">Loading the jobs.</p>}
          {loaded.state === 'failed' && (
            <Notice tone="danger" role="alert" title="The jobs could not be loaded">
              <p>{describeError(loaded.error)}</p>
            </Notice>
          )}
          {loaded.state === 'ready' && jobs.length === 0 && (
            <EmptyState title="No jobs yet">
              <p>
                Start a backup from the Accounts screen, or a restore or migration from their own screens. Each job
                appears here with its progress and its report.
              </p>
            </EmptyState>
          )}
          {jobs.length > 0 && (
            <ul aria-label="Jobs" className="flex flex-col gap-3">
              {jobs.map((job) => (
                <li key={job.id}>
                  <article
                    aria-labelledby={`job-${job.id}`}
                    className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-line bg-surface px-5 py-4"
                  >
                    <div className="min-w-0">
                      <h2 id={`job-${job.id}`} className="text-base font-semibold text-fg">
                        {jobTitle(job)}
                      </h2>
                      <p className="text-sm text-muted-fg">
                        {jobRoute(job)}. {whenText(job)}.
                      </p>
                      {job.resumable && (
                        <p className="text-sm text-fg">
                          Can be resumed. {isRestore(job) ? 'Nothing is added twice.' : 'Only what is missing is fetched.'}
                        </p>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-3">
                      <StateBadge state={job.state} />
                      <Button aria-label={`Open the ${isRestore(job) ? 'restore' : 'backup'}: ${jobRoute(job)}`} onClick={() => setOpen(job)}>
                        {job.resumable ? 'Open to resume' : 'Open'}
                      </Button>
                    </div>
                  </article>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </>
  )
}
