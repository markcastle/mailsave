import { Button } from '../components/Button'
import { EmptyState } from '../components/EmptyState'
import { PageHeader } from '../components/PageHeader'

const ACTIONS = ['Back up', 'Migrate', 'Restore'] as const

/**
 * The first screen. There are no accounts yet, because adding accounts is
 * not built yet, so it says exactly that. The three main actions are shown
 * so people can see what MailSave will do, but they are marked unavailable
 * and explain why.
 */
export function Dashboard() {
  return (
    <>
      <PageHeader title="Dashboard" summary="Your accounts, archives and recent jobs at a glance." />
      <EmptyState
        title="No accounts yet"
        actions={
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap gap-3">
              {ACTIONS.map((action) => (
                <Button key={action} variant="primary" unavailable aria-describedby="actions-not-built">
                  {action}
                </Button>
              ))}
            </div>
            <p id="actions-not-built" className="text-sm text-muted-fg">
              Not built yet. Back up, Migrate and Restore arrive in a later version, once MailSave can connect
              to accounts.
            </p>
          </div>
        }
      >
        <p>
          MailSave copies mail from your IMAP accounts into an archive on your own disk, restores it to any IMAP
          server, and moves mailboxes between servers.
        </p>
        <p>This early version cannot add accounts yet, so there is nothing to show here.</p>
      </EmptyState>
    </>
  )
}
