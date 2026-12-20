import type { CertificateReport } from '../../api'
import { Button } from '../../components/Button'
import { Dialog } from '../../components/Dialog'
import { formatTime, problemText } from './format'

interface CertificateDialogProps {
  certificate: CertificateReport
  /** Why the check failed, as the engine said it. */
  reason: string
  /** The certificate problem codes, when the trust store check failed. */
  problems: string[]
  /** The fingerprint pinned until now, when the server's certificate changed. */
  pinnedBefore: string | null
  busy: boolean
  onAccept(): void
  onCancel(): void
}

/**
 * The pinning step (SEC-4): the certificate's subject, issuer, validity,
 * names and SHA-256 fingerprint, and why it failed. Accept pins exactly
 * this certificate; there is no way to accept any certificate. When a
 * pinned certificate changed, the old and the new fingerprint are shown.
 * Focus starts on Cancel.
 */
export function CertificateDialog({ certificate, reason, problems, pinnedBefore, busy, onAccept, onCancel }: CertificateDialogProps) {
  const changed = pinnedBefore !== null
  return (
    <Dialog
      title={changed ? "The server's certificate has changed" : "Review the server's certificate"}
      onClose={onCancel}
      initialFocus="[data-cancel]"
      actions={
        <>
          <Button data-cancel onClick={onCancel}>
            Cancel
          </Button>
          <Button variant="primary" unavailable={busy} aria-busy={busy || undefined} onClick={onAccept}>
            {busy ? 'Pinning' : changed ? 'Accept the new certificate' : 'Accept and pin this certificate'}
          </Button>
        </>
      }
    >
      <p>{reason}</p>
      {problems.length > 0 && (
        <ul className="list-disc pl-5">
          {problems.map((code) => (
            <li key={code}>{problemText(code)}</li>
          ))}
        </ul>
      )}
      <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1">
        <dt className="text-muted-fg">Subject</dt>
        <dd className="break-words">{certificate.subject}</dd>
        <dt className="text-muted-fg">Issuer</dt>
        <dd className="break-words">{certificate.issuer}</dd>
        <dt className="text-muted-fg">Valid from</dt>
        <dd>{formatTime(certificate.notBefore)}</dd>
        <dt className="text-muted-fg">Valid until</dt>
        <dd>{formatTime(certificate.notAfter)}</dd>
        <dt className="text-muted-fg">Names</dt>
        <dd className="break-words">{certificate.names.join(', ') || 'none'}</dd>
        {changed && (
          <>
            <dt className="text-muted-fg">Pinned until now</dt>
            <dd className="break-all font-mono text-xs">{pinnedBefore}</dd>
          </>
        )}
        <dt className="text-muted-fg">{changed ? 'Presented now' : 'SHA-256 fingerprint'}</dt>
        <dd className="break-all font-mono text-xs">{certificate.sha256Fingerprint}</dd>
      </dl>
      <p>
        Compare the fingerprint with one you got from the server's administrator, not from this connection. If you
        accept, MailSave connects to this account only while the server presents exactly this certificate.
      </p>
      {changed && (
        <p>A changed certificate can be a routine renewal or someone intercepting the connection. Only you can find out which.</p>
      )}
    </Dialog>
  )
}
