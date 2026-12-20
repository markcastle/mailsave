import { useEffect, useId, useRef, type ReactNode } from 'react'

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'

interface DialogProps {
  title: string
  /** Called on Escape, and by the dialog's own cancel button. */
  onClose(): void
  children: ReactNode
  /** The buttons along the bottom. */
  actions: ReactNode
  /** CSS selector of the element to focus first; the first focusable one if absent. */
  initialFocus?: string
}

/**
 * A modal dialog. Focus moves into it when it opens, Tab and Shift+Tab stay
 * inside it, Escape closes it, and focus goes back to where it was when it
 * closes. The title names it for assistive technology, and the body
 * describes it.
 */
export function Dialog({ title, onClose, children, actions, initialFocus }: DialogProps) {
  const id = useId()
  const box = useRef<HTMLDivElement>(null)
  // Read once, when the dialog opens.
  const firstFocus = useRef(initialFocus ?? FOCUSABLE)

  const close = useRef(onClose)
  useEffect(() => {
    close.current = onClose
  }, [onClose])

  useEffect(() => {
    const element = box.current
    if (!element) return
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null
    const first = element.querySelector<HTMLElement>(firstFocus.current)
    ;(first ?? element).focus()

    // Escape closes; Tab and Shift+Tab go round inside the dialog.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation()
        close.current()
        return
      }
      if (event.key !== 'Tab') return
      const items = [...element.querySelectorAll<HTMLElement>(FOCUSABLE)]
      const head = items[0]
      const tail = items[items.length - 1]
      if (!head || !tail) return
      if (event.shiftKey && document.activeElement === head) {
        event.preventDefault()
        tail.focus()
      } else if (!event.shiftKey && document.activeElement === tail) {
        event.preventDefault()
        head.focus()
      }
    }
    element.addEventListener('keydown', onKeyDown)
    return () => {
      element.removeEventListener('keydown', onKeyDown)
      if (before?.isConnected) before.focus()
    }
  }, [])

  return (
    <div className="fixed inset-0 z-20 flex items-center justify-center bg-black/50 p-4">
      <div
        ref={box}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        aria-describedby={`${id}-body`}
        tabIndex={-1}
        className="max-h-full w-full max-w-lg overflow-y-auto rounded-lg border border-line bg-surface p-6 shadow-xl outline-none"
      >
        <h2 id={`${id}-title`} className="text-lg font-semibold text-fg">
          {title}
        </h2>
        <div id={`${id}-body`} className="mt-3 space-y-3 text-sm text-fg">
          {children}
        </div>
        <div className="mt-6 flex flex-wrap justify-end gap-3">{actions}</div>
      </div>
    </div>
  )
}
