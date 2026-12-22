import { useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type ReportFormat,
  type RestoreFolderReport,
  type RestoreNote,
  type RestoreReport,
} from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { ProfileBadge } from '../accounts/ProfileBadge'
import { formatBytes, formatTime } from '../accounts/format'
import { storeName } from './jobText'

/** The report's outcome in words. */
export function restoreOutcomeText(report: RestoreReport): string {
  switch (report.outcome) {
    case 'completed':
      return 'The restore completed.'
    case 'completed_with_warnings':
      return 'The restore completed with warnings. Read them below.'
    case 'paused':
      return 'The restore is paused. What was added stays; resume it to add the rest.'
    case 'cancelled':
      return 'The restore was cancelled. What it added stays at the destination.'
    case 'interrupted':
      return 'MailSave ended while this restore ran. What it added is on record and is not added again.'
    case 'needs_attention':
      return 'The restore stopped for something only you can settle.'
    case 'failed':
      return 'The restore failed.'
    default:
      return `The restore ended: ${report.outcome}.`
  }
}

/** A folder's ending in words. */
function folderState(folder: RestoreFolderReport): string {
  switch (folder.state) {
    case 'completed':
      return 'Done'
    case 'failed':
      return 'Failed'
    case 'stopped':
      return 'Stopped part way'
    case 'not_reached':
      return 'Not reached'
    default:
      return folder.state
  }
}

function FolderTable({ report }: { report: RestoreReport }) {
  return (
    <div className="overflow-x-auto rounded-lg border border-line bg-surface">
      <table className="w-full text-left text-sm">
        <caption className="sr-only">Messages per folder</caption>
        <thead className="border-b border-line text-muted-fg">
          <tr>
            <th scope="col" className="px-3 py-2 font-medium">Folder</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">In scope</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Added</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Already there</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Failed</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Uncertain</th>
            <th scope="col" className="px-3 py-2 font-medium">Result</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-line">
          {report.folders.map((folder) => (
            <tr key={folder.destinationWireNameHex}>
              <th scope="row" className="px-3 py-2 font-medium text-fg">
                {folder.destinationDisplayName}
                {folder.sourceDisplayName !== folder.destinationDisplayName && (
                  <span className="block font-normal text-muted-fg">from {folder.sourceDisplayName}</span>
                )}
                {folder.created && <span className="block font-normal text-muted-fg">created by this restore</span>}
              </th>
              <td className="px-3 py-2 text-right">{folder.counts.inScope}</td>
              <td className="px-3 py-2 text-right">{folder.counts.added}</td>
              <td className="px-3 py-2 text-right">{folder.counts.alreadyRestored + folder.counts.matchedExisting}</td>
              <td className={`px-3 py-2 text-right ${folder.counts.failed > 0 ? 'font-semibold text-danger' : ''}`}>
                {folder.counts.failed}
              </td>
              <td className={`px-3 py-2 text-right ${folder.counts.unresolved > 0 ? 'font-semibold text-danger' : ''}`}>
                {folder.counts.unresolved}
              </td>
              <td className="px-3 py-2">
                {folderState(folder)}
                {folder.error && <span className="block text-muted-fg">{folder.error}</span>}
              </td>
            </tr>
          ))}
        </tbody>
        <tfoot className="border-t border-line font-medium">
          <tr>
            <th scope="row" className="px-3 py-2">
              All folders
            </th>
            <td className="px-3 py-2 text-right">{report.totals.inScope}</td>
            <td className="px-3 py-2 text-right">{report.totals.added}</td>
            <td className="px-3 py-2 text-right">{report.totals.alreadyRestored + report.totals.matchedExisting}</td>
            <td className="px-3 py-2 text-right">{report.totals.failed}</td>
            <td className="px-3 py-2 text-right">{report.totals.unresolved}</td>
            <td className="px-3 py-2">{formatBytes(report.totals.bytesAdded)} added</td>
          </tr>
        </tfoot>
      </table>
    </div>
  )
}

function NoteList({ title, notes, notListed }: { title: string; notes: RestoreNote[]; notListed: number }) {
  if (notes.length === 0 && notListed === 0) return null
  return (
    <section aria-label={title} className="text-sm">
      <h4 className="font-semibold text-fg">{title}</h4>
      <ul className="mt-1 list-disc space-y-1 pl-5">
        {notes.map((note) => (
          <li key={`${note.folder}-${note.archiveUid}-${note.code}`}>
            {note.folder}, archived message {note.archiveUid}: {note.reason}
          </li>
        ))}
      </ul>
      {notListed > 0 && <p className="mt-1">{notListed} more are not listed here; the exported report has the counts.</p>}
    </section>
  )
}

