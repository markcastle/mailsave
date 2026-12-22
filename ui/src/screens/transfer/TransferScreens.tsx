import { useEffect, useState } from 'react'
import { describeError, toMailSaveError, useApi, type AccountSummary, type MailSaveError } from '../../api'
import { Button } from '../../components/Button'
import { EmptyState } from '../../components/EmptyState'
import { Notice } from '../../components/Notice'
import { PageHeader } from '../../components/PageHeader'
import { MigrationFlow } from './MigrationFlow'
import { RestoreFlow } from './RestoreFlow'

type Loaded = { state: 'loading' } | { state: 'ready'; accounts: AccountSummary[] } | { state: 'failed'; error: MailSaveError }

function useAccounts(): Loaded {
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
  return loaded
}

function Loading({ loaded }: { loaded: Loaded }) {
  if (loaded.state === 'loading') return <p className="text-sm text-muted-fg">Loading the accounts.</p>
  if (loaded.state === 'failed') {
    return (
      <Notice tone="danger" role="alert" title="The accounts could not be loaded">
        <p>{describeError(loaded.error)}</p>
      </Notice>
    )
  }
  return null
}

interface RestoreScreenProps {
  /** An archive to start with, when the person came from the Archives screen. */
  archivePath?: string | undefined
  /** Go to the Accounts screen with the Add account form open. */
  onAddAccount(): void
}

/** Restore: an archive into a saved account. Needs one account to restore into. */
export function RestoreScreen({ archivePath, onAddAccount }: RestoreScreenProps) {
  const loaded = useAccounts()
  return (
    <>
      <PageHeader title="Restore" summary="Put the mail of an archive into an account. Nothing there is deleted or overwritten." />
      <Loading loaded={loaded} />
      {loaded.state === 'ready' && loaded.accounts.length === 0 && (
        <EmptyState
          title="Add the account to restore into"
          actions={
            <Button variant="primary" onClick={onAddAccount}>
              Add account
            </Button>
          }
        >
          <p>A restore needs a saved account as its destination. The original server is not needed.</p>
        </EmptyState>
      )}
      {loaded.state === 'ready' && loaded.accounts.length > 0 && (
        <RestoreFlow accounts={loaded.accounts} archivePath={archivePath} />
      )}
    </>
  )
}

/** Migrate: one saved account into another. Needs two accounts. */
export function MigrateScreen({ onAddAccount }: { onAddAccount(): void }) {
  const loaded = useAccounts()
  return (
    <>
      <PageHeader title="Migrate" summary="Copy a mailbox from one server to another, through an archive or directly." />
      <Loading loaded={loaded} />
      {loaded.state === 'ready' && loaded.accounts.length < 2 && (
        <EmptyState
          title="A migration needs two accounts"
          actions={
            <Button variant="primary" onClick={onAddAccount}>
              Add account
            </Button>
          }
        >
          <p>
            Save the account to copy from and the account to copy into.{' '}
            {loaded.accounts.length === 1 ? 'One account is saved so far.' : 'No account is saved yet.'}
          </p>
        </EmptyState>
      )}
      {loaded.state === 'ready' && loaded.accounts.length >= 2 && <MigrationFlow accounts={loaded.accounts} />}
    </>
  )
}
