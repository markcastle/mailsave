import { useCallback, useEffect, useId, useRef, useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type AccountSummary,
  type CommandReport,
  type ConnectionTestReport,
  type DiagnosisOutcome,
  type FailureReport,
  type MailSaveError,
  type SecurityChoice,
  type SecurityReport,
} from '../../api'
import { Button } from '../../components/Button'
import { Dialog } from '../../components/Dialog'
import { Notice } from '../../components/Notice'
import { TextField } from '../../components/TextField'
import { CertificateDialog } from './CertificateDialog'
import { phaseName, problemText } from './format'

interface ConnectionTestProps {
  account: AccountSummary
  /** Open the edit form, on a suggested profile if given. */
  onEdit(preset?: SecurityChoice): void
  /** The account changed (a test was remembered, a certificate pinned). */
  onAccountChanged(): void
}

type Run =
  | { state: 'running' }
  | { state: 'done'; report: ConnectionTestReport }
  | { state: 'error'; error: MailSaveError }

const OUTCOME: Record<string, string> = { passed: 'Passed', failed: 'Failed', not_reached: 'Not reached' }

/** What the security of a connection was, in one sentence. */
export function securityText(security: SecurityReport): string {
  if (!security.encrypted) return 'none, this connection is not encrypted.'
  const parts = [security.tlsVersion, security.cipherSuite && `with ${security.cipherSuite}`].filter(Boolean)
  return `${parts.join(' ')}${security.tlsLibrary ? ` (${security.tlsLibrary})` : ''}.`
}

/** The commands a session sent, with the read-only check (AC-4, A22). */
export function CommandsLine({ commands }: { commands: CommandReport }) {
  const sent = commands.sent.map((entry) => (entry.count > 1 ? `${entry.command} x${entry.count}` : entry.command))
  if (!commands.readOnly) {
    return (
      <Notice tone="danger" role="alert" title="MailSave sent a command that could change the mailbox">
        <p>
          This is a bug in MailSave and has been stopped: {commands.violations.join(', ')}. Please report it.
        </p>
      </Notice>
    )
  }
  return (
    <p className="text-sm text-muted-fg">
      Commands sent: {sent.join(', ') || 'none'}. All of them only read; nothing was changed on the server.
    </p>
  )
}

/** A failed connection: what happened and what to do. */
export function FailureNotice({ failure }: { failure: FailureReport }) {
  return (
    <Notice tone="danger" role="alert" title={`Stopped while ${phaseName(failure.phase)}`}>
      <p>{failure.message}</p>
      <p>
        <span className="font-medium">What you can do: </span>
        {failure.remedy}
      </p>
    </Notice>
  )
}

/**
 * The connection test (AC-3): the seven phases as the engine reported
 * them, the one that failed, the cause and the remedy. A suggested profile
 * is only a suggestion, with a button that opens the edit form on it
 * (SEC-1). A certificate problem opens the pinning dialog (SEC-4). After a
 * failed secure connection, "Diagnose" runs the opt-in Legacy TLS check.
 */
