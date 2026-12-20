import { useState } from 'react'
import { describeError, toMailSaveError, useApi, type VerifyFinding, type VerifyProgressEvent, type VerifySummary } from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { messages } from '../accounts/format'
import { levelText } from '../jobs/jobText'

type Check =
  | { state: 'idle' }
  | { state: 'running'; progress: VerifyProgressEvent | null }
  | { state: 'done'; summary: VerifySummary }
  | { state: 'error'; text: string }

function newOperationId(): string {
  return `verify-${crypto.randomUUID()}`
}

function Findings({ title, findings }: { title: string; findings: VerifyFinding[] }) {
  if (findings.length === 0) return null
  return (
    <section aria-label={title}>
      <h4 className="font-semibold">{title}</h4>
      <ul className="mt-1 list-disc space-y-1 pl-5">
        {findings.map((finding) => (
          <li key={finding.objectHash}>
            <span className="break-all font-mono text-xs">{finding.path}</span>
            {finding.detail && `: ${finding.detail}`}
            {` (${finding.messagesAffected} archived ${finding.messagesAffected === 1 ? 'message' : 'messages'} affected)`}
          </li>
        ))}
      </ul>
    </section>
  )
}

/** The result of a check, with damaged and missing messages told apart. */
export function VerifyResult({ summary }: { summary: VerifySummary }) {
  const corrupt = summary.problems.filter((finding) => finding.problem === 'corrupt')
  const missing = summary.problems.filter((finding) => finding.problem === 'missing')
  const unreadable = summary.problems.filter((finding) => finding.problem === 'unreadable')
  if (summary.clean) {
    return (
      <Notice tone="info" role="status" title="Every stored message is intact">
        <p>
          {messages(summary.messagesChecked)} checked, {summary.messagesIntact} intact. Level: {levelText(summary.level)}.
        </p>
        {summary.orphans.length > 0 && (
          <p>
            {summary.orphans.length} message {summary.orphans.length === 1 ? 'file is' : 'files are'} not in the index yet,
            left by a backup that was cut short. They are harmless; the next backup takes them in.
          </p>
        )}
        {summary.foreignFiles.length > 0 && (
          <p>Other files were found among the messages and are not part of the archive: {summary.foreignFiles.join(', ')}.</p>
        )}
      </Notice>
    )
  }
  return (
    <Notice tone="danger" role="alert" title="Some stored messages are damaged or missing">
      <p>
        {summary.messagesIntact} of {summary.messagesChecked} checked messages are intact. {summary.corrupt} damaged,{' '}
        {summary.missing} missing
        {summary.unreadable > 0 && `, ${summary.unreadable} could not be read`}. {messages(summary.messagesAffected)} in the
        archive cannot be restored exactly.
      </p>
      <Findings title="Damaged: the file does not match its fingerprint" findings={corrupt} />
      <Findings title="Missing: the file is not there" findings={missing} />
      <Findings title="Could not be read" findings={unreadable} />
      {summary.indexProblems.length > 0 && (
        <section aria-label="Problems with the index">
          <h4 className="font-semibold">Problems with the index</h4>
          <ul className="mt-1 list-disc pl-5">
            {summary.indexProblems.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </section>
      )}
      <p>
        MailSave does not repair archives and has changed nothing. A later backup does not fetch these messages again,
        because the archive records them as stored. Keep a copy of this archive as it is, and restore the damaged files
        from another copy if you have one.
      </p>
    </Notice>
  )
}

/**
 * "Verify": reads every stored message of the archive and checks its
 * SHA-256 (V4, exact). Nothing is changed or repaired. Progress is real
 * counts, announced politely.
 */
export function VerifyPanel({ path, label }: { path: string; label: string }) {
  const api = useApi()
  const [check, setCheck] = useState<Check>({ state: 'idle' })

  const verify = async () => {
    const operationId = newOperationId()
    setCheck({ state: 'running', progress: null })
    const unlisten = await api.onVerifyProgress((event) => {
      if (event.operationId !== operationId) return
      setCheck((before) =>
        before.state === 'running' && (before.progress === null || before.progress.revision < event.revision)
          ? { state: 'running', progress: event }
          : before,
      )
    })
    try {
      setCheck({ state: 'done', summary: await api.verifyArchive(path, operationId) })
    } catch (reason) {
      setCheck({ state: 'error', text: describeError(toMailSaveError(reason)) })
    } finally {
      unlisten()
    }
  }

  return (
    <div className="flex flex-col gap-3">
      <div>
        <Button unavailable={check.state === 'running'} aria-label={`Verify ${label}`} onClick={() => void verify()}>
          {check.state === 'running' ? 'Verifying' : 'Verify'}
        </Button>
      </div>
      <div role="status" aria-live="polite" className="text-sm text-fg">
        {check.state === 'running' &&
          (check.progress
            ? `Checked ${check.progress.messagesChecked} of ${check.progress.messagesTotal} stored messages.`
            : 'Reading every stored message to check it. Nothing is changed.')}
      </div>
      {check.state === 'running' && check.progress && (
        <progress
          aria-label="Messages checked"
          className="h-2 w-full"
          max={Math.max(check.progress.messagesTotal, 1)}
          value={check.progress.messagesChecked}
        />
      )}
      {check.state === 'done' && <VerifyResult summary={check.summary} />}
      {check.state === 'error' && (
        <Notice tone="danger" role="alert" title="The archive could not be checked">
          <p>{check.text}</p>
        </Notice>
      )}
    </div>
  )
}
