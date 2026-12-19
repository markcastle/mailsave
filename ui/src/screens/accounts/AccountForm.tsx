import { useEffect, useId, useRef, useState, type FormEvent } from 'react'
import {
  describeError,
  toMailSaveError,
  useApi,
  type AccountForm as AccountFormRequest,
  type AccountSummary,
  type ConnectionChoice,
  type MailSaveError,
  type ProfileOption,
  type SecurityChoice,
} from '../../api'
import { Button } from '../../components/Button'
import { Dialog } from '../../components/Dialog'
import { Notice } from '../../components/Notice'
import { TextField } from '../../components/TextField'
import { choiceOf } from './format'

interface AccountFormProps {
  /** The account to change, or absent to add one. */
  account?: AccountSummary | undefined
  /** A profile to start on, when a connection test suggested it. Never applied without the person. */
  preset?: SecurityChoice | undefined
  profiles: ProfileOption[]
  onSaved(account: AccountSummary, warnings: string[]): void
  onCancel(): void
}

type Errors = Partial<Record<'displayName' | 'host' | 'port' | 'username' | 'password', string>>

/** The usual port for a profile and connection type (AC-2). */
export function defaultPort(security: SecurityChoice, connection: ConnectionChoice): number {
  return security === 'plaintext' || connection === 'starttls' ? 143 : 993
}

function validate(fields: {
  displayName: string
  host: string
  port: string
  username: string
  password: string
  needsPassword: boolean
}): Errors {
  const errors: Errors = {}
  if (!fields.displayName.trim()) errors.displayName = 'Enter a name for the account.'
  if (!fields.host.trim()) errors.host = "Enter the mail server's name or address."
  else if (/\s/.test(fields.host.trim())) errors.host = 'A server name has no spaces.'
  const port = Number(fields.port)
  if (!/^\d+$/.test(fields.port) || port < 1 || port > 65535) errors.port = 'Enter a port from 1 to 65535.'
  if (!fields.username.trim()) errors.username = 'Enter the user name you sign in with.'
  if (fields.needsPassword && !fields.password)
    errors.password = 'Enter the password, or choose not to save it.'
  return errors
}

/**
 * Add or edit an account. The password field is write-only: it starts
 * empty, is sent once, and is cleared from the window's memory as soon as
 * the shell has answered. Choosing Legacy TLS or Plaintext opens a separate
 * acknowledgement step with the engine's own words for what is exposed
 * (SEC-5); nothing weak is chosen without it.
 */
