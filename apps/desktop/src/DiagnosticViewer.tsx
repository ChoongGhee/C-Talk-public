import { useEffect, useMemo, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { invoke } from '@tauri-apps/api/core'
import { Virtuoso } from 'react-virtuoso'
import { levels, modules, readDiagnosticFile, type Entry } from './diagnosticFiles'
import './style.css'
import './diagnosticViewer.css'

type Detail = 'INFO' | 'DEBUG' | 'TRACE'
const phases = { configuration: '설정 및 CA 인증서', dns: 'DNS / IP 주소', tcp: 'TCP 연결', tls: 'TLS 인증서 검증',
  http: 'HTTP 프로토콜 요청', parse: '응답 파싱', version: '프로토콜 호환성' } as const
type ProbeStep = { phase: keyof typeof phases; durationMs: number; fields: Entry['fields'] }
type Probe = { operationId: string | null; steps: ProbeStep[] }
const failures: Record<string, string> = {
  timeout: '응답 시간 초과', dns: '주소를 확인할 수 없음', connection_refused: '연결 거부',
  connection_reset: '연결이 재설정됨', network_unreachable: '네트워크에 도달할 수 없음',
  host_unreachable: '서버에 도달할 수 없음', ca_untrusted: '인증서 발급 CA를 신뢰할 수 없음',
  tls_name: '인증서 SAN과 접속 주소 불일치', tls_time: '인증서 유효 기간 오류',
  tls_changed: '서버 인증서 변경 · 설치 프로그램에서 재확인',
  tls_negotiation: 'TLS 프로토콜 협상 실패', invalid_response: '응답 형식 오류',
  file_missing: '파일 없음', file_read: '파일 읽기 실패', invalid_configuration: '잘못된 서버 설정',
  invalid_certificate: 'CA 인증서 파싱 실패', unsupported_version: '프로토콜 버전 불일치',
}
type Capture = { runId: string; appVersion: string; dropped: number; storageError: boolean; level: Detail; entries: Entry[] }
type Run = { runId: string; startedAt: number; appVersion: number[] }
type History = { directory: string | null; runs: Run[] }
const time = new Intl.DateTimeFormat('ko-KR', {
  hourCycle: 'h23', hour: '2-digit', minute: '2-digit', second: '2-digit', fractionalSecondDigits: 3,
})
const descriptions: Record<string, string> = {
  login_clicked: '로그인 요청', main_requested: '메인 화면 전환 요청', main_mounted: '메인 화면 표시',
  login_mounted: '로그인 화면 표시', ipc_invoked: 'IPC 호출', ipc_received: 'Rust에서 IPC 수신',
  ipc_returned: 'Rust에서 IPC 반환', ipc_completed: 'React에서 IPC 결과 수신',
  http_request: 'HTTP 요청', http_response: 'HTTP 응답', http_failed: 'HTTP 연결 실패',
  http_parsed: '응답 본문 처리 완료', http_parse_failed: '응답 본문 처리 실패',
  directory_cache: '조직도 캐시 확인', dropped_logs: '진단 로그 누락',
}
function details(entry: Entry) {
  const fields = Object.entries(entry.fields).filter(([, value]) => value != null)
  return fields.map(([key, value]) => `${key}=${value}`).join(' · ')
}
function asText(entry: Entry) {
  return `${new Date(entry.timestamp).toISOString()} ${entry.level} ${entry.source} ${entry.module} ${entry.event} ${details(entry)}`
}

function Viewer() {
  const [capture, setCapture] = useState<Capture>()
  const [paused, setPaused] = useState(false)
  const [follow, setFollow] = useState(true)
  const [level, setLevel] = useState('')
  const [source, setSource] = useState('')
  const [module, setModule] = useState('')
  const [keyword, setKeyword] = useState('')
  const [operation, setOperation] = useState('')
  const [request, setRequest] = useState('')
  const [connection, setConnection] = useState('')
  const [since, setSince] = useState('')
  const [until, setUntil] = useState('')
  const [selected, setSelected] = useState<string>()
  const [message, setMessage] = useState('')
  const [readError, setReadError] = useState(false)
  const [history, setHistory] = useState<History>()
  const [pastRun, setPastRun] = useState('')
  const [pastEntries, setPastEntries] = useState<Entry[]>([])
  const [exporting, setExporting] = useState(false)
  const [format, setFormat] = useState('jsonl')
  const [showLocal, setShowLocal] = useState(false)
  const [importing, setImporting] = useState(false)
  const [imported, setImported] = useState<Entry[]>([])
  const [probing, setProbing] = useState(false)
  const [probe, setProbe] = useState<Probe>()
  const fileInput = useRef<HTMLInputElement>(null)
  const cursor = useRef<number | undefined>(undefined)

  useEffect(() => {
    void invoke<History>('diagnostic_runs').then(setHistory, () => setMessage('이전 실행 목록을 조회할 수 없습니다.'))
  }, [])

  useEffect(() => {
    if (paused || pastRun) return
    let live = true
    let timer: number | undefined
    async function read() {
      try {
        const next = await invoke<Capture | null>('diagnostic_snapshot',
          { after: cursor.current, limit: cursor.current === undefined ? 5000 : 512 })
        if (!live || !next) return
        setReadError(false)
        if (next.entries.length) cursor.current = next.entries.at(-1)?.sequence
        setCapture((previous) => {
          if (!previous) return next
          if (!next.entries.length && previous.dropped === next.dropped &&
            previous.level === next.level && previous.storageError === next.storageError) return previous
          return { ...next, entries: [...previous.entries, ...next.entries].slice(-5000) }
        })
      } catch {
        if (live) setReadError(true)
      } finally {
        if (live) timer = window.setTimeout(() => void read(), document.hidden ? 1000 : 300)
      }
    }
    void read()
    return () => { live = false; window.clearTimeout(timer) }
  }, [pastRun, paused])

  useEffect(() => {
    if (!pastRun) return
    let live = true
    void invoke<Entry[]>('diagnostic_history', { runId: pastRun }).then(
      (entries) => { if (live) setPastEntries(entries) },
      () => { if (live) setReadError(true) },
    )
    return () => { live = false }
  }, [pastRun])

  const entries = pastRun ? pastEntries : capture?.entries
  const rows = useMemo(() => [...(entries ?? []), ...imported].filter((entry) =>
    (!level || entry.level === level) && (!source || entry.source === source) &&
    (!module || entry.module === module) &&
    (!operation.trim() || String(entry.fields.operationId ?? '').includes(operation.trim().toLowerCase())) &&
    (!request.trim() || String(entry.fields.requestId ?? '').includes(request.trim().toLowerCase())) &&
    (!connection.trim() || String(entry.fields.connectionId ?? '').includes(connection.trim().toLowerCase())) &&
    (!since || entry.timestamp >= Date.parse(since)) && (!until || entry.timestamp <= Date.parse(until)) &&
    (!keyword || `${asText(entry)} ${descriptions[entry.event] ?? ''} ${showLocal ? entry.local ?? '' : ''}`.toLowerCase().includes(keyword.trim().toLowerCase())),
  ).sort((a, b) => a.timestamp - b.timestamp || a.sequence - b.sequence),
  [entries, imported, keyword, level, module, operation, request, connection, source, since, until, showLocal])
  const rowKey = (entry: Entry) => entry.key ?? `${pastRun || capture?.runId}:${entry.sequence}`
  const chosen = rows.find((entry) => rowKey(entry) === selected)

  async function copy(entries: Entry[]) {
    try {
      await navigator.clipboard.writeText(entries.map(asText).join('\n'))
      setMessage(`${entries.length}건을 복사했습니다.`)
    } catch {
      setMessage('클립보드에 복사할 수 없습니다.')
    }
  }

  async function exportLogs(all: boolean) {
    setExporting(true)
    setMessage('')
    try {
      const path = await invoke<string>('diagnostic_export', {
        runId: pastRun || null, all, options: { format, includeLocal: showLocal },
      })
      setMessage(`저장했습니다. ${path}`)
    } catch {
      setMessage('진단 로그를 내보낼 수 없습니다.')
    } finally {
      setExporting(false)
    }
  }

  async function importLogs(file: File) {
    setImporting(true)
    try {
      const { entries, omitted } = await readDiagnosticFile(file)
      setImported((old) => [...old, ...entries].sort((a, b) => a.timestamp - b.timestamp).slice(-5000))
      setMessage(`${entries.length}건을 불러왔습니다. 제외 ${omitted}건 · 최근 5,000건까지 표시`)
    } catch {
      setMessage('로그를 불러올 수 없습니다. 100MB 이하의 JSONL 또는 journalctl 로그를 선택하세요.')
    } finally {
      setImporting(false)
    }
  }

  async function runProbe() {
    setProbing(true)
    setProbe(undefined)
    try {
      setProbe(await invoke<Probe>('diagnostic_network'))
    } catch {
      setMessage('네트워크 상세 진단을 시작할 수 없습니다.')
    } finally {
      setProbing(false)
    }
  }

  return <main className="shell diagnostics" data-theme={localStorage.getItem('ctalk.theme') ?? 'light'}>
    <header><h1>C:Talk 진단 로그</h1><span>{pastRun ? '이전 실행' : paused ? '일시정지' : '실시간'} · v{
      (history?.runs.find((run) => run.runId === pastRun)?.appVersion.join('.') ?? capture?.appVersion) ?? '…'
    }</span></header>
    <section className="diagnostic-filters">
    <div className="diagnostic-controls">
      <label>실행 세션<select aria-label="실행 세션" value={pastRun} onChange={(e) => {
        setSelected(undefined)
        setReadError(false)
        setPastEntries([])
        setPastRun(e.target.value)
      }}>
        <option value="">현재 실행</option>
        {history?.runs.map((run) => <option key={run.runId} value={run.runId}>
          {new Date(run.startedAt).toLocaleString('ko-KR')} · {run.runId.slice(0, 8)}
        </option>)}
      </select></label>
      <label>레벨<select aria-label="레벨" value={level} onChange={(e) => setLevel(e.target.value)}>
        <option value="">전체</option>{levels.map((item) => <option key={item}>{item}</option>)}
      </select></label>
      <label>소스<select aria-label="소스" value={source} onChange={(e) => setSource(e.target.value)}>
        <option value="">전체</option><option value="react">React</option><option value="rust">Rust</option><option value="server">서버</option>
      </select></label>
      <label>모듈<select aria-label="모듈" value={module} onChange={(e) => setModule(e.target.value)}>
        <option value="">전체</option>{modules.map((item) => <option key={item}>{item}</option>)}
      </select></label>
      <label>검색어<input value={keyword} onChange={(e) => setKeyword(e.target.value)} /></label>
      <label>Operation ID<input value={operation} onChange={(e) => setOperation(e.target.value)} /></label>
      <label>Request ID<input value={request} onChange={(e) => setRequest(e.target.value)} /></label>
      <label>Connection ID<input value={connection} onChange={(e) => setConnection(e.target.value)} /></label>
      <label>조회 시작<input type="datetime-local" value={since} onChange={(e) => setSince(e.target.value)} /></label>
      <label>조회 종료<input type="datetime-local" value={until} onChange={(e) => setUntil(e.target.value)} /></label>
      <button type="button" disabled={importing} onClick={() => fileInput.current?.click()}>로그 불러오기</button>
      <input type="file" hidden ref={fileInput} accept=".jsonl,.log,.txt,.json" onChange={(e) => {
        const file = e.target.files?.[0]
        e.target.value = ''
        if (file) void importLogs(file)
      }} />
      {imported.length > 0 && <button type="button" onClick={() => setImported([])}>불러온 로그 지우기</button>}
      <button type="button" disabled={probing} onClick={() => void runProbe()}>
        {probing ? '네트워크 검사 중…' : '네트워크 상세 진단'}
      </button>
    </div>
    {probe && <div className="diagnostic-probe" aria-label="네트워크 상세 진단 결과" role="status">
      {Object.entries(phases).map(([phase, label]) => {
        const step = probe.steps.find((item) => item.phase === phase)
        const code = step?.fields.failure
        const cause = step?.fields.cause
        const result = !step ? 'SKIP' : code ? 'FAIL' : 'PASS'
        const reason = [code, cause].filter((value) => typeof value === 'string').map((value) => failures[String(value)] ?? value).join(' · ')
        return <span key={phase} data-result={result}><b>{result}</b> {label}
          {step && <> · {step.durationMs}ms{reason && <> · {reason}</>}
            {step.fields.socketError != null && <> · OS {step.fields.socketError}</>}</>}
        </span>
      })}
      {probe.operationId && <button type="button" onClick={() => setOperation(probe.operationId ?? '')}>이 검사 로그</button>}
      <button type="button" onClick={() => setProbe(undefined)}>결과 닫기</button>
    </div>}
    </section>
    <div className="diagnostic-list">
      {readError ? <p role="alert" className="empty">진단 로그를 조회할 수 없습니다.</p>
        : !rows.length && <p className="empty">표시할 로그가 없습니다.</p>}
      <Virtuoso data={rows} followOutput={follow ? () => 'auto' : false} computeItemKey={(_, entry) => rowKey(entry)}
        itemContent={(_, entry) => <button type="button" className="diagnostic-row"
          aria-pressed={selected === rowKey(entry)} onClick={() => setSelected(rowKey(entry))}>
          <time>{time.format(entry.timestamp)}</time><b data-level={entry.level}>{entry.level}</b>
          <span>{entry.module} · {entry.source}</span>
          <span><b>{descriptions[entry.event] ?? entry.event.replaceAll('_', ' ')}</b>
            <small>{details(entry)}</small>
            {showLocal && entry.local && <small>{entry.local}</small>}</span>
        </button>} />
    </div>
    <div className="diagnostic-controls">
      <label><input type="checkbox" checked={follow} onChange={(e) => setFollow(e.target.checked)} /> 자동 스크롤</label>
      <button type="button" disabled={Boolean(pastRun)} onClick={() => setPaused(!paused)}>{paused ? '재개' : '일시정지'}</button>
      <button type="button" onClick={() => {
        if (pastRun) setPastEntries([])
        else setCapture((previous) => previous && ({ ...previous, entries: [] }))
        setSelected(undefined)
      }}>화면 비우기</button>
      <button type="button" disabled={!chosen} onClick={() => { if (chosen) void copy([chosen]) }}>선택 복사</button>
      <button type="button" disabled={!rows.length} onClick={() => void copy(rows)}>필터 결과 복사</button>
      <label>형식<select value={format} onChange={(e) => setFormat(e.target.value)}>
        <option value="jsonl">JSONL</option><option value="txt">TXT</option><option value="csv">CSV</option>
      </select></label>
      <label><input type="checkbox" checked={showLocal} onChange={(e) => setShowLocal(e.target.checked)} /> 로컬 세부정보 표시 및 내보내기</label>
      <button type="button" disabled={exporting} onClick={() => void exportLogs(false)}>이 실행 내보내기</button>
      <button type="button" disabled={exporting} onClick={() => void exportLogs(true)}>전체 내보내기</button>
      <label>수집 수준<select aria-label="수집 수준" value={capture?.level ?? 'INFO'} onChange={(e) => {
        const next = e.target.value as Detail
        void invoke('diagnostic_level', { level: next }).then(
          () => setCapture((previous) => previous && ({ ...previous, level: next })),
          () => setMessage('수집 수준을 변경할 수 없습니다.'),
        )
      }}><option>INFO</option><option>DEBUG</option><option>TRACE</option></select></label>
    </div>
    <footer>
      <span>표시 {rows.length}건 · {pastRun ? '최근 5,000건까지 조회' : `수집 누락 ${capture?.dropped ?? 0}건`}</span>
      {capture?.storageError && <b>로그 파일 저장 일부 실패</b>}
      {history?.directory && <span title={history.directory} className="diagnostic-path">저장 위치 {history.directory}</span>}
      {message && <span role="status" className="diagnostic-path">{message}</span>}
    </footer>
  </main>
}

createRoot(document.getElementById('root')!).render(<Viewer />)
