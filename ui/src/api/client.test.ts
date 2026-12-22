import { describe, expect, it, vi } from 'vitest'
import { fakeTransport, shellError } from '../test/fakeTransport'
import { backup } from '../test/backupFixtures'
import { engine } from '../test/engineFixtures'
import { transfer } from '../test/transferFixtures'
import {
  createApi,
  INVENTORY_PROGRESS,
  JOB_FINISHED,
  JOB_PROGRESS,
  JOB_STATE,
  MIGRATION_STEP,
  RESTORE_PROGRESS,
  UPDATE_AVAILABLE,
  VERIFY_PROGRESS,
} from './client'
import { MailSaveError, describeError, toMailSaveError } from './errors'
import type { InventoryProgressEvent, UpdateAvailableEvent } from './types'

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

describe('createApi: accounts and folders', () => {
  it('calls the account commands by their exact names with camelCase arguments', async () => {
    const fake = fakeTransport(
      Object.fromEntries(
        [
          'list_security_profiles',
          'list_accounts',
          'save_account',
          'set_account_password',
          'remove_account',
          'test_account',
          'list_folders',
          'cancel_inventory',
          'inspect_certificate',
          'pin_certificate',
          'diagnose_account',
        ].map((command) => [command, () => ({})]),
      ),
    )
    const api = createApi(fake.transport)
    const form = engineForm()
    await api.listSecurityProfiles()
    await api.listAccounts()
    await api.saveAccount(form, 'pw')
    await api.setAccountPassword('id-1', 'pw2')
    await api.removeAccount('id-1')
    await api.testAccount('id-1')
    await api.listFolders('id-1')
    await api.listFolders('id-1', { inventory: true, operationId: 'count-1' })
    await api.cancelInventory('count-1')
    await api.inspectCertificate('id-1')
    await api.pinCertificate('id-1', 'AA:BB')
    await api.diagnoseAccount('id-1')
    expect(fake.calls).toEqual([
      { command: 'list_security_profiles', args: undefined },
      { command: 'list_accounts', args: undefined },
      { command: 'save_account', args: { form, password: 'pw' } },
      { command: 'set_account_password', args: { id: 'id-1', password: 'pw2' } },
      { command: 'remove_account', args: { id: 'id-1' } },
      { command: 'test_account', args: { id: 'id-1' } },
      { command: 'list_folders', args: { id: 'id-1', inventory: false, operationId: null } },
      { command: 'list_folders', args: { id: 'id-1', inventory: true, operationId: 'count-1' } },
      { command: 'cancel_inventory', args: { operationId: 'count-1' } },
      { command: 'inspect_certificate', args: { id: 'id-1' } },
      { command: 'pin_certificate', args: { id: 'id-1', fingerprint: 'AA:BB' } },
      { command: 'diagnose_account', args: { id: 'id-1' } },
    ])
  })

  it('passes on inventory progress events that match the contract and drops the rest', async () => {
    const fake = fakeTransport()
    const api = createApi(fake.transport)
    const handler = vi.fn<(event: InventoryProgressEvent) => void>()
    const unlisten = await api.onInventoryProgress(handler)
    fake.emit(INVENTORY_PROGRESS, engine.progressCounting)
    fake.emit(INVENTORY_PROGRESS, { operationId: 'x', revision: 1 })
    fake.emit(INVENTORY_PROGRESS, null)
    fake.emit(INVENTORY_PROGRESS, { ...engine.progressCounting, progress: { ...engine.progressCounting.progress, folder: null } })
    expect(handler).toHaveBeenCalledTimes(1)
    expect(handler).toHaveBeenCalledWith(engine.progressCounting)
    unlisten()
    expect(fake.listening(INVENTORY_PROGRESS)).toBe(0)
  })

  it('knows every error code the engine sends', () => {
    for (const error of [
      engine.errorAcknowledgementRequired,
      engine.errorCredentialStoreUnavailable,
      engine.errorCertificateChanged,
      engine.errorInvalidAccount,
      engine.errorAccountNotFound,
    ]) {
      expect(toMailSaveError(error).code).toBe(error.code)
    }
  })
})

