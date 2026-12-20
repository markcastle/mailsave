import { useState } from 'react'
import { AccountsScreen } from '../screens/accounts/AccountsScreen'
import { Archives, Jobs } from '../screens/NotBuiltYet'
import { Dashboard } from '../screens/Dashboard'
import { SettingsScreen } from '../screens/settings/SettingsScreen'
import { SettingsProvider, useSettings } from '../settings/SettingsContext'
import { useAppliedTheme } from '../theme/useTheme'
import { UpdateBanner } from '../updates/UpdateBanner'
import { AppFrame } from './AppFrame'
import type { ScreenId } from './navigation'

interface ScreenProps {
  id: ScreenId
  addAccount: boolean
  go(screen: ScreenId, options?: { addAccount?: boolean }): void
}

function Screen({ id, addAccount, go }: ScreenProps) {
  switch (id) {
    case 'dashboard':
      return <Dashboard onAddAccount={() => go('accounts', { addAccount: true })} onOpenAccounts={() => go('accounts')} />
    case 'accounts':
      return <AccountsScreen startWithAdd={addAccount} />
    case 'archives':
      return <Archives />
    case 'jobs':
      return <Jobs />
    case 'settings':
      return <SettingsScreen />
  }
}

function Shell() {
  const { state } = useSettings()
  useAppliedTheme(state.status === 'ready' ? state.settings.theme : 'system')
  const [screen, setScreen] = useState<ScreenId>('dashboard')
  const [addAccount, setAddAccount] = useState(false)
  const go = (next: ScreenId, options?: { addAccount?: boolean }) => {
    setAddAccount(options?.addAccount ?? false)
    setScreen(next)
  }
  return (
    <AppFrame current={screen} onNavigate={(next) => go(next)} banner={<UpdateBanner />}>
      {/* A new key per visit, so the screen starts fresh each time. */}
      <Screen key={`${screen}-${addAccount}`} id={screen} addAccount={addAccount} go={go} />
    </AppFrame>
  )
}

/** The whole window. Needs an `ApiProvider` above it. */
export function App() {
  return (
    <SettingsProvider>
      <Shell />
    </SettingsProvider>
  )
}
