import { useEffect, useState } from 'react'
import { describeError, toMailSaveError, useApi, type AccountSummary, type MailSaveError } from '../api'
import { Button } from '../components/Button'
import { EmptyState } from '../components/EmptyState'
import { Notice } from '../components/Notice'
import { PageHeader } from '../components/PageHeader'
import { Section } from '../components/Section'

const ACTIONS = ['Back up', 'Migrate', 'Restore'] as const

interface DashboardProps {
  /** Go to the Accounts screen with the Add account form open. */
  onAddAccount(): void
  /** Go to the Accounts screen. */
  onOpenAccounts(): void
}

type Loaded = { state: 'loading' } | { state: 'ready'; accounts: AccountSummary[] } | { state: 'failed'; error: MailSaveError }

function Actions() {
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap gap-3">
        {ACTIONS.map((action) => (
          <Button key={action} variant="primary" unavailable aria-describedby="actions-not-built">
            {action}
          </Button>
        ))}
      </div>
      <p id="actions-not-built" className="text-sm text-muted-fg">
        Not built yet. Back up, Migrate and Restore arrive in a later version.
      </p>
    </div>
  )
}

/**
 * The first screen: the real account count, or with no accounts a calm
 * empty state that leads to adding one. Back up, Migrate and Restore are
 * shown so people can see what MailSave will do, but they are marked
 * unavailable and explain why.
 */
export function Dashboard({ onAddAccount, onOpenAccounts }: DashboardProps) {
  const api = useApi()
  const [loaded, setLoaded] = useState<Loaded>({ state: 'loading' })

  useEffect(() => {
    let live = true
    api.listAccounts().then(
      (accounts) => live && setLoaded({ state: 'ready', accounts }),
      (reason: unknown) => live && setLoaded({ state: 'failed', error: toMailSaveError(reason) }),
    )
    return () => {
      live = false
    }
  }, [api])

  const accounts = loaded.state === 'ready' ? loaded.accounts : []
  const weak = accounts.filter((account) => account.weakSecurity).length

  return (
    <>
      <PageHeader title="Dashboard" summary="Your accounts, archives and recent jobs at a glance." />
      {loaded.state === 'failed' && (
        <Notice tone="danger" role="alert" title="The accounts could not be loaded">
          <p>{describeError(loaded.error)}</p>
        </Notice>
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
              <Actions />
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
          <Actions />
        </div>
      )}
    </>
  )
}
