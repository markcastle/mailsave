import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { ApiProvider, createApi } from './api'
import { tauriTransport } from './api/tauri'
import { App } from './app/App'
import './styles.css'

const root = document.getElementById('root')
if (root) {
  createRoot(root).render(
    <StrictMode>
      <ApiProvider api={createApi(tauriTransport)}>
        <App />
      </ApiProvider>
    </StrictMode>,
  )
}
