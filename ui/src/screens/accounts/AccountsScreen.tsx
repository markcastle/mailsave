import { useCallback, useEffect, useRef, useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type AccountSummary,
  type MailSaveError,
  type ProfileOption,
  type SecurityChoice,
} from '../../api'
import { Button } from '../../components/Button'
import { EmptyState } from '../../components/EmptyState'
import { Notice } from '../../components/Notice'
import { PageHeader } from '../../components/PageHeader'
import { BackupFlow } from '../backup/BackupFlow'
import { AccountForm } from './AccountForm'
import { AccountList, type AccountAction } from './AccountList'
import { ConnectionTest } from './ConnectionTest'
import { FoldersView } from './FoldersView'
import { RemoveDialog } from './RemoveDialog'

/** Which part of the screen is showing. */
type View =
  | { kind: 'list' }
  | { kind: 'form'; account?: AccountSummary; preset?: SecurityChoice }
  | { kind: 'test'; account: AccountSummary }
  | { kind: 'folders'; account: AccountSummary }
  | { kind: 'backup'; account: AccountSummary }

type Loaded =
  | { state: 'loading' }
  | { state: 'ready'; accounts: AccountSummary[] }
  | { state: 'failed'; error: MailSaveError }

interface AccountsScreenProps {
  /** Open straight on the Add account form (from the Dashboard). */
  startWithAdd?: boolean
  /** Open on the list, asking which account to back up (from the Dashboard). */
  chooseForBackup?: boolean
}

/**
 * The Accounts screen: the saved accounts with their security profile
 * badge and last test, and add, edit, test, folders and remove. Everything
 * shown comes from the engine through the shell; nothing is made up.
 */
export function AccountsScreen({ startWithAdd = false, chooseForBackup = false }: AccountsScreenProps) {
  const api = useApi()
  const [loaded, setLoaded] = useState<Loaded>({ state: 'loading' })
  const [profiles, setProfiles] = useState<ProfileOption[]>([])
  const [view, setView] = useState<View>(startWithAdd ? { kind: 'form' } : { kind: 'list' })
  const [removing, setRemoving] = useState<AccountSummary | null>(null)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState<{ tone: 'info' | 'warning' | 'danger'; lines: string[] } | null>(
    chooseForBackup ? { tone: 'info', lines: ['Choose the account to back up, then press its Back up button.'] } : null,
  )
  const addButton = useRef<HTMLButtonElement>(null)

  const reload = useCallback(async () => {
    try {
      setLoaded({ state: 'ready', accounts: await api.listAccounts() })
    } catch (reason) {
      setLoaded({ state: 'failed', error: toMailSaveError(reason) })
    }
  }, [api])

  useEffect(() => {
    let live = true
    api.listAccounts().then(
      (accounts) => live && setLoaded({ state: 'ready', accounts }),
      (reason: unknown) => live && setLoaded({ state: 'failed', error: toMailSaveError(reason) }),
    )
    api.listSecurityProfiles().then(
      (options) => live && setProfiles(options),
      () => live && setProfiles([]),
    )
    return () => {
      live = false
    }
  }, [api])

  const onAccountChanged = useCallback(() => {
    void reload()
  }, [reload])

  const backToList = () => setView({ kind: 'list' })

  const onAction = (action: AccountAction, account: AccountSummary) => {
    setMessage(null)
    if (action === 'remove') setRemoving(account)
    else if (action === 'edit') setView({ kind: 'form', account })
    else setView({ kind: action, account })
  }

  const remove = async (account: AccountSummary) => {
    setBusy(true)
    try {
      const removed = await api.removeAccount(account.id)
      setMessage({
        tone: removed.warnings.length > 0 ? 'warning' : 'info',
        lines: [
          `Removed ${account.displayName} and its saved password. Archives, mail on the server and reports were not touched.`,
          ...removed.warnings,
        ],
      })
      setRemoving(null)
      await reload()
      addButton.current?.focus()
    } catch (reason) {
      setRemoving(null)
      setMessage({ tone: 'danger', lines: [describeError(toMailSaveError(reason))] })
    } finally {
      setBusy(false)
    }
  }

  const accounts = loaded.state === 'ready' ? loaded.accounts : []
  // The account a sub-view shows, as last listed (its last test changes).
  const fresh = (account: AccountSummary) => accounts.find((item) => item.id === account.id) ?? account

  return (
    <>
      <PageHeader title="Accounts" summary="The mail accounts MailSave can back up, and later write to." />
      {view.kind !== 'list' ? (
        <div className="flex flex-col gap-4">
          <div>
            <Button variant="link" onClick={backToList}>
              Back to accounts
            </Button>
          </div>
          {view.kind === 'form' && (
            <AccountForm
              account={view.account}
              preset={view.preset}
              profiles={profiles}
              onCancel={backToList}
              onSaved={(account, warnings) => {
                setMessage({
                  tone: warnings.length > 0 ? 'warning' : 'info',
                  lines: [`Saved ${account.displayName}.`, ...warnings],
                })
                setView({ kind: 'list' })
                void reload()
              }}
            />
          )}
          {view.kind === 'test' && (
            <ConnectionTest
              account={fresh(view.account)}
              onAccountChanged={onAccountChanged}
              onEdit={(preset) =>
                setView(preset ? { kind: 'form', account: fresh(view.account), preset } : { kind: 'form', account: fresh(view.account) })
              }
            />
          )}
          {view.kind === 'folders' && <FoldersView account={fresh(view.account)} />}
          {view.kind === 'backup' && <BackupFlow account={fresh(view.account)} />}
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          <div>
            <Button ref={addButton} variant="primary" onClick={() => setView({ kind: 'form' })}>
              Add account
            </Button>
          </div>
          {message && (
            <Notice tone={message.tone} role={message.tone === 'danger' ? 'alert' : 'status'}>
              {message.lines.map((line) => (
                <p key={line}>{line}</p>
              ))}
            </Notice>
          )}
          {loaded.state === 'loading' && <p className="text-sm text-muted-fg">Loading the saved accounts.</p>}
          {loaded.state === 'failed' && (
            <Notice tone="danger" role="alert" title="The accounts could not be loaded">
              <p>{describeError(loaded.error)}</p>
            </Notice>
          )}
          {loaded.state === 'ready' && accounts.length === 0 && (
            <EmptyState title="No accounts yet">
              <p>Add the IMAP account you want to back up or move. MailSave tests it before anything else happens.</p>
              <p>Passwords are kept in your system's credential store, never in a file.</p>
            </EmptyState>
          )}
          {accounts.length > 0 && <AccountList accounts={accounts} onAction={onAction} />}
        </div>
      )}
      {removing && (
        <RemoveDialog
          account={removing}
          busy={busy}
          onCancel={() => setRemoving(null)}
          onConfirm={() => void remove(removing)}
        />
      )}
    </>
  )
}