function engineForm() {
  return {
    id: null,
    displayName: 'A',
    emailLabel: null,
    host: 'h',
    port: 993,
    security: 'strict' as const,
    connection: 'implicit_tls' as const,
    keepPinnedCertificate: true,
    riskAccepted: false,
    username: 'u',
    passwordStorage: 'credential_store' as const,
  }
}

describe('createApi: backups, jobs and archives', () => {
  it('calls the backup commands by their exact names with camelCase arguments', async () => {
    const commands = [
      'plan_backup',
      'start_backup',
      'resume_job',
      'pause_job',
      'cancel_job',
      'stop_job_now',
      'list_jobs',
      'get_job',
      'get_report',
      'export_report',
      'choose_folder',
      'list_archives',
      'inspect_archive',
      'verify_archive',
    ]
    const fake = fakeTransport(Object.fromEntries(commands.map((command) => [command, () => ({})])))
    const api = createApi(fake.transport)
    const form = { accountId: 'a-1', archive: { kind: 'existing' as const, path: '/a.mailarc' }, folders: null }
    await api.planBackup(form)
    await api.startBackup('p-1')
    await api.resumeJob('j-1')
    await api.pauseJob('j-1')
    await api.cancelJob('j-1')
    await api.stopJobNow('j-1')
    await api.listJobs()
    await api.getJob('j-1')
    await api.getReport('j-1')
    await api.exportReport('j-1', 'csv')
    await api.chooseFolder('new_archive_parent')
    await api.listArchives()
    await api.inspectArchive('/a.mailarc')
    await api.verifyArchive('/a.mailarc', 'verify-1')
    expect(fake.calls).toEqual([
      { command: 'plan_backup', args: { form } },
      { command: 'start_backup', args: { planId: 'p-1' } },
      { command: 'resume_job', args: { jobId: 'j-1' } },
      { command: 'pause_job', args: { jobId: 'j-1' } },
      { command: 'cancel_job', args: { jobId: 'j-1' } },
      { command: 'stop_job_now', args: { jobId: 'j-1' } },
      { command: 'list_jobs', args: undefined },
      { command: 'get_job', args: { jobId: 'j-1' } },
      { command: 'get_report', args: { jobId: 'j-1' } },
      { command: 'export_report', args: { jobId: 'j-1', format: 'csv' } },
      { command: 'choose_folder', args: { purpose: 'new_archive_parent' } },
      { command: 'list_archives', args: undefined },
      { command: 'inspect_archive', args: { path: '/a.mailarc' } },
      { command: 'verify_archive', args: { path: '/a.mailarc', operationId: 'verify-1' } },
    ])
  })

  it('passes on job and verification events that match the contract and drops the rest', async () => {
    const fake = fakeTransport()
    const api = createApi(fake.transport)
    const state = vi.fn<(event: unknown) => void>()
    const progress = vi.fn<(event: unknown) => void>()
    const finished = vi.fn<(event: unknown) => void>()
    const verify = vi.fn<(event: unknown) => void>()
    const stops = [
      await api.onJobState(state),
      await api.onJobProgress(progress),
      await api.onJobFinished(finished),
      await api.onVerifyProgress(verify),
    ]
    for (const bad of [null, 'x', { revision: 1 }, { revision: 1, job: { id: 1 } }]) {
      for (const event of [JOB_STATE, JOB_PROGRESS, JOB_FINISHED, VERIFY_PROGRESS]) fake.emit(event, bad)
    }
    fake.emit(JOB_STATE, { ...backup.eventStateRunning, waitingBehind: 'soon' })
    fake.emit(JOB_PROGRESS, { revision: 1, progress: { jobId: 'x', revision: 1, phase: 'copying' } })
    fake.emit(JOB_STATE, backup.eventStateWaiting)
    fake.emit(JOB_PROGRESS, backup.eventProgressFinished)
    fake.emit(JOB_FINISHED, backup.eventFinished)
    fake.emit(VERIFY_PROGRESS, backup.verifyProgressDone)
    expect(state.mock.calls).toEqual([[backup.eventStateWaiting]])
    expect(progress.mock.calls).toEqual([[backup.eventProgressFinished]])
    expect(finished.mock.calls).toEqual([[backup.eventFinished]])
    expect(verify.mock.calls).toEqual([[backup.verifyProgressDone]])
    stops.forEach((stop) => stop())
    for (const event of [JOB_STATE, JOB_PROGRESS, JOB_FINISHED, VERIFY_PROGRESS]) expect(fake.listening(event)).toBe(0)
  })

  it('knows every error code the backup commands send', () => {
    for (const error of [
      backup.errorFileExists,
      backup.errorJobStateConflict,
      backup.errorPauseQueued,
      backup.errorPlanExpired,
      backup.errorNotAnArchive,
      backup.errorStopNowNotHere,
    ]) {
      expect(toMailSaveError(error).code).toBe(error.code)
    }
  })
})

