import { useEffect, useState } from 'react'
import { describeError, toMailSaveError, useApi, type AccountSummary, type JobSummary, type MailSaveError } from '../api'
import { Button } from '../components/Button'
import { EmptyState } from '../components/EmptyState'
import { Notice } from '../components/Notice'
import { PageHeader } from '../components/PageHeader'
import { Section } from '../components/Section'
import { StateBadge } from './jobs/StateBadge'
import { jobRoute, whenText } from './jobs/jobText'

interface DashboardProps {
  /** Go to the Accounts screen with the Add account form open. */
  onAddAccount(): void
  /** Go to the Accounts screen. */
  onOpenAccounts(): void
  /** Go to the Accounts screen to choose the account to back up. */
  onBackUp(): void
  /** Go to the Migrate screen. */
  onMigrate(): void
  /** Go to the Restore screen. */
  onRestore(): void
  /** Go to the Jobs screen. */
  onOpenJobs(): void
}

interface ActionsProps {
  onBackUp(): void
  onMigrate(): void
  onRestore(): void
  /** How many accounts are saved: each action needs some. */
  accounts: number
}

type Loaded<T> = { state: 'loading' } | { state: 'ready'; value: T } | { state: 'failed'; error: MailSaveError }

function Actions({ onBackUp, onMigrate, onRestore, accounts }: ActionsProps) {
  const canBackUp = accounts > 0
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap gap-3">
        <Button
          variant="primary"
          unavailable={!canBackUp}
          aria-describedby={canBackUp ? undefined : 'backup-needs-account'}
          onClick={onBackUp}
        >
          Back up
        </Button>
        <Button
          variant="primary"
          unavailable={accounts < 2}
          aria-describedby={accounts < 2 ? 'migrate-needs-accounts' : undefined}
          onClick={onMigrate}
        >
          Migrate
        </Button>
        <Button
          variant="primary"
          unavailable={!canBackUp}
          aria-describedby={canBackUp ? undefined : 'backup-needs-account'}
          onClick={onRestore}
        >
          Restore
        </Button>
      </div>
      {!canBackUp && (
        <p id="backup-needs-account" className="text-sm text-muted-fg">
          Add an account first: to back it up, or to restore an archive into it.
        </p>
      )}
      {accounts < 2 && (
        <p id="migrate-needs-accounts" className="text-sm text-muted-fg">
          A migration copies one account into another, so it needs two saved accounts.
        </p>
      )}
    </div>
  )
}

/** Jobs that need the person: interrupted, paused, failed or waiting for a decision. */
function needsYou(jobs: JobSummary[]): JobSummary[] {
  return jobs.filter((job) => ['interrupted', 'needs_attention', 'failed'].includes(job.state))
}

function useLoad<T>(load: () => Promise<T>): Loaded<T> {
  const [loaded, setLoaded] = useState<Loaded<T>>({ state: 'loading' })
  useEffect(() => {
    let live = true
    load().then(
      (value) => live && setLoaded({ state: 'ready', value }),
      (reason: unknown) => live && setLoaded({ state: 'failed', error: toMailSaveError(reason) }),
    )
    return () => {
      live = false
    }
  }, [load])
  return loaded
}

/**
 * The first screen: the real account count and the latest jobs, a banner
 * for jobs that need the person, and Back up. With no accounts, a calm
 * empty state leads to adding one. Back up, Migrate and Restore are always
 * shown; one that needs more accounts than are saved says so.
 */
export function Dashboard({ onAddAccount, onOpenAccounts, onBackUp, onMigrate, onRestore, onOpenJobs }: DashboardProps) {
  const api = useApi()
  const [loaders] = useState(() => ({ accounts: () => api.listAccounts(), jobs: () => api.listJobs() }))
  const loaded = useLoad<AccountSummary[]>(loaders.accounts)
  const jobsLoaded = useLoad<JobSummary[]>(loaders.jobs)

  const accounts = loaded.state === 'ready' ? loaded.value : []
  const jobs = jobsLoaded.state === 'ready' ? jobsLoaded.value : []
  const weak = accounts.filter((account) => account.weakSecurity).length
  const attention = needsYou(jobs)

  return (
    <>
      <PageHeader title="Dashboard" summary="Your accounts, archives and recent jobs at a glance." />
      {loaded.state === 'failed' && (
        <Notice tone="danger" role="alert" title="The accounts could not be loaded">
          <p>{describeError(loaded.error)}</p>
        </Notice>
      )}
      {jobsLoaded.state === 'failed' && (
        <Notice tone="danger" role="alert" title="The jobs could not be loaded">
          <p>{describeError(jobsLoaded.error)}</p>
        </Notice>
      )}
      {attention.length > 0 && (
        <div className="mb-4">
          <Notice tone="warning" role="status" title={`${attention.length} ${attention.length === 1 ? 'job needs' : 'jobs need'} you`}>
            <p>Interrupted jobs are never resumed by themselves. Open Jobs to resume them or read why they stopped.</p>
            <div>
              <Button onClick={onOpenJobs}>Open Jobs</Button>
            </div>
          </Notice>
        </div>
      )}
      {loaded.state === 'ready' && accounts.length === 0 && (
        <EmptyState
          title="No accounts yet"
          actions={
            <div className="flex flex-col gap-6">
              <div>
                <Button variant="primary" onClick={onAddAccount}>
                  Add account
                </Button>
              </div>
              <Actions onBackUp={onBackUp} onMigrate={onMigrate} onRestore={onRestore} accounts={0} />
            </div>
          }
        >
          <p>
            MailSave copies mail from your IMAP accounts into an archive on your own disk, restores it to any IMAP
            server, and moves mailboxes between servers.
          </p>
          <p>Start by adding an account. MailSave tests the connection before anything else happens.</p>
        </EmptyState>
      )}
      {accounts.length > 0 && (
        <div className="flex flex-col gap-4">
          <Section title="Accounts">
            <p className="text-sm text-fg">
              {accounts.length === 1 ? '1 account is saved.' : `${accounts.length} accounts are saved.`}
              {weak > 0 && ` ${weak} ${weak === 1 ? 'uses' : 'use'} a weak security profile.`}
            </p>
            <div className="mt-3">
              <Button onClick={onOpenAccounts}>Open Accounts</Button>
            </div>
          </Section>
          <Section title="Recent jobs">
            {jobs.length === 0 ? (
              <p className="text-sm text-fg">No jobs yet.</p>
            ) : (
              <ul aria-label="Recent jobs" className="flex flex-col gap-2 text-sm">
                {jobs.slice(0, 3).map((job) => (
                  <li key={job.id} className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-fg">
                      {jobRoute(job)}.{' '}
                      <span className="text-muted-fg">{whenText(job)}.</span>
                    </span>
                    <StateBadge state={job.state} />
                  </li>
                ))}
              </ul>
            )}
            <div className="mt-3">
              <Button onClick={onOpenJobs}>Open Jobs</Button>
            </div>
          </Section>
          <Actions onBackUp={onBackUp} onMigrate={onMigrate} onRestore={onRestore} accounts={accounts.length} />
        </div>
      )}
    </>
  )
}