export function ConnectionTest({ account, onEdit, onAccountChanged }: ConnectionTestProps) {
  const api = useApi()
  const id = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  const [run, setRun] = useState<Run>({ state: 'running' })
  const [reviewing, setReviewing] = useState(false)
  const [pinning, setPinning] = useState(false)
  const [notice, setNotice] = useState<{ tone: 'info' | 'danger'; text: string } | null>(null)
  const [password, setPassword] = useState('')
  const [askDiagnose, setAskDiagnose] = useState(false)
  const [diagnosis, setDiagnosis] = useState<DiagnosisOutcome | 'running' | MailSaveError | null>(null)

  const finish = useCallback(
    (outcome: Promise<ConnectionTestReport>, live: () => boolean = () => true) =>
      outcome.then(
        (report) => {
          if (!live()) return
          setRun({ state: 'done', report })
          onAccountChanged()
        },
        (reason: unknown) => live() && setRun({ state: 'error', error: toMailSaveError(reason) }),
      ),
    [onAccountChanged],
  )

  const start = () => {
    setRun({ state: 'running' })
    void finish(api.testAccount(account.id))
  }

  useEffect(() => {
    heading.current?.focus()
    let live = true
    void finish(api.testAccount(account.id), () => live)
    return () => {
      live = false
    }
  }, [api, account.id, finish])

  const report = run.state === 'done' ? run.report : null
  const failure = report?.failure ?? null
  const suggestion = failure?.suggestion ?? null
  const certificate = failure?.certificate ?? null

  const pin = async () => {
    if (!certificate) return
    setPinning(true)
    try {
      await api.pinCertificate(account.id, certificate.sha256Fingerprint)
      setReviewing(false)
      setNotice({ tone: 'info', text: 'Pinned. MailSave now accepts only this certificate for this account. Testing again.' })
      onAccountChanged()
      start()
    } catch (reason) {
      setReviewing(false)
      setNotice({ tone: 'danger', text: describeError(toMailSaveError(reason)) })
    } finally {
      setPinning(false)
    }
  }

  const submitPassword = async () => {
    const typed = password
    setPassword('')
    try {
      await api.setAccountPassword(account.id, typed)
      setNotice(null)
      start()
    } catch (reason) {
      setNotice({ tone: 'danger', text: describeError(toMailSaveError(reason)) })
    }
  }

  const diagnose = async () => {
    setAskDiagnose(false)
    setDiagnosis('running')
    try {
      setDiagnosis(await api.diagnoseAccount(account.id))
    } catch (reason) {
      setDiagnosis(toMailSaveError(reason))
    }
  }

  const canDiagnose = failure?.phase === 'tls' && account.securityProfile !== 'plaintext'

  return (
    <section aria-labelledby={`${id}-heading`} className="flex flex-col gap-4">
      <h2 id={`${id}-heading`} ref={heading} tabIndex={-1} className="text-lg font-semibold text-fg outline-none">
        Connection test: {account.displayName}
      </h2>
      <div role="status" className="text-sm text-fg">
        {run.state === 'running' && <p>Testing the connection to {account.host}. Only read-only commands are sent.</p>}
        {report && (
          <p className="font-medium">
            {report.succeeded
              ? 'The connection test passed.'
              : `The connection test failed while ${phaseName(failure?.phase ?? '')}.`}
          </p>
        )}
      </div>
      {run.state === 'error' && (
        <Notice tone="danger" role="alert" title="The test could not run">
          <p>{describeError(run.error)}</p>
        </Notice>
      )}
      {notice && (
        <Notice tone={notice.tone} role={notice.tone === 'danger' ? 'alert' : 'status'}>
          <p>{notice.text}</p>
        </Notice>
      )}

      {report && (
        <>
          <ol aria-label="Phases" className="flex flex-col gap-1 rounded-lg border border-line bg-surface px-5 py-4 text-sm">
            {report.phases.map((phase) => (
              <li key={phase.phase} className="grid grid-cols-[6.5rem_1fr] gap-x-2">
                <span
                  className={`font-semibold ${
                    phase.outcome === 'passed' ? 'text-success-fg' : phase.outcome === 'failed' ? 'text-danger' : 'text-muted-fg'
                  }`}
                >
                  {OUTCOME[phase.outcome] ?? phase.outcome}
                </span>
                <span className="min-w-0 text-fg">
                  {phase.description}
                  {phase.detail && <span className="text-muted-fg">: {phase.detail}</span>}
                </span>
              </li>
            ))}
          </ol>

          {failure && <FailureNotice failure={failure} />}

          {failure?.code === 'secret_unavailable' && (
            <form
              className="flex flex-wrap items-end gap-3"
              onSubmit={(event) => {
                event.preventDefault()
                if (password) void submitPassword()
              }}
            >
              <TextField
                label={`Password for ${account.username}`}
                type="password"
                autoComplete="current-password"
                value={password}
                onChange={setPassword}
                hint={
                  account.secretStorage === 'session_only'
                    ? 'Kept only until MailSave closes.'
                    : "Saved in this computer's credential store."
                }
              />
              <Button type="submit" variant="primary">
                Use this password and test again
              </Button>
            </form>
          )}

          {suggestion && (
            <Notice tone="warning" title="A different security profile would work">
              <p>{suggestion.text}</p>
              <p>MailSave does not change the profile by itself. The choice is yours.</p>
              <div className="flex flex-wrap gap-3 pt-1">
                {(suggestion.code === 'pin_certificate' || suggestion.code === 'review_changed_certificate') &&
                  certificate && (
                    <Button variant="primary" onClick={() => setReviewing(true)}>
                      Review the certificate
                    </Button>
                  )}
                {suggestion.code === 'legacy_tls' && <Button onClick={() => onEdit('legacy_tls')}>Edit to use Legacy TLS</Button>}
                {suggestion.code === 'plaintext' && <Button onClick={() => onEdit('plaintext')}>Edit to use Plaintext</Button>}
              </div>
            </Notice>
          )}

          {canDiagnose && (
            <div>
              <Button onClick={() => setAskDiagnose(true)}>Diagnose</Button>
            </div>
          )}
          {diagnosis && <DiagnosisResult outcome={diagnosis} />}

          {report.security && <p className="text-sm text-fg">Security: {securityText(report.security)}</p>}
          {report.commands && <CommandsLine commands={report.commands} />}
        </>
      )}

      <div>
        <Button unavailable={run.state === 'running'} onClick={start}>
          Test again
        </Button>
      </div>

      {reviewing && certificate && failure && (
        <CertificateDialog
          certificate={certificate}
          reason={failure.message}
          problems={failure.certificateProblems}
          pinnedBefore={failure.pinnedFingerprint}
          busy={pinning}
          onAccept={() => void pin()}
          onCancel={() => setReviewing(false)}
        />
      )}
      {askDiagnose && (
        <Dialog
          title="Diagnose this server?"
          onClose={() => setAskDiagnose(false)}
          initialFocus="[data-cancel]"
          actions={
            <>
              <Button data-cancel onClick={() => setAskDiagnose(false)}>
                Cancel
              </Button>
              <Button variant="primary" onClick={() => void diagnose()}>
                Run the diagnosis
              </Button>
            </>
          }
        >
          <p>
            MailSave makes one connection to {account.host} with weaker settings than this account allows (the Legacy
            TLS settings: old TLS versions and ciphers), to see what the server supports.
          </p>
          <p>No password is sent, and the account is not changed.</p>
        </Dialog>
      )}
    </section>
  )
}

