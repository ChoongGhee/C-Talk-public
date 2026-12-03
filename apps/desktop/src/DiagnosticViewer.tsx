import { useEffect, useMemo, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { invoke } from '@tauri-apps/api/core'
import { Virtuoso } from 'react-virtuoso'
import './style.css'
import './diagnosticViewer.css'

const levels = ['TRACE', 'DEBUG', 'INFO', 'WARN', 'ERROR'] as const
const modules = ['APP', 'UI', 'IPC', 'AUTH', 'HTTP', 'WS', 'DB', 'SYNC', 'LOG']
type Detail = 'INFO' | 'DEBUG' | 'TRACE'
type Entry = {
  sequence: number; timestamp: number; level: typeof levels[number]
  source: 'react' | 'rust'; module: string; event: string
  fields: { operationId?: string; requestId?: string } & Record<string, string | number | null>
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
  const fields = Object.entries(entry.fields).filter(([, value]) => value !== null)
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
  const [selected, setSelected] = useState<number>()
  const [message, setMessage] = useState('')
  const [readError, setReadError] = useState(false)
  const [history, setHistory] = useState<History>()
  const [pastRun, setPastRun] = useState('')
  const [pastEntries, setPastEntries] = useState<Entry[]>([])
  const [exporting, setExporting] = useState(false)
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
  const rows = useMemo(() => (entries ?? []).filter((entry) =>
    (!level || entry.level === level) && (!source || entry.source === source) &&
    (!module || entry.module === module) &&
    (!operation || entry.fields.operationId?.includes(operation.trim().toLowerCase())) &&
    (!request || entry.fields.requestId?.includes(request.trim().toLowerCase())) &&
    (!keyword || `${asText(entry)} ${descriptions[entry.event] ?? ''}`.toLowerCase().includes(keyword.trim().toLowerCase())),
  ).sort((a, b) => a.timestamp - b.timestamp || a.sequence - b.sequence),
  [entries, keyword, level, module, operation, request, source])
  const chosen = rows.find((entry) => entry.sequence === selected)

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
      const path = await invoke<string>('diagnostic_export', { runId: pastRun || null, all })
      setMessage(`저장했습니다. ${path}`)
    } catch {
      setMessage('진단 로그를 내보낼 수 없습니다.')
    } finally {
      setExporting(false)
    }
  }

  return <main className="shell diagnostics" data-theme={localStorage.getItem('ctalk.theme') ?? 'light'}>
    <header><h1>C:Talk 진단 로그</h1><span>{pastRun ? '이전 실행' : paused ? '일시정지' : '실시간'} · v{
      (history?.runs.find((run) => run.runId === pastRun)?.appVersion.join('.') ?? capture?.appVersion) ?? '…'
    }</span></header>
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
        <option value="">전체</option><option value="react">React</option><option value="rust">Rust</option>
      </select></label>
      <label>모듈<select aria-label="모듈" value={module} onChange={(e) => setModule(e.target.value)}>
        <option value="">전체</option>{modules.map((item) => <option key={item}>{item}</option>)}
      </select></label>
      <label>검색어<input value={keyword} onChange={(e) => setKeyword(e.target.value)} /></label>
      <label>Operation ID<input value={operation} onChange={(e) => setOperation(e.target.value)} /></label>
      <label>Request ID<input value={request} onChange={(e) => setRequest(e.target.value)} /></label>
    </div>
    <div className="diagnostic-list">
      {readError ? <p role="alert" className="empty">진단 로그를 조회할 수 없습니다.</p>
        : !rows.length && <p className="empty">표시할 로그가 없습니다.</p>}
      <Virtuoso data={rows} followOutput={follow ? () => 'auto' : false} computeItemKey={(_, entry) => entry.sequence}
        itemContent={(_, entry) => <button type="button" className="diagnostic-row"
          aria-pressed={selected === entry.sequence} onClick={() => setSelected(entry.sequence)}>
          <time>{time.format(entry.timestamp)}</time><b data-level={entry.level}>{entry.level}</b>
          <span>{entry.module} · {entry.source}</span>
          <span><b>{descriptions[entry.event] ?? entry.event.replaceAll('_', ' ')}</b>
            <small>{details(entry)}</small></span>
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
