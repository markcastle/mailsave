import { describe, expect, it } from 'vitest'
import type { MappingConflict, MigrationOutcome } from '../../api'
import { transfer } from '../../test/transferFixtures'
import { conflictText } from './RestorePlanReview'
import { directLines, endDetail, endTitle, stepText } from './migrationText'

describe('migration words', () => {
  it('says each step in a sentence, with real figures', () => {
    expect(stepText({ step: 'deliveringLeftover' })).toBe('Delivering what an earlier run fetched and had not delivered yet.')
    expect(stepText({ step: 'fetching', round: 2, budgetBytes: 2048 })).toBe('Round 2: fetching up to 2.0 KB from the source.')
    expect(stepText({ step: 'delivering', round: 2 })).toBe('Round 2: delivering to the destination.')
    expect(stepText({ step: 'removed', messages: 3, bytes: 300, keptMessages: 0 })).toBe(
      'Removed 3 messages from this computer after safe delivery.',
    )
    expect(stepText({ step: 'removed', messages: 3, bytes: 300, keptMessages: 1 })).toBe(
      'Removed 3 messages from this computer after safe delivery; 1 message kept until they are delivered.',
    )
  })

  it('names every ending, and never calls a stopped migration complete', () => {
    const done = transfer.migrationDirect
    const ends: [MigrationOutcome['end'], RegExp][] = [
      ['completed', /^The migration completed\.$/],
      ['completed_with_warnings', /completed with warnings/],
      ['stopped_at_source', /stopped while reading the source/],
      ['stopped_at_destination', /stopped while writing to the destination/],
      ['no_room', /too little free disk space/],
    ]
    for (const [end, words] of ends) expect(endTitle({ ...done, end })).toMatch(words)
    expect(endDetail(done)).toEqual([])
    expect(endDetail({ ...done, end: 'stopped_at_source', reason: 'The server refused the password.' })).toEqual([
      'The job is: completed.',
      'The server refused the password.',
      'Run the migration again to continue. Nothing is fetched or added twice.',
    ])
    expect(endDetail({ ...done, end: 'no_room', direct: { ...done.direct!, freeBytes: 1024, neededBytes: 4096 } })).toEqual([
      "The disk that holds MailSave's data has 1.0 KB free, and a round needs at least 4.0 KB.",
      'Free some space and run the migration again.',
    ])
  })

  it('says what is still on this computer and what could not be added', () => {
    const direct = transfer.migrationDirect.direct!
    const lines = directLines({
      ...transfer.migrationDirect,
      direct: { ...direct, keptMessages: 2, keptBytes: 200, delivered: { ...direct.delivered, failed: 1, unresolved: 1 } },
    })
    expect(lines).toContain("1 message could not be added and 1 message are uncertain. The restore's report lists them.")
    expect(lines.at(-1)).toMatch(/^2 messages \(200 bytes\) are still on this computer because they are not safely delivered/)
    expect(directLines(transfer.migrationViaArchive)).toEqual([])
  })

  it('says each kind of mapping conflict in its own words, and an unknown kind in the engine’s', () => {
    const conflict: MappingConflict = { kind: 'look_alike', folders: ['projects'], message: 'The engine says so.' }
    expect(conflictText(conflict)).toMatch(/^"projects": the destination already has, or would get, a folder whose name differs only/)
    for (const kind of [
      'name_contains_delimiter',
      'hierarchy_not_representable',
      'destination_not_selectable',
      'parent_cannot_hold_folders',
      'name_not_readable',
      'invalid_name',
      'unknown_source',
    ] as const) {
      expect(conflictText({ ...conflict, kind })).toMatch(/^"projects": /)
    }
    expect(conflictText({ ...conflict, kind: 'something_new' as MappingConflict['kind'] })).toBe('The engine says so.')
  })
})