export function AccountForm({ account, preset, profiles, onSaved, onCancel }: AccountFormProps) {
  const api = useApi()
  const id = useId()
  const current = account ? choiceOf(account) : 'strict'
  const startSecurity = preset ?? current
  const startConnection: ConnectionChoice = account?.transport === 'starttls' ? 'starttls' : 'implicit_tls'
  const [displayName, setDisplayName] = useState(account?.displayName ?? '')
  const [emailLabel, setEmailLabel] = useState(account?.emailLabel ?? '')
  const [host, setHost] = useState(account?.host ?? '')
  const [security, setSecurity] = useState<SecurityChoice>(current)
  const [connection, setConnection] = useState<ConnectionChoice>(startConnection)
  const [port, setPort] = useState(String(account?.port ?? defaultPort(current, startConnection)))
  const [username, setUsername] = useState(account?.username ?? '')
  const [password, setPassword] = useState('')
  const [doNotSave, setDoNotSave] = useState(account?.secretStorage === 'session_only')
  const [keepPin, setKeepPin] = useState(true)
  const [acknowledged, setAcknowledged] = useState<SecurityChoice | null>(null)
  const [asking, setAsking] = useState<SecurityChoice | null>(
    startSecurity !== current && startSecurity !== 'strict' ? startSecurity : null,
  )
  const [errors, setErrors] = useState<Errors>({})
  const [saving, setSaving] = useState(false)
  const [failure, setFailure] = useState<MailSaveError | null>(null)
  const summary = useRef<HTMLDivElement>(null)
  // Counts refused submits, so the error summary takes focus after each.
  const [refused, setRefused] = useState(0)
  useEffect(() => {
    if (refused > 0) summary.current?.focus()
  }, [refused])

  const editing = account !== undefined
  const pinned = account?.pinnedFingerprint ?? null
  const option = (choice: SecurityChoice) => profiles.find((profile) => profile.choice === choice)
  const name = (choice: SecurityChoice) => option(choice)?.name ?? choice

  const moveTo = (nextSecurity: SecurityChoice, nextConnection: ConnectionChoice) => {
    // The port follows the profile while it is still the usual one (AC-2).
    if (port === '' || Number(port) === defaultPort(security, connection)) {
      setPort(String(defaultPort(nextSecurity, nextConnection)))
    }
    setSecurity(nextSecurity)
    setConnection(nextConnection)
  }

  const choose = (choice: SecurityChoice) => {
    const weak = option(choice)?.weak ?? choice !== 'strict'
    if (weak && choice !== current && acknowledged !== choice) {
      setAsking(choice)
      return
    }
    moveTo(choice, connection)
  }

  const submit = async (storage: 'credential_store' | 'session_only') => {
    const sessionOnly = storage === 'session_only'
    const found = validate({
      displayName,
      host,
      port,
      username,
      password,
      needsPassword: !editing && !sessionOnly,
    })
    setErrors(found)
    if (Object.keys(found).length > 0) {
      setRefused((count) => count + 1)
      return
    }
    const form: AccountFormRequest = {
      id: account?.id ?? null,
      displayName: displayName.trim(),
      emailLabel: emailLabel.trim() || null,
      host: host.trim(),
      port: Number(port),
      security,
      connection,
      keepPinnedCertificate: keepPin,
      riskAccepted: acknowledged === security,
      username: username.trim(),
      passwordStorage: storage,
    }
    setSaving(true)
    setFailure(null)
    try {
      const saved = await api.saveAccount(form, password || null)
      setPassword('')
      onSaved(saved.account, saved.warnings)
    } catch (reason) {
      const error = toMailSaveError(reason)
      // The password is kept only while the person decides what to do
      // about a locked credential store; any other answer clears it.
      if (error.code !== 'credentialStoreUnavailable') setPassword('')
      setFailure(error)
    } finally {
      setSaving(false)
    }
  }

  const onSubmit = (event: FormEvent) => {
    event.preventDefault()
    void submit(doNotSave ? 'session_only' : 'credential_store')
  }

  const errorList = Object.values(errors)
  const asked = asking ? option(asking) : undefined

  return (
    <section aria-labelledby={`${id}-heading`}>
      <h2 id={`${id}-heading`} className="text-lg font-semibold text-fg">
        {editing ? `Edit ${account.displayName}` : 'Add an account'}
      </h2>
      <form noValidate onSubmit={onSubmit} className="mt-4 flex flex-col gap-5">
        {errorList.length > 0 && (
          <div ref={summary} tabIndex={-1} className="outline-none">
            <Notice tone="danger" role="alert" title="Some details need attention">
              <ul className="list-disc pl-5">
                {errorList.map((text) => (
                  <li key={text}>{text}</li>
                ))}
              </ul>
            </Notice>
          </div>
        )}
        <TextField label="Name" value={displayName} onChange={setDisplayName} hint="What the account is called in lists." error={errors.displayName} />
        <TextField label="Server" value={host} onChange={setHost} autoComplete="off" spellCheck={false} hint="For example imap.example.com." error={errors.host} />

        <fieldset>
          <legend className="text-sm font-medium text-fg">Security</legend>
          <div className="mt-2 flex flex-col gap-2">
            {profiles.map((profile) => (
              <label key={profile.choice} className="flex items-start gap-2 text-sm text-fg">
                <input
                  type="radio"
                  name={`${id}-security`}
                  className="focus-ring mt-0.5"
                  checked={security === profile.choice}
                  onChange={() => choose(profile.choice)}
                />
                <span>
                  {profile.name}
                  {profile.choice === 'strict' && <span className="text-muted-fg"> (recommended)</span>}
                  {profile.weak && <span className="text-muted-fg"> (weak: needs your agreement)</span>}
                </span>
              </label>
            ))}
          </div>
          {option(security)?.weak && (
            <div className="mt-3">
              <Notice tone={security === 'plaintext' ? 'danger' : 'warning'} title={`${name(security)} is weak`}>
                <p>{option(security)?.exposure}</p>
              </Notice>
            </div>
          )}
          {pinned && security !== 'plaintext' && (
            <label className="mt-3 flex items-start gap-2 text-sm text-fg">
              <input type="checkbox" className="focus-ring mt-0.5" checked={keepPin} onChange={(event) => setKeepPin(event.target.checked)} />
              <span>Keep the pinned certificate</span>
            </label>
          )}
        </fieldset>

        {security !== 'plaintext' && (
          <fieldset>
            <legend className="text-sm font-medium text-fg">Connection type</legend>
            <div className="mt-2 flex flex-col gap-2">
              <label className="flex items-start gap-2 text-sm text-fg">
                <input type="radio" name={`${id}-connection`} className="focus-ring mt-0.5" checked={connection === 'implicit_tls'} onChange={() => moveTo(security, 'implicit_tls')} />
                <span>Encrypted from the start (implicit TLS, usually port 993)</span>
              </label>
              <label className="flex items-start gap-2 text-sm text-fg">
                <input type="radio" name={`${id}-connection`} className="focus-ring mt-0.5" checked={connection === 'starttls'} onChange={() => moveTo(security, 'starttls')} />
                <span>STARTTLS, required (usually port 143)</span>
              </label>
            </div>
          </fieldset>
        )}

        <TextField label="Port" value={port} onChange={setPort} inputMode="numeric" className="max-w-40" error={errors.port} />
        <TextField label="User name" value={username} onChange={setUsername} autoComplete="username" spellCheck={false} error={errors.username} />
        <TextField label="Email address (optional)" value={emailLabel} onChange={setEmailLabel} hint="Shown next to the account; only a label." />

        <fieldset>
          <legend className="text-sm font-medium text-fg">Sign-in</legend>
          <div className="mt-2 flex flex-col gap-2">
            <label className="flex items-start gap-2 text-sm text-fg">
              <input type="radio" name={`${id}-auth`} className="focus-ring mt-0.5" checked readOnly />
              <span>With a password</span>
            </label>
            <label className="flex items-start gap-2 text-sm text-muted-fg">
              <input type="radio" name={`${id}-auth`} className="mt-0.5" disabled aria-describedby={`${id}-microsoft`} />
              <span>With Microsoft 365 sign-in</span>
            </label>
            <p id={`${id}-microsoft`} className="pl-6 text-sm text-muted-fg">
              Microsoft 365 sign-in arrives in a later version.
            </p>
          </div>
        </fieldset>

        <TextField
          label="Password"
          type="password"
          value={password}
          onChange={setPassword}
          autoComplete="new-password"
          hint={editing ? 'Leave empty to keep the password you gave before.' : undefined}
          error={errors.password}
        />
        <label className="flex items-start gap-2 text-sm text-fg">
          <input type="checkbox" className="focus-ring mt-0.5" checked={doNotSave} onChange={(event) => setDoNotSave(event.target.checked)} aria-describedby={`${id}-session`} />
          <span>Do not save the password</span>
        </label>
        <p id={`${id}-session`} className="-mt-3 pl-6 text-sm text-muted-fg">
          MailSave then keeps it only until it closes, and asks for it again next time.
        </p>

        {failure && failure.code === 'credentialStoreUnavailable' ? (
          <Notice tone="warning" role="alert" title="The password could not be saved">
            <p>{failure.message}</p>
            <p>Nothing was saved yet. You can keep the password only until MailSave closes instead.</p>
            <div className="flex flex-wrap gap-3 pt-1">
              <Button variant="primary" onClick={() => void submit('session_only')}>
                Keep the password only until MailSave closes
              </Button>
              <Button
                onClick={() => {
                  setPassword('')
                  setFailure(null)
                }}
              >
                Not now
              </Button>
            </div>
          </Notice>
        ) : (
          failure && (
            <Notice tone="danger" role="alert" title="The account was not saved">
              <p>{describeError(failure)}</p>
            </Notice>
          )
        )}

        <div className="flex flex-wrap gap-3">
          <Button type="submit" variant="primary" unavailable={saving} aria-busy={saving || undefined}>
            {saving ? 'Saving' : editing ? 'Save changes' : 'Add account'}
          </Button>
          <Button onClick={onCancel}>Cancel</Button>
        </div>
      </form>

      {asking && asked && (
        <Dialog
          title={`Use ${asked.name} for this account?`}
          onClose={() => setAsking(null)}
          initialFocus="[data-keep]"
          actions={
            <>
              <Button data-keep onClick={() => setAsking(null)}>
                Keep {name(security)}
              </Button>
              <Button
                variant="primary"
                onClick={() => {
                  setAcknowledged(asking)
                  moveTo(asking, connection)
                  setAsking(null)
                }}
              >
                I understand, use {asked.name}
              </Button>
            </>
          }
        >
          <p>{asked.exposure}</p>
          <p>The account will show a warning badge for as long as it uses this profile.</p>
        </Dialog>
      )}
    </section>
  )
}
