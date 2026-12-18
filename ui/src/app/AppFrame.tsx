import { useEffect, useRef, type ReactNode } from 'react'
import { SCREENS, type ScreenId } from './navigation'

interface AppFrameProps {
  current: ScreenId
  onNavigate(screen: ScreenId): void
  banner?: ReactNode
  children: ReactNode
}

/**
 * The window's frame: a skip link, the navigation down the side, an
 * optional banner, and the current screen. Moving to another screen puts
 * keyboard focus on its content, so screen reader users hear where they are.
 */
export function AppFrame({ current, onNavigate, banner, children }: AppFrameProps) {
  const main = useRef<HTMLElement>(null)
  const shown = useRef(current)

  useEffect(() => {
    // Only on a change of screen, never on first load.
    if (shown.current === current) return
    shown.current = current
    main.current?.focus()
  }, [current])

  return (
    <div className="flex h-screen bg-canvas text-fg">
      <a
        href="#content"
        className="focus-ring sr-only rounded-md bg-surface px-3 py-2 text-sm focus:not-sr-only focus:absolute focus:left-2 focus:top-2 focus:z-10"
      >
        Skip to content
      </a>
      <nav aria-label="Main" className="flex w-56 shrink-0 flex-col border-r border-line bg-surface px-3 py-5">
        <p className="px-3 pb-5 text-base font-semibold tracking-tight">MailSave</p>
        <ul className="flex flex-col gap-1">
          {SCREENS.map((screen) => (
            <li key={screen.id}>
              <button
                type="button"
                aria-current={screen.id === current ? 'page' : undefined}
                onClick={() => onNavigate(screen.id)}
                className="focus-ring w-full cursor-pointer rounded-md px-3 py-2 text-left text-sm text-muted-fg hover:bg-surface-raised hover:text-fg aria-[current=page]:bg-selected aria-[current=page]:font-medium aria-[current=page]:text-fg"
              >
                {screen.label}
              </button>
            </li>
          ))}
        </ul>
      </nav>
      <div className="flex min-w-0 flex-1 flex-col">
        {banner}
        <main id="content" ref={main} tabIndex={-1} className="flex-1 overflow-y-auto px-8 py-7 outline-none">
          <div className="mx-auto max-w-3xl">{children}</div>
        </main>
      </div>
    </div>
  )
}
