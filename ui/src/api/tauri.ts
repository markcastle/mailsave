import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { Transport } from './client'

/** The real transport: Tauri IPC. Used only by main.tsx. */
export const tauriTransport: Transport = {
  invoke<T>(command: string, args?: Record<string, unknown>) {
    return invoke<T>(command, args)
  },
  listen<T>(event: string, handler: (payload: T) => void) {
    return listen<T>(event, (e) => handler(e.payload))
  },
}
