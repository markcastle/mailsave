import type { AccountSummary } from '../../api'
import { Button } from '../../components/Button'
import { Dialog } from '../../components/Dialog'

/** The confirmation before an account is removed (AC-6). Focus starts on Cancel. */
export function RemoveDialog({
  account,
  busy,
  onConfirm,
  onCancel,
}: {
  account: AccountSummary
  busy: boolean
  onConfirm(): void
  onCancel(): void
}) {
  return (
    <Dialog
      title={`Remove ${account.displayName}?`}
      onClose={onCancel}
      initialFocus="[data-cancel]"
      actions={
        <>
          <Button data-cancel onClick={onCancel}>
            Cancel
          </Button>
          <Button variant="primary" unavailable={busy} aria-busy={busy || undefined} onClick={onConfirm}>
            {busy ? 'Removing' : 'Remove account'}
          </Button>
        </>
      }
    >
      <p>MailSave forgets this account and deletes its saved password.</p>
      <p>Archives, the mail on the server and reports are not touched.</p>
    </Dialog>
  )
}
