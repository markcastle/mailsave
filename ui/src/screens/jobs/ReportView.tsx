import { useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type BackupFolderReport,
  type BackupReport,
  type MessageNote,
  type ReportFormat,
} from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { CommandsLine } from '../accounts/ConnectionTest'
import { ProfileBadge } from '../accounts/ProfileBadge'
import { formatBytes, formatTime } from '../accounts/format'
import { outcomeText, verificationText } from './jobText'

/** A folder's ending in words. */
function folderState(folder: BackupFolderReport): string {
  switch (folder.state) {
    case 'completed':
      return 'Done'
    case 'failed':
      return 'Failed'
    case 'stopped':
      return 'Stopped part way'
    case 'skipped':
      return 'Skipped'
    case 'not_reached':
      return 'Not reached'
    default:
      return folder.state
  }
}

function FolderTable({ report }: { report: BackupReport }) {
  return (
    <div className="overflow-x-auto rounded-lg border border-line bg-surface">
      <table className="w-full text-left text-sm">
        <caption className="sr-only">Messages per folder</caption>
        <thead className="border-b border-line text-muted-fg">
          <tr>
            <th scope="col" className="px-3 py-2 font-medium">Folder</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Found</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Copied</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Already there</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Failed</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Gone</th>
            <th scope="col" className="px-3 py-2 text-right font-medium">Next run</th>
            <th scope="col" className="px-3 py-2 font-medium">Result</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-line">
          {report.folders.map((folder) => (
            <tr key={folder.wireNameHex}>
              <th scope="row" className="px-3 py-2 font-medium text-fg">
                {folder.displayName}
              </th>
              <td className="px-3 py-2 text-right">{folder.counts.discovered}</td>
              <td className="px-3 py-2 text-right">{folder.counts.stored}</td>
              <td className="px-3 py-2 text-right">{folder.counts.alreadyPresent + folder.counts.rebound}</td>
              <td className={`px-3 py-2 text-right ${folder.counts.failed > 0 ? 'font-semibold text-danger' : ''}`}>
                {folder.counts.failed}
              </td>
              <td className="px-3 py-2 text-right">{folder.counts.vanished}</td>
              <td className="px-3 py-2 text-right">{folder.counts.skipped}</td>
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
            <td className="px-3 py-2 text-right">{report.totals.discovered}</td>
            <td className="px-3 py-2 text-right">{report.totals.stored}</td>
            <td className="px-3 py-2 text-right">{report.totals.alreadyPresent + report.totals.rebound}</td>
            <td className="px-3 py-2 text-right">{report.totals.failed}</td>
            <td className="px-3 py-2 text-right">{report.totals.vanished}</td>
            <td className="px-3 py-2 text-right">{report.totals.skipped}</td>
            <td className="px-3 py-2">{formatBytes(report.totals.bytesStored)} copied</td>
          </tr>
        </tfoot>
      </table>
    </div>
  )
}

function NoteList({ title, notes, notListed }: { title: string; notes: MessageNote[]; notListed: number }) {
  if (notes.length === 0 && notListed === 0) return null
  return (
    <section aria-label={title} className="text-sm">
      <h4 className="font-semibold text-fg">{title}</h4>
      <ul className="mt-1 list-disc space-y-1 pl-5">
        {notes.map((note) => (
          <li key={`${note.folder}-${note.uid}-${note.code}`}>
            {note.folder}, message {note.uid}: {note.reason}
            {note.announcedBytes !== null && ` (the server announced ${formatBytes(note.announcedBytes)})`}
          </li>
        ))}
      </ul>
      {notListed > 0 && <p className="mt-1">{notListed} more are not listed here; the exported report has the counts.</p>}
    </section>
  )
}

/**
 * A backup's report: the outcome, per-folder counts, every failure, the
 * verification level actually reached, the commands sent and the advice.
 * Nothing is left out to make it look better; and it can be saved as JSON
 * or CSV (J-5) through the system's save dialog.
 */
export function ReportView({ report }: { report: BackupReport }) {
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

  const problems = report.failures.length + report.failuresNotListed
  return (
    <section aria-label="Report" className="flex flex-col gap-4">
      <h3 className="text-base font-semibold text-fg">{outcomeText(report)}</h3>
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
        <dt className="text-muted-fg">Account</dt>
        <dd className="text-fg">
          {report.account.name} ({report.account.username} at {report.account.host}:{report.account.port})
        </dd>
        <dt className="text-muted-fg">Archive</dt>
        <dd className="break-all text-fg">{report.archivePath}</dd>
        <dt className="text-muted-fg">Ran</dt>
        <dd className="text-fg">
          {formatTime(report.startedAt)} to {formatTime(report.finishedAt)}
        </dd>
        <dt className="text-muted-fg">Security</dt>
        <dd className="text-fg">
          <ProfileBadge profile={report.securityProfile} />
        </dd>
        <dt className="text-muted-fg">Verification</dt>
        <dd className="text-fg">{verificationText(report.verification)}</dd>
      </dl>
      {!report.archiveComplete && (
        <Notice tone="warning">
          <p>
            The archive is incomplete: this run did not read every folder in full. Everything in it is real and can be
            restored; run the backup again to fetch the rest.
          </p>
        </Notice>
      )}
      {report.recommendations.length > 0 && (
        <Notice tone="warning" title="Advice">
          {report.recommendations.map((line) => (
            <p key={line}>{line}</p>
          ))}
        </Notice>
      )}
      <FolderTable report={report} />
      {problems > 0 && (
        <Notice tone="danger" title={`${problems} ${problems === 1 ? 'message' : 'messages'} could not be copied`}>
          <p>They are not in the archive. The next backup tries them again.</p>
        </Notice>
      )}
      <NoteList title="Messages that could not be copied" notes={report.failures} notListed={report.failuresNotListed} />
      <NoteList
        title="Messages that were gone from the server before they were copied"
        notes={report.vanished}
        notListed={report.vanishedNotListed}
      />
      {report.verification && report.verification.problems.length > 0 && (
        <Notice tone="danger" role="alert" title="Messages that did not match when read back">
          <ul className="list-disc pl-5">
            {report.verification.problems.map((problem) => (
              <li key={problem.objectHash}>
                {problem.folder}: {problem.problem} ({problem.objectHash.slice(0, 12)})
              </li>
            ))}
          </ul>
        </Notice>
      )}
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
      <CommandsLine commands={report.commands} />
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
