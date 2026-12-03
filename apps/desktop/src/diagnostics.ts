import { invoke, isTauri } from '@tauri-apps/api/core'

type Command = 'check_server' | 'login' | 'change_initial_password' | 'logout' |
  'subscribe_updates' | 'native_command' | 'native_tracked_command' | 'native_room_previews' | 'get_cached_messages'
type Event = 'react_ready' | 'login_clicked' | 'logout_clicked' | 'check_server_clicked' |
  'room_selected' | 'message_send' | 'reaction_selected' | 'reply_selected' | 'attachment_picker' |
  'menu_selected' | 'dialog_opened' | 'dialog_closed' | 'login_mounted' | 'main_requested' |
  'main_mounted' | 'room_mounted' | 'view_unmounted' | 'render_failed' | 'script_error' |
  'promise_rejected' | 'ipc_invoked' | 'ipc_completed' | 'auth_state_changed'
type AuthState = 'signed_out' | 'authenticating' | 'authenticated'
type Fields = {
  operationId?: string
  command?: Command
  durationMs?: number
  from?: AuthState
  to?: AuthState | 'ok' | 'failed'
}

const batchSize = 48
const pending: ({ event: Event; timestamp: number } & Fields)[] = []
let timer: number | undefined
let sending = false
let dropped = 0

function schedule() {
  if (timer === undefined && !sending) timer = window.setTimeout(() => void flush(), 60)
}

async function flush() {
  if (timer !== undefined) window.clearTimeout(timer)
  timer = undefined
  if (sending || !pending.length) return
  sending = true
  const entries = pending.splice(0, batchSize)
  const lost = dropped
  dropped = 0
  try {
    await invoke('diagnostic_record', { entries, dropped: lost })
  } catch {
    dropped = Math.min(256, dropped + lost + entries.length)
  } finally {
    sending = false
    if (pending.length) schedule()
  }
}

export function trace(event: Event, fields: Fields = {}) {
  if (!isTauri()) return
  if (pending.length === 256) {
    pending.shift()
    dropped = Math.min(256, dropped + 1)
  }
  pending.push({ event, timestamp: Math.round(performance.timeOrigin + performance.now()), ...fields })
  schedule()
}

export async function loggedInvoke<T>(
  command: Command, args: Record<string, unknown> = {}, action?: Event, auth = false,
): Promise<T> {
  const operationId = crypto.randomUUID()
  const start = performance.now()
  const fields = { operationId, command }
  if (action) trace(action, fields)
  if (auth) trace('auth_state_changed', { ...fields, from: 'signed_out', to: 'authenticating' })
  trace('ipc_invoked', fields)
  let ok = false
  try {
    const result = await invoke<T>(command, { ...args, operationId })
    ok = true
    return result
  } finally {
    trace('ipc_completed', { ...fields, durationMs: Math.round(performance.now() - start), to: ok ? 'ok' : 'failed' })
    if (auth) trace('auth_state_changed', { ...fields, from: 'authenticating', to: ok ? 'authenticated' : 'signed_out' })
  }
}

export function observeFrontend() {
  if (!isTauri()) return
  window.addEventListener('error', () => trace('script_error'))
  window.addEventListener('unhandledrejection', () => trace('promise_rejected'))
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) void flush()
  })
}
