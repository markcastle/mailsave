/** The screens reachable from the main navigation, in order. */
export const SCREENS = [
  { id: 'dashboard', label: 'Dashboard' },
  { id: 'accounts', label: 'Accounts' },
  { id: 'archives', label: 'Archives' },
  { id: 'restore', label: 'Restore' },
  { id: 'migrate', label: 'Migrate' },
  { id: 'jobs', label: 'Jobs' },
  { id: 'settings', label: 'Settings' },
] as const

/** One of the screens in `SCREENS`. */
export type ScreenId = (typeof SCREENS)[number]['id']
