export const levels = ['TRACE', 'DEBUG', 'INFO', 'WARN', 'ERROR'] as const
export const modules = ['APP', 'UI', 'IPC', 'AUTH', 'DNS', 'TCP', 'TLS', 'HTTP', 'WS', 'DB', 'SYNC', 'LOG']

export type Entry = {
  sequence: number
  timestamp: number
  level: typeof levels[number]
  source: 'react' | 'rust' | 'server'
  module: string
  event: string
  fields: Record<string, string | number | null | undefined>
  local?: string
  key?: string
}

const uuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i
const token = /^[a-z][a-z0-9_]{0,47}$/i
const apiRoute = /^\/(?:readyz|healthz|api\/(?:protocol|v1\/(?:auth|rooms|users|directory|commands|history|sync|admin|ws)(?:\/[a-zA-Z{}…_-]{1,28}){0,5}))$/
const maxEntries = 5000
const maxLine = 16 * 1024
const maxSize = 100 * 1024 * 1024
const numberFields = [
  'status', 'durationMs', 'count', 'sequence', 'socketError', 'connectTimeoutMs', 'timeoutMs',
  'validFromUnix', 'validUntilUnix',
]
const enumFields = ['method', 'failure', 'cause', 'probePhase', 'configSource', 'command', 'errorCode', 'from', 'to', 'change', 'reason']
const fieldAliases: Record<string, string> = {
  request_id: 'requestId', operation_id: 'operationId', connection_id: 'connectionId', run_id: 'runId',
  elapsed_ms: 'durationMs', socket_error: 'socketError', error_code: 'errorCode', tls_version: 'tlsVersion',
  fingerprint_sha256: 'fingerprintSha256', valid_from_unix: 'validFromUnix', valid_until_unix: 'validUntilUnix',
  kind: 'requestKind',
}
const moduleByPrefix: Record<string, string> = {
  tcp: 'TCP', tls: 'TLS', http: 'HTTP', websocket: 'WS', session: 'AUTH', db: 'DB',
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined
}

function safeFields(raw: Record<string, unknown>): Entry['fields'] {
  const fields: Entry['fields'] = {}
  for (const [name, value] of Object.entries(raw)) {
    const key = fieldAliases[name] ?? name
    if (typeof value === 'number' && Number.isSafeInteger(value) && numberFields.includes(key)) fields[key] = value
    if (typeof value !== 'string') continue
    if (['operationId', 'requestId', 'connectionId', 'runId'].includes(key) && uuid.test(value)) fields[key] = value.toLowerCase()
    if (enumFields.includes(key) && token.test(value)) fields[key] = value
    if (key === 'route' && apiRoute.test(value)) fields[key] = value
    if (key === 'alpn' && ['h2', 'http/1.1', 'other', 'none'].includes(value)) fields[key] = value
    if (key === 'tlsVersion' && /^Some\(TLSv1[23]\)$/.test(value)) fields[key] = value
    if (key === 'fingerprintSha256' && /^[0-9a-f]{64}$/i.test(value)) fields[key] = value
    if (key === 'requestKind' && ['diagnostic', 'service'].includes(value)) fields[key] = value
  }
  return fields
}

// Supports flattened native exports and JSON tracing in both journalctl output modes.
export function parseDiagnosticLine(line: string, key: string, sequence: number): Entry | undefined {
  const start = line.indexOf('{')
  if (start < 0 || line.length > maxLine) return
  let value: Record<string, unknown> | undefined
  try {
    value = record(JSON.parse(line.slice(start)))
    if (typeof value?.MESSAGE === 'string') value = record(JSON.parse(value.MESSAGE))
  } catch {
    return
  }
  if (!value || value.type === 'ctalk_diagnostics' || value.type === 'summary') return
  const raw = record(value.fields)
  if (!raw) return
  const source = value.source === 'react' || value.source === 'rust' ? value.source : 'server'
  const level = levels.find((item) => item === value.level)
  const timestamp = typeof value.timestamp === 'number' ? value.timestamp
    : typeof value.timestamp === 'string' ? Date.parse(value.timestamp) : NaN
  const event = source === 'server'
    ? raw.event ?? (raw.message === 'HTTP request' ? 'http_request_completed' : undefined)
    : value.event
  if (!level || !Number.isFinite(timestamp) || Math.abs(timestamp) > 8.64e15 || typeof event !== 'string' || !token.test(event)) return
  const module = source === 'server' ? moduleByPrefix[event.split('_')[0]] ?? 'APP' : value.module
  if (typeof module !== 'string' || !modules.includes(module)) return
  return { key, sequence, source, level, timestamp, event, module, fields: safeFields({ ...raw, runId: value.runId ?? raw.run_id }) }
}

export async function readDiagnosticFile(file: File): Promise<{ entries: Entry[]; omitted: number }> {
  if (file.size > maxSize) throw new Error('file_too_large')
  const entries = new Array<Entry>(maxEntries)
  let count = 0
  let omitted = 0
  let index = 0
  let carry = ''
  let overlong = false
  const prefix = crypto.randomUUID()
  const reader = file.stream().pipeThrough(new TextDecoderStream()).getReader()
  function collect(line: string) {
    index++
    if (overlong || line.length > maxLine) {
      omitted++
      return
    }
    const entry = parseDiagnosticLine(line.trim(), `${prefix}:${index}`, index)
    if (entry) entries[count++ % maxEntries] = entry
    else if (line.trim() && !/"type"\s*:\s*"(ctalk_diagnostics|summary)"/.test(line)) omitted++
  }
  try {
    for (;;) {
      const { value, done } = await reader.read()
      if (done) break
      const lines = value.split('\n')
      for (let i = 0; i < lines.length - 1; i++) {
        collect(i === 0 ? carry + lines[i] : lines[i])
        overlong = false
        carry = ''
      }
      const tail = lines.at(-1) ?? ''
      if (carry.length + tail.length > maxLine) {
        overlong = true
        carry = ''
      } else if (!overlong) {
        carry += tail
      }
    }
    if (carry || overlong) collect(carry)
  } finally {
    reader.releaseLock()
  }
  return { entries: entries.slice(0, Math.min(count, maxEntries)), omitted: omitted + Math.max(0, count - maxEntries) }
}