/** The commands a restore sent, with the destination rule's check (A22). */
function DestinationCommandsLine({ report }: { report: RestoreReport }) {
  const commands = report.commands
  if (!commands.withinDestinationRule) {
    return (
      <Notice tone="danger" role="alert" title="MailSave sent a command a restore must never send">
        <p>This is a bug in MailSave and has been stopped: {commands.violations.join(', ')}. Please report it.</p>
      </Notice>
    )
  }
  const sent = commands.sent.map((entry) => (entry.count > 1 ? `${entry.command} x${entry.count}` : entry.command))
  return (
    <p className="text-sm text-muted-fg">
      Commands sent: {sent.join(', ') || 'none'}. A restore only reads, creates folders and adds messages
      {report.totals.flagsUpdated > 0 ? ', and sets marks on messages it added itself' : ''}; nothing at the
      destination was deleted or overwritten.
    </p>
  )
}

/**
 * A restore's report: the outcome, per-folder counts, every message that
 * could not be added or is uncertain, the verification level actually
 * reached in the engine's own words (never more, UI-4), the commands sent
 * and the warnings. It can be saved as JSON or CSV (J-5).
 */
export function RestoreReportView({ report }: { report: RestoreReport }) {
  const api = useApi()
  const [saved, setSaved] = useState<{ tone: 'info' | 'danger'; text: string } | null>(null)
  const [saving, setSaving] = useState(false)

  const save = async (format: ReportFormat) => {
    setSaving(true)
    setSaved(null)
    try {
      const exported = await api.exportReport(report.jobId, format)
      setSaved(
        exported
          ? { tone: 'info', text: `Saved the report as ${format.toUpperCase()} to ${exported.path}.` }
          : { tone: 'info', text: 'Not saved: no file was chosen.' },
      )
    } catch (reason) {
      setSaved({ tone: 'danger', text: describeError(toMailSaveError(reason)) })
    } finally {
      setSaving(false)
    }
  }

  const failed = report.failures.length + report.failuresNotListed
  const uncertain = report.unresolved.length + report.unresolvedNotListed
  return (
    <section aria-label="Report" className="flex flex-col gap-4">
      <h3 className="text-base font-semibold text-fg">{restoreOutcomeText(report)}</h3>
      {report.error && (
        <Notice tone="danger" role="alert" title="Why it stopped">
          <p>{report.error.message}</p>
          <p>
            <span className="font-medium">What you can do: </span>
            {report.error.remedy}
          </p>
        </Notice>
      )}
      <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
        <dt className="text-muted-fg">From</dt>
        <dd className="break-all text-fg">
          {report.source.name} ({report.source.username} at {report.source.host}), in {storeName(report.archivePath)}
        </dd>
        <dt className="text-muted-fg">Into</dt>
        <dd className="text-fg">
          {report.destination.name} ({report.destination.username} at {report.destination.host}:{report.destination.port})
        </dd>
        <dt className="text-muted-fg">Ran</dt>
        <dd className="text-fg">
          {formatTime(report.startedAt)} to {formatTime(report.finishedAt)}
        </dd>
        <dt className="text-muted-fg">Security</dt>
        <dd className="text-fg">
          <ProfileBadge profile={report.destination.securityProfile} />
        </dd>
        <dt className="text-muted-fg">Verification</dt>
        <dd className="text-fg">{report.verification.summary}</dd>
      </dl>
      <FolderTable report={report} />
      {failed > 0 && (
        <Notice tone="danger" title={`${failed} ${failed === 1 ? 'message' : 'messages'} could not be added`}>
          <p>They are not at the destination. Running the restore again tries them again.</p>
        </Notice>
      )}
      {uncertain > 0 && (
        <Notice tone="danger" title={`${uncertain} ${uncertain === 1 ? 'message is' : 'messages are'} uncertain`}>
          <p>
            MailSave could not tell whether the destination took them, and did not send them again on a guess. Running
            the restore again looks for each one first.
          </p>
        </Notice>
      )}
      <NoteList title="Messages that could not be added" notes={report.failures} notListed={report.failuresNotListed} />
      <NoteList title="Messages that are uncertain" notes={report.unresolved} notListed={report.unresolvedNotListed} />
      {report.warnings.length > 0 && (
        <Notice tone="warning" title="Warnings">
          {report.warnings.map((line) => (
            <p key={line}>{line}</p>
          ))}
        </Notice>
      )}
      {report.quirks.length > 0 && (
        <p className="text-sm text-muted-fg">
          Server oddities handled: {report.quirks.map((quirk) => `${quirk.kind} (${quirk.count})`).join(', ')}.
        </p>
      )}
      <DestinationCommandsLine report={report} />
      <div className="flex flex-wrap gap-3">
        <Button unavailable={saving} onClick={() => void save('json')}>
          Export report as JSON
        </Button>
        <Button unavailable={saving} onClick={() => void save('csv')}>
          Export report as CSV
        </Button>
      </div>
      <div role="status" className="text-sm">
        {saved && <p className={saved.tone === 'danger' ? 'font-medium text-danger' : 'text-fg'}>{saved.text}</p>}
      </div>
    </section>
  )
}
