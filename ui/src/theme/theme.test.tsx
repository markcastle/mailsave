import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { App } from '../app/App'
import { renderWithShell } from '../test/render'
import { applyTheme, resolveTheme } from './theme'
import { useAppliedTheme } from './useTheme'

type Listener = (event: { matches: boolean }) => void

/** A stand-in for the OS dark-mode query that a test can flip. */
function systemDarkMode(initial: boolean) {
  let matches = initial
  const listeners = new Set<Listener>()
  vi.stubGlobal('matchMedia', (query: string) => ({
    media: query,
    get matches() {
      return matches
    },
    addEventListener: (_: string, l: Listener) => listeners.add(l),
    removeEventListener: (_: string, l: Listener) => listeners.delete(l),
  }))
  return {
    set(dark: boolean) {
      matches = dark
      for (const l of listeners) l({ matches: dark })
    },
  }
}

afterEach(() => vi.unstubAllGlobals())

describe('resolveTheme', () => {
  it('uses the choice, or the system when the choice is system', () => {
    expect(resolveTheme('light', true)).toBe('light')
    expect(resolveTheme('dark', false)).toBe('dark')
    expect(resolveTheme('system', true)).toBe('dark')
    expect(resolveTheme('system', false)).toBe('light')
  })

  it('applies the dark class and colour scheme', () => {
    const root = document.createElement('html')
    applyTheme(root, 'dark')
    expect(root.classList.contains('dark')).toBe(true)
    expect(root.style.colorScheme).toBe('dark')
    applyTheme(root, 'light')
    expect(root.classList.contains('dark')).toBe(false)
  })
})

function Probe({ preference }: { preference: 'light' | 'dark' | 'system' }) {
  return <span>{useAppliedTheme(preference)}</span>
}

describe('useAppliedTheme', () => {
  it('follows the operating system while set to system', () => {
    const system = systemDarkMode(false)
    render(<Probe preference="system" />)
    expect(screen.getByText('light')).toBeInTheDocument()
    act(() => system.set(true))
    expect(screen.getByText('dark')).toBeInTheDocument()
    expect(document.documentElement).toHaveClass('dark')
  })

  it('ignores the operating system once a theme is chosen', () => {
    const system = systemDarkMode(true)
    render(<Probe preference="light" />)
    act(() => system.set(true))
    expect(screen.getByText('light')).toBeInTheDocument()
    expect(document.documentElement).not.toHaveClass('dark')
  })

  it('works where the browser has no matchMedia', () => {
    vi.stubGlobal('matchMedia', undefined)
    render(<Probe preference="system" />)
    expect(screen.getByText('light')).toBeInTheDocument()
  })
})

describe('the theme switch in Settings', () => {
  it('saves the choice and changes the window straight away', async () => {
    systemDarkMode(false)
    const user = userEvent.setup()
    const shell = renderWithShell(<App />)
    await user.click(await screen.findByRole('button', { name: 'Settings' }))
    const dark = await screen.findByRole('radio', { name: 'Dark' })
    expect(screen.getByRole('radio', { name: 'System' })).toBeChecked()

    await user.click(dark)

    expect(await screen.findByRole('radio', { name: 'Dark' })).toBeChecked()
    expect(document.documentElement).toHaveClass('dark')
    expect(shell.calls).toContainEqual({ command: 'update_settings', args: { change: { theme: 'dark' } } })
  })

  it('keeps the old choice and says so when the shell cannot save', async () => {
    systemDarkMode(false)
    const user = userEvent.setup()
    renderWithShell(<App />, {
      update_settings: () =>
        Promise.reject({
          code: 'settingsNotSaved',
          message: 'MailSave could not save your settings.',
          retryable: true,
          suggestedAction: 'Check that your user folder has free space and try again.',
          correlationId: 'c',
        }),
    })
    await user.click(await screen.findByRole('button', { name: 'Settings' }))
    await user.click(await screen.findByRole('radio', { name: 'Light' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('could not save your settings')
    expect(screen.getByRole('radio', { name: 'System' })).toBeChecked()
  })

  it('is reachable and changeable from the keyboard', async () => {
    systemDarkMode(false)
    const user = userEvent.setup()
    renderWithShell(<App />)
    await user.click(await screen.findByRole('button', { name: 'Settings' }))
    const system = await screen.findByRole('radio', { name: 'System' })
    system.focus()
    await user.keyboard('{ArrowUp}')
    expect(await screen.findByRole('radio', { name: 'Dark' })).toBeChecked()
  })
})
