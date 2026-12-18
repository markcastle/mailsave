import { useState } from 'react'
import { Accounts, Archives, Jobs } from '../screens/NotBuiltYet'
import { Dashboard } from '../screens/Dashboard'
import { SettingsScreen } from '../screens/settings/SettingsScreen'
import { SettingsProvider, useSettings } from '../settings/SettingsContext'
import { useAppliedTheme } from '../theme/useTheme'
import { UpdateBanner } from '../updates/UpdateBanner'
import { AppFrame } from './AppFrame'
import type { ScreenId } from './navigation'

function Screen({ id }: { id: ScreenId }) {
  switch (id) {
    case 'dashboard':
      return <Dashboard />
    case 'accounts':
      return <Accounts />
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
  return (
    <AppFrame current={screen} onNavigate={setScreen} banner={<UpdateBanner />}>
      <Screen id={screen} />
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
