import { describe, expect, it } from 'vitest'
import { formatBytes, formatTime, lastTestText, phaseName, problemText, roleText } from './format'

describe('account formatting', () => {
  it('writes sizes as people read them', () => {
    expect(formatBytes(1)).toBe('1 byte')
    expect(formatBytes(1023)).toBe('1023 bytes')
    expect(formatBytes(1536)).toBe('1.5 KB')
    expect(formatBytes(5 * 1024 * 1024)).toBe('5.0 MB')
    expect(formatBytes(3 * 1024 ** 5)).toBe('3072.0 TB')
  })

  it('writes times in UTC and keeps text it does not recognise', () => {
    expect(formatTime('2026-12-19T10:00:00Z')).toBe('2026-12-19 10:00 UTC')
    expect(formatTime('soon')).toBe('soon')
  })

  it('describes the last test, including one without a failed phase', () => {
    expect(lastTestText(null)).toBe('Not tested yet')
    expect(lastTestText({ testedAt: '2026-12-19T10:00:00Z', succeeded: false, failedPhase: null })).toBe(
      'Failed, 2026-12-19 10:00 UTC',
    )
  })

  it('keeps codes it does not know readable', () => {
    expect(phaseName('quantum')).toBe('quantum')
    expect(problemText('new_problem')).toBe('It failed the check (new_problem).')
    expect(roleText(null, null)).toBeNull()
    expect(roleText('archive', 'xlist')).toBe('Archive')
  })
})
