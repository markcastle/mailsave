import { useCallback, useEffect, useRef, useState } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type BackupProgress,
  type BackupReport,
  type JobSummary,
  type MailSaveError,
} from '../../api'
import { Button } from '../../components/Button'
import { Notice } from '../../components/Notice'
import { ProgressPanel } from './ProgressPanel'
import { ReportView } from './ReportView'
import { archiveName, canCancel, canPause, isActive, stateText, waitingText } from './jobText'

interface JobMonitorProps {
  jobId: string
  /** The job as the caller last saw it, shown until the shell answers. */
  initial?: JobSummary
}

type Report = { state: 'none' } | { state: 'loading' } | { state: 'ready'; report: BackupReport } | { state: 'missing'; error: MailSaveError }

/**
 * One job, live: its state in words (announced politely), its progress,
 * Pause, Cancel, Stop now and Resume as the state allows, and its report
 * once it has one. Events are hints; the job's own record, fetched when
 * the monitor opens, is the truth (spec section 12).
 */
export function JobMonitor({ jobId, initial }: JobMonitorProps) {
  const api = useApi()
  const [job, setJob] = useState<JobSummary | null>(initial ?? null)
  const [waiting, setWaiting] = useState<number | null>(null)
  const [progress, setProgress] = useState<BackupProgress | null>(null)
  const [runningHere, setRunningHere] = useState(false)
  const [report, setReport] = useState<Report>({ state: 'none' })
  const [notice, setNotice] = useState<{ tone: 'info' | 'warning' | 'danger'; text: string } | null>(null)
  const [busy, setBusy] = useState(false)
  const heard = useRef(false)
  const latest = useRef(0)

  const loadReport = useCallback(async () => {
    setReport({ state: 'loading' })
    try {
      setReport({ state: 'ready', report: await api.getReport(jobId) })
    } catch (reason) {
      setReport({ state: 'missing', error: toMailSaveError(reason) })
    }
  }, [api, jobId])

  useEffect(() => {
    let live = true
    const unlisten: (() => void)[] = []
    void (async () => {
      unlisten.push(
        await api.onJobState((event) => {
          if (event.job.id !== jobId) return
          heard.current = true
          setJob(event.job)
          setWaiting(event.waitingBehind)
        }),
        await api.onJobProgress((event) => {
          if (event.progress.jobId !== jobId || event.progress.revision < latest.current) return
          latest.current = event.progress.revision
          setProgress(event.progress)
        }),
        await api.onJobFinished((event) => {
          if (event.job.id !== jobId) return
          heard.current = true
          setJob(event.job)
          setWaiting(null)
          setRunningHere(false)
          // "Pausing..." and "Resumed..." are about a moment that has passed.
          setNotice((before) => (event.problem ? { tone: 'danger', text: event.problem } : before?.tone === 'info' ? null : before))
          if (event.hasReport) void loadReport()
          else setReport({ state: 'none' })
        }),
      )
      if (!live) unlisten.forEach((stop) => stop())
      try {
        const detail = await api.getJob(jobId)
        if (!live) return
        setRunningHere(detail.runningHere)
        if (!heard.current) {
          setJob(detail.job)
          if (!isActive(detail.job.state)) void loadReport()
        }
      } catch (reason) {
        if (live) setNotice({ tone: 'danger', text: describeError(toMailSaveError(reason)) })
      }
    })()
    return () => {
      live = false
      unlisten.forEach((stop) => stop())
    }
  }, [api, jobId, loadReport])

  const act = async (action: 'pause' | 'cancel' | 'stopNow' | 'resume') => {
    setBusy(true)
    setNotice(null)
    try {
      if (action === 'pause' || action === 'cancel') {
        const outcome = action === 'pause' ? await api.pauseJob(jobId) : await api.cancelJob(jobId)
        setJob(outcome.job)
        setNotice({
          tone: 'info',
          text: outcome.immediate
            ? action === 'cancel'
              ? 'The job is cancelled. What it copied stays in the archive.'
              : 'The job is paused.'
            : action === 'pause'
              ? 'Pausing after the message being copied. The archive stays consistent.'
              : 'Stopping after the message being copied. What was copied stays in the archive.',
        })
      } else if (action === 'stopNow') {
        await api.stopJobNow(jobId)
        setNotice({ tone: 'info', text: 'Stopping now, without waiting for the message in flight. Everything stored so far is kept.' })
      } else {
        const resumed = await api.resumeJob(jobId)
        setJob(resumed)
        setRunningHere(true)
        setProgress(null)
        latest.current = 0
        setReport({ state: 'none' })
        setNotice({ tone: 'info', text: 'Resumed. Only what the archive does not hold yet is fetched.' })
      }
    } catch (reason) {
      setNotice({ tone: 'danger', text: describeError(toMailSaveError(reason)) })
    } finally {
      setBusy(false)
    }
  }

  if (!job) {
    return (
      <div role="status" className="text-sm text-fg">
        {notice ? <p>{notice.text}</p> : <p>Loading the job.</p>}
      </div>
    )
  }

  const active = isActive(job.state)
  const stopping = job.state === 'pausing' || job.state === 'cancelling' || job.requested !== null
  return (
    <section aria-label={`Backup of ${job.accountName}`} className="flex flex-col gap-4">
      <div role="status" aria-live="polite" className="rounded-lg border border-line bg-surface px-4 py-3 text-sm">
        <p className="font-semibold text-fg">
          {stateText(job.state)}
          {job.requested === 'pause' && job.state === 'running' && ': pause asked for'}
          {job.requested === 'cancel' && job.state !== 'cancelled' && ': cancel asked for'}
        </p>
        {waiting !== null && job.state === 'queued' && <p className="mt-1 text-fg">{waitingText(waiting)}</p>}
        <p className="mt-1 text-muted-fg">
          {job.accountName} into {archiveName(job.archivePath)}
        </p>
        {job.errorMessage && !active && <p className="mt-1 text-fg">{job.errorMessage}</p>}
      </div>
      {progress && active && <ProgressPanel progress={progress} />}
      {notice && (
        <Notice tone={notice.tone} role={notice.tone === 'danger' ? 'alert' : 'status'}>
          <p>{notice.text}</p>
        </Notice>
      )}
      <div className="flex flex-wrap gap-3">
        {canPause(job.state) && !stopping && (
          <Button unavailable={busy} onClick={() => void act('pause')}>
            Pause
          </Button>
        )}
        {canCancel(job.state) && job.requested !== 'cancel' && job.state !== 'cancelling' && (
          <Button unavailable={busy} onClick={() => void act('cancel')} aria-describedby={`${jobId}-cancel-note`}>
            Cancel backup
          </Button>
        )}
        {runningHere && stopping && active && (
          <Button unavailable={busy} onClick={() => void act('stopNow')}>
            Stop now
          </Button>
        )}
        {job.resumable && !active && (
          <Button variant="primary" unavailable={busy} onClick={() => void act('resume')}>
            Resume
          </Button>
        )}
      </div>
      {canCancel(job.state) && (
        <p id={`${jobId}-cancel-note`} className="text-sm text-muted-fg">
          Pause and cancel take effect after the message being copied. Neither removes anything already in the archive.
        </p>
      )}
      {report.state === 'loading' && <p className="text-sm text-muted-fg">Loading the report.</p>}
      {report.state === 'missing' && (
        <p className="text-sm text-muted-fg">No report: {describeError(report.error)}</p>
      )}
      {report.state === 'ready' && <ReportView report={report.report} />}
    </section>
  )
}