function DiagnosisResult({ outcome }: { outcome: DiagnosisOutcome | 'running' | MailSaveError }) {
  if (outcome === 'running') {
    return (
      <p role="status" className="text-sm text-fg">
        Diagnosing. One connection with the Legacy TLS settings; no password is sent.
      </p>
    )
  }
  if ('code' in outcome) {
    return (
      <Notice tone="danger" role="alert" title="The diagnosis could not run">
        <p>{describeError(outcome)}</p>
      </Notice>
    )
  }
  if (outcome.outcome === 'failed') {
    return (
      <Notice tone="danger" role="alert" title="The diagnosis could not reach the server">
        <p>{outcome.failure.message}</p>
        <p>{outcome.failure.remedy}</p>
      </Notice>
    )
  }
  const { report } = outcome
  return (
    <Notice role="status" title="What the server offers">
      <p>
        The server agreed to {report.tlsVersion} with {report.cipherSuite}.
        {report.needsLegacyTls
          ? ' Only the Legacy TLS profile can connect to it.'
          : ' The Strict profile allows this version.'}
      </p>
      {report.certificateProblems.length > 0 && (
        <ul className="list-disc pl-5">
          {report.certificateProblems.map((code) => (
            <li key={code}>{problemText(code)}</li>
          ))}
        </ul>
      )}
      <p>Nothing was changed. Edit the account if you want to choose another profile.</p>
    </Notice>
  )
}
