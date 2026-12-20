import { useId, type InputHTMLAttributes } from 'react'

interface TextFieldProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'onChange' | 'value' | 'id'> {
  label: string
  value: string
  onChange(value: string): void
  /** Shown under the field and announced with it. */
  hint?: string | undefined
  /** Set when the value is not valid; the field is marked invalid and says why. */
  error?: string | undefined
}

/** A labelled text input with an optional hint and error, tied together with ARIA. */
export function TextField({ label, value, onChange, hint, error, className = '', ...rest }: TextFieldProps) {
  const id = useId()
  const described = [hint ? `${id}-hint` : null, error ? `${id}-error` : null].filter(Boolean).join(' ')
  return (
    <div className={className}>
      <label htmlFor={id} className="block text-sm font-medium text-fg">
        {label}
      </label>
      <input
        id={id}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        aria-invalid={error ? true : undefined}
        aria-describedby={described || undefined}
        className="focus-ring mt-1 block w-full rounded-md border border-line bg-surface px-3 py-2 text-sm text-fg aria-[invalid=true]:border-danger"
        {...rest}
      />
      {hint && (
        <p id={`${id}-hint`} className="mt-1 text-sm text-muted-fg">
          {hint}
        </p>
      )}
      {error && (
        <p id={`${id}-error`} className="mt-1 text-sm font-medium text-danger">
          {error}
        </p>
      )}
    </div>
  )
}
