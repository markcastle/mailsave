import type { SecurityProfileId } from '../../api'

const BADGES: Record<SecurityProfileId, { text: string; tone: 'plain' | 'warning' | 'danger' }> = {
  strict: { text: 'Strict', tone: 'plain' },
  pinned: { text: 'Pinned certificate', tone: 'plain' },
  legacy_tls: { text: 'Legacy TLS: weak encryption', tone: 'warning' },
  legacy_tls_pinned: { text: 'Legacy TLS, pinned certificate: weak encryption', tone: 'warning' },
  plaintext: { text: 'Plaintext: not encrypted', tone: 'danger' },
}

const look = {
  plain: 'border-line bg-surface-raised text-fg',
  warning: 'border-warning-line bg-warning-bg text-warning-fg',
  danger: 'border-danger-line bg-danger-bg text-danger-fg',
}

/**
 * An account's security profile. Weak profiles get a warning badge that
 * stays for as long as the account uses them (SEC-5). The words carry the
 * meaning; the colour only repeats it.
 */
export function ProfileBadge({ profile }: { profile: string }) {
  const badge = BADGES[profile as SecurityProfileId] ?? { text: profile, tone: 'plain' as const }
  return (
    <span
      className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-xs font-semibold ${look[badge.tone]}`}
    >
      {badge.tone !== 'plain' && <span aria-hidden="true">!</span>}
      <span>
        {badge.tone !== 'plain' && <span className="sr-only">Warning: </span>}
        {badge.text}
      </span>
    </span>
  )
}