describe('createApi: restore and migration', () => {
  it('calls the restore and migration commands by their exact names with camelCase arguments', async () => {
    const commands = ['plan_restore', 'start_restore', 'get_restore_report', 'plan_migration', 'run_migration']
    const fake = fakeTransport(Object.fromEntries(commands.map((command) => [command, () => ({})])))
    const api = createApi(fake.transport)
    const mapping = {
      root: null,
      rules: [],
      useRoles: true,
      includeTrash: false,
      includeJunk: false,
      includeDeleted: false,
      onlyPresent: false,
      syncFlags: false,
    }
    const restore = { archivePath: '/a.mailarc', archivedAccount: null, destinationAccountId: 'a-2', folders: null, mapping }
    const migration = {
      sourceAccountId: 'a-1',
      destinationAccountId: 'a-2',
      route: { mode: 'direct' as const, startOver: false },
      folders: ['INBOX'],
      mapping,
    }
    await api.planRestore(restore)
    await api.startRestore('p-1')
    await api.getRestoreReport('j-1')
    await api.planMigration(migration)
    await api.runMigration(migration, 'migration-1')
    expect(fake.calls).toEqual([
      { command: 'plan_restore', args: { form: restore } },
      { command: 'start_restore', args: { planId: 'p-1' } },
      { command: 'get_restore_report', args: { jobId: 'j-1' } },
      { command: 'plan_migration', args: { form: migration } },
      { command: 'run_migration', args: { form: migration, operationId: 'migration-1' } },
    ])
  })

  it('passes on restore progress and migration steps that match the contract and drops the rest', async () => {
    const fake = fakeTransport()
    const api = createApi(fake.transport)
    const progress = vi.fn<(event: unknown) => void>()
    const step = vi.fn<(event: unknown) => void>()
    const stops = [await api.onRestoreProgress(progress), await api.onMigrationStep(step)]
    for (const bad of [null, 'x', { revision: 1 }, { revision: 1, progress: { jobId: 'x', revision: 1, phase: 'copying' } }]) {
      fake.emit(RESTORE_PROGRESS, bad)
      fake.emit(MIGRATION_STEP, bad)
    }
    fake.emit(MIGRATION_STEP, { ...transfer.eventMigrationStep, step: 'delivering' })
    fake.emit(MIGRATION_STEP, { ...transfer.eventMigrationStep, operationId: 7 })
    fake.emit(RESTORE_PROGRESS, transfer.eventRestoreProgress)
    fake.emit(MIGRATION_STEP, transfer.eventMigrationStep)
    expect(progress.mock.calls).toEqual([[transfer.eventRestoreProgress]])
    expect(step.mock.calls).toEqual([[transfer.eventMigrationStep]])
    stops.forEach((stop) => stop())
    expect(fake.listening(RESTORE_PROGRESS) + fake.listening(MIGRATION_STEP)).toBe(0)
  })
})
