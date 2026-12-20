import type { AccountSummary } from '../../api'
import { Button } from '../../components/Button'
import { ProfileBadge } from './ProfileBadge'
import { lastTestText } from './format'

/** What a person can do with one account from the list. */
export type AccountAction = 'backup' | 'test' | 'folders' | 'edit' | 'remove'

interface AccountListProps {
  accounts: AccountSummary[]
  onAction(action: AccountAction, account: AccountSummary): void
}

function passwordText(account: AccountSummary): string {
  if (account.authMode === 'microsoft_oauth') return 'Microsoft 365 sign-in (arrives in a later version)'
  return account.secretStorage === 'session_only'
    ? 'Not saved: kept only until MailSave closes'
    : "Saved in this computer's credential store"
}

/** The saved accounts, one card each, with their actions. */
export function AccountList({ accounts, onAction }: AccountListProps) {
  return (
    <ul aria-label="Saved accounts" className="flex flex-col gap-4">
      {accounts.map((account) => {
        const titleId = `account-${account.id}`
        return (
          <li key={account.id}>
            <article aria-labelledby={titleId} className="rounded-lg border border-line bg-surface px-5 py-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <h2 id={titleId} className="text-base font-semibold text-fg">
                  {account.displayName}
                </h2>
                <ProfileBadge profile={account.securityProfile} />
              </div>
              <dl className="mt-3 grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
                <dt className="text-muted-fg">Server</dt>
                <dd className="text-fg">
                  {account.host}:{account.port}
                </dd>
                <dt className="text-muted-fg">User name</dt>
                <dd className="text-fg">{account.username}</dd>
                {account.emailLabel && (
                  <>
                    <dt className="text-muted-fg">Email</dt>
                    <dd className="text-fg">{account.emailLabel}</dd>
                  </>
                )}
                <dt className="text-muted-fg">Password</dt>
                <dd className="text-fg">{passwordText(account)}</dd>
                <dt className="text-muted-fg">Last test</dt>
                <dd className="text-fg">{lastTestText(account.lastTest)}</dd>
              </dl>
              <div className="mt-4 flex flex-wrap gap-2">
                <Button
                  variant="primary"
                  aria-label={`Back up ${account.displayName}`}
                  onClick={() => onAction('backup', account)}
                >
                  Back up
                </Button>
                <Button aria-label={`Test ${account.displayName}`} onClick={() => onAction('test', account)}>
                  Test
                </Button>
                <Button aria-label={`Folders of ${account.displayName}`} onClick={() => onAction('folders', account)}>
                  Folders
                </Button>
                <Button aria-label={`Edit ${account.displayName}`} onClick={() => onAction('edit', account)}>
                  Edit
                </Button>
                <Button aria-label={`Remove ${account.displayName}`} onClick={() => onAction('remove', account)}>
                  Remove
                </Button>
              </div>
            </article>
          </li>
        )
      })}
    </ul>
  )
}
