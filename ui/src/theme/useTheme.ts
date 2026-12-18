import { useEffect, useSyncExternalStore } from 'react'
import type { Theme } from '../api'
import { DARK_QUERY, applyTheme, resolveTheme, type ResolvedTheme } from './theme'

function darkQuery(): MediaQueryList | null {
  return typeof window.matchMedia === 'function' ? window.matchMedia(DARK_QUERY) : null
}

function subscribe(onChange: () => void): () => void {
  const query = darkQuery()
  query?.addEventListener('change', onChange)
  return () => query?.removeEventListener('change', onChange)
}

function systemIsDark(): boolean {
  return darkQuery()?.matches ?? false
}

/**
 * Applies `preference` to the document and keeps it in step with the
 * operating system while the preference is "system". Returns what is shown.
 */
export function useAppliedTheme(preference: Theme): ResolvedTheme {
  const dark = useSyncExternalStore(subscribe, systemIsDark)
  const resolved = resolveTheme(preference, dark)
  useEffect(() => applyTheme(document.documentElement, resolved), [resolved])
  return resolved
}
