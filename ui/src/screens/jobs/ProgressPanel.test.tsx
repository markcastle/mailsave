import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { backup, copyingProgress } from '../../test/backupFixtures'
import { ProgressPanel, phaseText } from './ProgressPanel'

function value(label: string): string | null | undefined {
  return screen.getByText(label).nextElementSibling?.textContent
}

describe('ProgressPanel', () => {
  it('shows each count on its own, with the estimate labelled (UI-1, UI-2)', () => {
    render(<ProgressPanel progress={copyingProgress()} />)
    expect(screen.getByText('Copying folder 2 of 3: Sent.')).toBeInTheDocument()
    expect(value('Found on the server')).toBe('4')
    expect(value('Copied into the archive')).toBe('3 (297 bytes)')
    expect(value('Already in the archive')).toBe('0')
    expect(value('Could not be copied')).toBe('0')
    expect(value('Left for the next run')).toBe('0')
    expect(value('Still to do (estimate)')).toBe('1 message')
    expect(screen.getByText(/About 392 bytes expected in all, from the sizes the server announced/)).toBeInTheDocument()
    const bar = screen.getByRole('progressbar', { name: 'Messages handled' })
    expect(bar).toHaveAttribute('max', '4')
    expect(bar).toHaveAttribute('value', '3')
  })

  it('gives no rate or time left until the engine says they mean something (UI-3)', () => {
    const { rerender } = render(<ProgressPanel progress={copyingProgress()} />)
    expect(screen.queryByText(/a second/)).not.toBeInTheDocument()
    expect(screen.queryByText(/left\./)).not.toBeInTheDocument()
    rerender(<ProgressPanel progress={copyingProgress({ bytesPerSecond: 2048, secondsRemaining: 45 })} />)
    expect(screen.getByText(/2\.0 KB a second\. about 45 seconds left\./)).toBeInTheDocument()
    rerender(<ProgressPanel progress={copyingProgress({ bytesPerSecond: 2048, secondsRemaining: 600 })} />)
    expect(screen.getByText(/about 10 minutes left/)).toBeInTheDocument()
    rerender(<ProgressPanel progress={copyingProgress({ bytesPerSecond: 2048, secondsRemaining: 7200 })} />)
    expect(screen.getByText(/about 2 hours left/)).toBeInTheDocument()
    rerender(<ProgressPanel progress={copyingProgress({ bytesPerSecond: 1, secondsRemaining: 1 })} />)
    expect(screen.getByText(/about 1 second left/)).toBeInTheDocument()
  })

  it('marks failures and fills the bar when finished', () => {
    const failing = copyingProgress({ messages: { ...copyingProgress().messages, failed: 2 } })
    const { rerender } = render(<ProgressPanel progress={failing} />)
    expect(screen.getByText('Could not be copied').nextElementSibling).toHaveClass('text-danger')
    rerender(<ProgressPanel progress={{ ...backup.eventProgressFinished.progress, totalsAreEstimates: false }} />)
    expect(screen.getByText('Finished: 3 of 3 folders handled.')).toBeInTheDocument()
    expect(screen.getByText('Still to do')).toBeInTheDocument()
    const bar = screen.getByRole('progressbar')
    expect(bar.getAttribute('value')).toBe(bar.getAttribute('max'))
  })

  it('words every phase', () => {
    const progress = copyingProgress()
    expect(phaseText({ ...progress, phase: 'connecting' })).toBe('Connecting to the server.')
    expect(phaseText({ ...progress, phase: 'verifying' })).toContain('Reading back every message')
    expect(phaseText({ ...progress, currentFolder: null })).toBe('Copying. 1 of 3 folders done.')
    expect(phaseText({ ...progress, phase: 'new' })).toBe('new')
  })
})
