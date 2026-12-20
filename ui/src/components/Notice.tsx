import type { ReactNode } from 'react'

type Tone = 'info' | 'warning' | 'danger'

const look: Record<Tone, string> = {
  info: 'border-line bg-banner text-fg',
  warning: 'border-warning-line bg-warning-bg text-warning-fg',
  danger: 'border-danger-line bg-danger-bg text-danger-fg',
}

/**
 * A boxed message. `alert` makes assistive technology announce it at once
 * (for errors); `status` announces it politely (for results and progress).
 */
export function Notice({
  tone = 'info',
  role,
  title,
  children,
}: {
  tone?: Tone
  role?: 'alert' | 'status'
  title?: string
  children: ReactNode
}) {
  return (
    <div role={role} className={`rounded-md border px-4 py-3 text-sm ${look[tone]}`}>
      {title && <p className="font-semibold">{title}</p>}
      <div className={title ? 'mt-1 space-y-2' : 'space-y-2'}>{children}</div>
    </div>
  )
}
