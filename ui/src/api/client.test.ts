import { describe, expect, it, vi } from 'vitest'
import { fakeTransport, shellError } from '../test/fakeTransport'
import { createApi, UPDATE_AVAILABLE } from './client'
import { MailSaveError, describeError, toMailSaveError } from './errors'
import type { UpdateAvailableEvent } from './types'

const EVENT: UpdateAvailableEvent = {
  id: '0.2.0',
  revision: 1,
  currentVersion: '0.1.0',
  installRoute: 'inApp',
  update: { version: '0.2.0', notesUrl: 'https://github.com/markcastle/mailsave/releases/tag/v0.2.0', publishedAt: null },
}

describe('createApi', () => {
  it('calls each Rust command by its exact name with camelCase arguments', async () => {
    const fake = fakeTransport({
      app_info: () => ({}),
      get_settings: () => ({}),
      update_settings: () => ({}),
      check_update: () => ({}),
      install_update: () => ({ state: 'installing', version: '0.2.0' }),
      open_release_notes: () => undefined,
    })
    const api = createApi(fake.transport)
    await api.appInfo()
    await api.getSettings()
    await api.updateSettings({ autoUpdate: true })
    await api.checkUpdate()
    await api.installUpdate()
    await api.installUpdate({ pauseFirst: true })
    await api.openReleaseNotes('0.2.0')
    expect(fake.calls).toEqual([
      { command: 'app_info', args: undefined },
      { command: 'get_settings', args: undefined },
      { command: 'update_settings', args: { change: { autoUpdate: true } } },
      { command: 'check_update', args: undefined },
      { command: 'install_update', args: { pauseFirst: false } },
      { command: 'install_update', args: { pauseFirst: true } },
      { command: 'open_release_notes', args: { version: '0.2.0' } },
    ])
  })

  it('turns a shell error into a MailSaveError with every contract field', async () => {
    const fake = fakeTransport({
      check_update: () => Promise.reject(shellError('updateCheckFailed', 'The feed did not answer.', 'Try later.')),
    })
    const error = await createApi(fake.transport).checkUpdate().catch((e: unknown) => e)
    expect(error).toBeInstanceOf(MailSaveError)
    expect(error).toMatchObject({
      code: 'updateCheckFailed',
      message: 'The feed did not answer.',
      retryable: true,
      suggestedAction: 'Try later.',
    })
  })

  it('keeps the text of an unshaped failure instead of hiding it', async () => {
    const fake = fakeTransport({ get_settings: () => Promise.reject('command get_settings not allowed') })
    const error = await createApi(fake.transport).getSettings().catch((e: unknown) => e)
    expect(error).toMatchObject({ code: 'unexpected', retryable: false })
    expect((error as Error).message).toContain('command get_settings not allowed')
  })

  it('passes on well-formed update events and drops malformed ones', async () => {
    const fake = fakeTransport()
    const handler = vi.fn<(event: UpdateAvailableEvent) => void>()
    const stop = await createApi(fake.transport).onUpdateAvailable(handler)
    fake.emit(UPDATE_AVAILABLE, { id: 'x' })
    fake.emit(UPDATE_AVAILABLE, null)
    fake.emit(UPDATE_AVAILABLE, EVENT)
    expect(handler).toHaveBeenCalledTimes(1)
    expect(handler).toHaveBeenCalledWith(EVENT)
    stop()
    expect(fake.listening(UPDATE_AVAILABLE)).toBe(0)
  })
})

describe('errors', () => {
  it('leaves a MailSaveError as it is', () => {
    const error = toMailSaveError(shellError('invalidRequest', 'Bad.'))
    expect(toMailSaveError(error)).toBe(error)
  })

  it('treats an unknown code as unexpected rather than trusting it', () => {
    expect(toMailSaveError(shellError('somethingNew', 'Hm.')).code).toBe('unexpected')
    expect(toMailSaveError(new Error('boom')).message).toContain('boom')
    expect(toMailSaveError(42).message).toContain('Unknown error')
  })

  it('describes an error with its next step when there is one', () => {
    expect(describeError(toMailSaveError(shellError('updateCheckFailed', 'No answer.', 'Try later.')))).toBe(
      'No answer. Try later.',
    )
    expect(describeError(toMailSaveError(shellError('alreadyUpToDate', 'Up to date.')))).toBe('Up to date.')
  })
})
