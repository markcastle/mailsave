import { useId } from 'react'

interface SwitchProps {
  label: string
  description: string
  checked: boolean
  onChange(checked: boolean): void
  /** Why it cannot be changed right now, shown under the description. */
  unavailableReason?: string | undefined
  busy?: boolean
}

/**
 * An on/off setting. A real `<button role="switch">`, so Space and Enter
 * toggle it and screen readers announce its state. The label and
 * description are tied to it with ARIA.
 */
export function Switch({ label, description, checked, onChange, unavailableReason, busy = false }: SwitchProps) {
  const id = useId()
  const unavailable = unavailableReason !== undefined
  return (
    <div className="flex items-start justify-between gap-6 py-3">
      <div className="min-w-0">
        <label id={`${id}-label`} htmlFor={id} className="text-sm font-medium text-fg">
          {label}
        </label>
        <p id={`${id}-description`} className="mt-0.5 text-sm text-muted-fg">
          {description}
          {unavailable && <span className="mt-1 block">{unavailableReason}</span>}
        </p>
      </div>
      <button
        id={id}
        type="button"
        role="switch"
        aria-checked={checked}
        aria-labelledby={`${id}-label`}
        aria-describedby={`${id}-description`}
        aria-disabled={unavailable || busy || undefined}
        aria-busy={busy || undefined}
        onClick={() => {
          if (!unavailable && !busy) onChange(!checked)
        }}
        className={`focus-ring relative mt-0.5 inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border-2 border-transparent transition-colors aria-disabled:cursor-not-allowed aria-disabled:opacity-60 ${
          checked ? 'bg-accent' : 'bg-switch-off'
        }`}
      >
        <span
          aria-hidden="true"
          className={`inline-block h-5 w-5 rounded-full bg-white shadow transition-transform ${
            checked ? 'translate-x-5' : 'translate-x-0'
          }`}
        />
      </button>
    </div>
  )
}
