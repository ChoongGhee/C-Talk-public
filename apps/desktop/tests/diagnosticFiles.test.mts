import { strict as assert } from 'node:assert'
import { test } from 'node:test'
import { parseDiagnosticLine, readDiagnosticFile } from '../src/diagnosticFiles.ts'

const id = 'f512dbe7-761d-4697-bb6d-11889a2abc9a'
const connectionId = '1bc90401-be62-487b-bfab-5fd91c71659d'
const client = { runId: id, timestamp: 1796277522000, sequence: 9, level: 'INFO', source: 'rust',
  module: 'HTTP', event: 'http_response', local: 'private-file-path', fields: { requestId: id, status: 200 } }
const server = { timestamp: '2026-12-03T05:01:22Z', level: 'INFO', target: 'ctalk_server::http',
  fields: { event: 'http_request_received', request_id: id, connection_id: connectionId,
    route: '/api/protocol', kind: 'diagnostic', remote_address: 'private-address', token: 'private-token' } }

test('correlates client exports, server JSON and journalctl rows without private fields', () => {
  const native = parseDiagnosticLine(JSON.stringify(client), 'c', 1)
  const journal = parseDiagnosticLine('Dec 03 05:01:22 host ctalk-server[9]: ' + JSON.stringify(server), 's', 2)
  assert.equal(native?.fields.runId, id)
  assert.equal(native?.fields.requestId, journal?.fields.requestId)
  assert.equal(journal?.fields.connectionId, connectionId)
  assert.equal(journal?.fields.requestKind, 'diagnostic')
  assert.equal(journal?.source, 'server')
  assert.ok(!JSON.stringify([native, journal]).includes('private-'))
  assert.equal(parseDiagnosticLine(JSON.stringify({ MESSAGE: JSON.stringify(server) }), 'j', 3)?.module, 'HTTP')
})

test('skips headers and summaries, bounds long records, and retains later entries', async () => {
  const file = new File([
    '{"type":"ctalk_diagnostics","format":1}\n',
    'x'.repeat(70_000) + '\n',
    JSON.stringify(client) + '\n',
    '{"type":"summary","dropped":0}\n',
    JSON.stringify(server),
  ], 'diagnostics.jsonl')
  const result = await readDiagnosticFile(file)
  assert.equal(result.entries.length, 2)
  assert.equal(result.omitted, 1)
})
