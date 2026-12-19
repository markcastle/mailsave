import type { AccountSummary, LastTestSummary, SecurityChoice } from '../../api'

/** The phases of a connection test as people call them (AC-3). */
const PHASES: Record<string, string> = {
  dns: 'finding the server',
  tcp: 'connecting',
  tls: 'securing the connection',
  greeting: "reading the server's greeting",
  capabilities: "reading the server's capabilities",
  authentication: 'signing in',
  folder_listing: 'listing folders',
}

/** A phase identifier as words; the identifier itself if it is new. */
export function phaseName(phase: string): string {
  return PHASES[phase] ?? phase
}

/** A time from Rust (RFC 3339, UTC) as "2026-12-19 10:00 UTC". */
export function formatTime(iso: string): string {
  const match = /^(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2})/.exec(iso)
  return match ? `${match[1]} ${match[2]} UTC` : iso
}

/** A byte count as people read it. */
export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} ${bytes === 1 ? 'byte' : 'bytes'}`
  const units = ['KB', 'MB', 'GB', 'TB']
  let value = bytes / 1024
  let unit = 0
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024
    unit += 1
  }
  return `${value.toFixed(1)} ${units[unit]}`
}

/** "1 message" or "3 messages". */
export function messages(count: number): string {
  return `${count} ${count === 1 ? 'message' : 'messages'}`
}

/** The last connection test in one line. */
export function lastTestText(test: LastTestSummary | null): string {
  if (!test) return 'Not tested yet'
  const when = formatTime(test.testedAt)
  if (test.succeeded) return `Passed, ${when}`
  return test.failedPhase ? `Failed while ${phaseName(test.failedPhase)}, ${when}` : `Failed, ${when}`
}

/** The form's profile choice for an account's current profile. */
export function choiceOf(account: AccountSummary): SecurityChoice {
  switch (account.securityProfile) {
    case 'legacy_tls':
    case 'legacy_tls_pinned':
      return 'legacy_tls'
    case 'plaintext':
      return 'plaintext'
    default:
      return 'strict'
  }
}

/** Why a certificate failed its check, for each `certificateProblems` code. */
const PROBLEMS: Record<string, string> = {
  self_signed: 'It is signed by itself, not by an authority this computer trusts.',
  unknown_issuer: 'It was issued by an authority this computer does not trust.',
  expired: 'It has expired.',
  not_yet_valid: 'It is not valid yet.',
  host_name_mismatch: 'It was issued for a different server name.',
  obsolete_algorithm: 'It uses an obsolete signature algorithm or a short key.',
  validity_too_long: 'It is valid for longer than this operating system accepts.',
  other: 'It failed the check for another reason.',
}

/** A certificate problem code as a sentence. */
export function problemText(code: string): string {
  return PROBLEMS[code] ?? `It failed the check (${code}).`
}

/** A folder role and where it came from, as words. */
export function roleText(role: string | null, source: string | null): string | null {
  if (!role) return null
  const name = role.charAt(0).toUpperCase() + role.slice(1)
  return source === 'name_heuristic' ? `${name}, guessed from the name` : name
}
