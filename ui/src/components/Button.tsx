import type { ButtonHTMLAttributes, ReactNode } from 'react'

type Variant = 'primary' | 'secondary' | 'link'

const look: Record<Variant, string> = {
  primary:
    'rounded-md bg-accent px-3.5 py-2 text-sm font-medium text-white hover:bg-accent-strong aria-disabled:bg-muted aria-disabled:text-muted-fg',
  secondary:
    'rounded-md border border-line bg-surface px-3.5 py-2 text-sm font-medium text-fg hover:bg-surface-raised aria-disabled:text-muted-fg',
  link: 'rounded-sm text-sm font-medium text-link underline underline-offset-2 hover:no-underline',
}

interface ButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'disabled'> {
  variant?: Variant
  /**
   * The action exists but cannot be used now. Unlike `disabled`, the
   * button stays in the tab order so keyboard and screen reader users can
   * reach it and hear why (point `aria-describedby` at the reason).
   */
  unavailable?: boolean
  children: ReactNode
}

/** A button. Always `type="button"` unless told otherwise, so it never submits a form by accident. */
export function Button({ variant = 'secondary', unavailable = false, className = '', onClick, type, ...rest }: ButtonProps) {
  return (
    <button
      type={type === 'submit' ? 'submit' : 'button'}
      aria-disabled={unavailable || undefined}
      className={`focus-ring cursor-pointer aria-disabled:cursor-not-allowed ${look[variant]} ${className}`}
      onClick={unavailable ? (event) => event.preventDefault() : onClick}
      {...rest}
    />
  )
}
