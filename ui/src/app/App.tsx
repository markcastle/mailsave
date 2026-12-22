import { useState } from 'react'
import { AccountsScreen } from '../screens/accounts/AccountsScreen'
import { ArchivesScreen } from '../screens/archives/ArchivesScreen'
import { Dashboard } from '../screens/Dashboard'
import { JobsScreen } from '../screens/jobs/JobsScreen'
import { SettingsScreen } from '../screens/settings/SettingsScreen'
import { MigrateScreen, RestoreScreen } from '../screens/transfer/TransferScreens'
import { SettingsProvider, useSettings } from '../settings/SettingsContext'
import { useAppliedTheme } from '../theme/useTheme'
import { UpdateBanner } from '../updates/UpdateBanner'
import { AppFrame } from './AppFrame'
import type { ScreenId } from './navigation'

/** Where a screen should start, when another screen sends the person there. */
interface Entry {
  addAccount?: boolean
  backup?: boolean
  /** The archive the Restore screen starts with. */
  archivePath?: string
}

interface ScreenProps {
  id: ScreenId
  entry: Entry
  go(screen: ScreenId, entry?: Entry): void
}

function Screen({ id, entry, go }: ScreenProps) {
  switch (id) {
    case 'dashboard':
      return (
        <Dashboard
          onAddAccount={() => go('accounts', { addAccount: true })}
          onOpenAccounts={() => go('accounts')}
          onBackUp={() => go('accounts', { backup: true })}
          onMigrate={() => go('migrate')}
          onRestore={() => go('restore')}
          onOpenJobs={() => go('jobs')}
        />
      )
    case 'accounts':
      return <AccountsScreen startWithAdd={entry.addAccount ?? false} chooseForBackup={entry.backup ?? false} />
    case 'archives':
      return <ArchivesScreen onRestore={(archivePath) => go('restore', { archivePath })} />
    case 'restore':
      return <RestoreScreen archivePath={entry.archivePath} onAddAccount={() => go('accounts', { addAccount: true })} />
    case 'migrate':
      return <MigrateScreen onAddAccount={() => go('accounts', { addAccount: true })} />
    case 'jobs':
      return <JobsScreen />
    case 'settings':
      return <SettingsScreen />
  }
}

function Shell() {
  const { state } = useSettings()
  useAppliedTheme(state.status === 'ready' ? state.settings.theme : 'system')
  const [screen, setScreen] = useState<ScreenId>('dashboard')
  const [entry, setEntry] = useState<Entry>({})
  const go = (next: ScreenId, options: Entry = {}) => {
    setEntry(options)
    setScreen(next)
  }
  return (
    <AppFrame current={screen} onNavigate={(next) => go(next)} banner={<UpdateBanner />}>
      {/* A new key per visit, so the screen starts fresh each time. */}
      <Screen key={`${screen}-${entry.addAccount ?? false}-${entry.backup ?? false}-${entry.archivePath ?? ''}`} id={screen} entry={entry} go={go} />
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
