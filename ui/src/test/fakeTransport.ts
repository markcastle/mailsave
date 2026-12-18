import type { Transport } from '../api'

type Handler = (args: Record<string, unknown> | undefined) => unknown

/**
 * A test double for the Tauri transport. Each command answers with the
 * handler given for it (throw or return a rejected promise to fail), every
 * call is recorded, and `emit` delivers an event to whoever is listening.
 * Test code only: the product always runs over real IPC.
 */
export function fakeTransport(handlers: Record<string, Handler> = {}) {
  const calls: { command: string; args: Record<string, unknown> | undefined }[] = []
  const listeners = new Map<string, Set<(payload: unknown) => void>>()

  const transport: Transport = {
    async invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
      calls.push({ command, args })
      const handler = handlers[command]
      if (!handler) throw new Error(`no fake for command ${command}`)
      return (await handler(args)) as T
    },
    async listen<T>(event: string, handler: (payload: T) => void) {
      const set = listeners.get(event) ?? new Set()
      const wrapped = (payload: unknown) => handler(payload as T)
      set.add(wrapped)
      listeners.set(event, set)
      return () => set.delete(wrapped)
    },
  }

  const emit = (event: string, payload: unknown) => {
    for (const handler of listeners.get(event) ?? []) handler(payload)
  }
  const listening = (event: string) => listeners.get(event)?.size ?? 0

  return { transport, calls, emit, listening }
}

/** A shell error as Rust would send it. */
export function shellError(code: string, message: string, suggestedAction: string | null = null) {
  return { code, message, retryable: true, suggestedAction, correlationId: '00000000-0000-0000-0000-000000000000' }
}
