import type { Theme } from '../api'

/** The colours actually on screen once "system" is resolved. */
export type ResolvedTheme = 'light' | 'dark'

/** The media query the operating system's dark mode answers. */
export const DARK_QUERY = '(prefers-color-scheme: dark)'

/** Pure: what to show for a preference, given whether the OS is dark. */
export function resolveTheme(preference: Theme, systemIsDark: boolean): ResolvedTheme {
  if (preference === 'system') return systemIsDark ? 'dark' : 'light'
  return preference
}

/**
 * Puts a resolved theme on the page: the `dark` class Tailwind keys off,
 * and `color-scheme` so form controls and scroll bars match.
 */
export function applyTheme(root: HTMLElement, theme: ResolvedTheme): void {
  root.classList.toggle('dark', theme === 'dark')
  root.style.colorScheme = theme
}
