import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState, type ReactNode } from 'react'
import { errorMessage, type NetworkUpdate } from '../messenger/bridge'
import { Modal } from '../ui'
import { DirectoryAdmin } from './DirectoryAdmin'

type Session = { sessionId: string; userId: string; expiresAt: string; connected: boolean }
type Room = { roomId: string; name: string; kind: 'direct' | 'group'; archived: boolean; memberCount: number }
type Audit = { auditId: string; actorUserId: string; action: string; targetId: string; occurredAt: string; result: string }
type ServerError = { errorId: string; occurredAt: string; method: string; route: string; status: number }
type Status = { uptimeSeconds: string; cpuPercent: number; ramUsedBytes: string; diskUsedBytes: string; diskTotalBytes: string; databaseOk: boolean }
const tabs = { status: '서버 상태', users: '사용자 관리', organizations: '조직도 관리',
  sessions: '접속·세션', rooms: '대화방', audit: '관리 이력', errors: '서버 오류' } as const
type Tab = keyof typeof tabs
type Entry = Session | Room | Audit | ServerError
type Mutation =
  | { action: 'revoke_session'; sessionId: string }
  | { action: 'update_room'; roomId: string; changes: { archived: boolean } }
type Confirmation = { label: string; request: Mutation }
type Page = { items: Entry[]; nextCursor: string | null }

const time = (value: string) => new Date(value).toLocaleString('ko-KR')
const mib = (value: string) => (Number(value) / 1024 ** 2).toLocaleString('ko-KR', { maximumFractionDigits: 1 }) + ' MiB'

function DataTable({ headings, rows }: { headings: string[]; rows: { id: string; cells: ReactNode[] }[] }) {
  if (!rows.length) return <p className="empty">표시할 항목이 없습니다.</p>
  return (
    <div className="admin-table">
      <table>
        <thead><tr>{headings.map((heading) => <th scope="col" key={heading}>{heading}</th>)}</tr></thead>
        <tbody>{rows.map(({ id, cells }) => <tr key={id}>
          {cells.map((cell, index) => <td key={index}>{cell}</td>)}
        </tr>)}</tbody>
      </table>
    </div>
  )
}

export function Admin({ network }: { network: NetworkUpdate | null }) {
  const [tab, setTab] = useState<Tab>('status')
  const [status, setStatus] = useState<Status | null>(null)
  const [page, setPage] = useState<Page | null>(null)
  const [cursor, setCursor] = useState<string | null>(null)
  const [revision, reload] = useState(0)
  const [busy, setBusy] = useState(true)
  const [saving, setSaving] = useState(false)
  const [confirm, setConfirm] = useState<Confirmation | null>(null)
  const [error, setError] = useState('')
  const online = network?.snapshot?.phase === 'ready'
  const ownId = network?.snapshot?.user?.userId
  const management = tab === 'users' || tab === 'organizations'

  useEffect(() => {
    if (!online || management) return
    let live = true
    setBusy(true)
    setError('')
    setPage(null)
    setStatus(null)
    const request = tab === 'status' ? { action: 'status' } : { action: 'list', resource: tab, cursor }
    let pending = false
    async function fetchPage() {
      if (pending) return
      pending = true
      try {
        const response = await invoke<Page | Status>('admin_request', { request })
        if (!live) return
        setError('')
        if ('items' in response) setPage(response)
        else setStatus(response)
      } catch (cause) {
        if (live) {
          setStatus(null)
          setError(errorMessage(cause))
        }
      } finally {
        pending = false
        if (live) setBusy(false)
      }
    }
    void fetchPage()
    const timer = tab === 'status' ? window.setInterval(() => {
      if (!document.hidden) void fetchPage()
    }, 5_000) : undefined
    return () => { live = false; window.clearInterval(timer) }
  }, [online, management, tab, cursor, revision])

  async function apply(request: Mutation) {
    setSaving(true)
    setError('')
    try {
      await invoke('admin_request', { request })
      reload((value) => value + 1)
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setSaving(false)
      setConfirm(null)
    }
  }

  const ask = (label: string, request: Mutation, disabled = false) => (
    <button className="admin-action" disabled={disabled || saving} onClick={() => setConfirm({ label, request })}>{label}</button>
  )
  const table = () => {
    if (!page) return null
    switch (tab) {
      case 'sessions': return <DataTable headings={['계정 ID', '세션 ID', '만료 시각', '접속 상태', '관리']} rows={(page.items as Session[]).map((session) => ({
        id: session.sessionId, cells: [session.userId, session.sessionId, time(session.expiresAt),
          session.connected ? '연결됨' : '연결 대기', ask('세션 종료', { action: 'revoke_session', sessionId: session.sessionId })],
      }))} />
      case 'rooms': return <DataTable headings={['대화방', '유형', '인원', '상태', '관리']} rows={(page.items as Room[]).map((room) => ({
        id: room.roomId, cells: [room.name, room.kind === 'direct' ? '개인' : '그룹', room.memberCount, room.archived ? '보관됨' : '사용 중',
          ask(room.archived ? '보관 해제' : '대화방 보관', { action: 'update_room', roomId: room.roomId, changes: { archived: !room.archived } })],
      }))} />
      case 'audit': return <DataTable headings={['시각', '작업', '수행자 ID', '대상 ID', '결과']} rows={(page.items as Audit[]).map((entry) => ({
        id: entry.auditId, cells: [time(entry.occurredAt), entry.action, entry.actorUserId, entry.targetId, entry.result],
      }))} />
      case 'errors': return <DataTable headings={['시각', '메서드', '경로', '코드']} rows={(page.items as ServerError[]).map((entry) => ({
        id: entry.errorId, cells: [time(entry.occurredAt), entry.method, entry.route, entry.status],
      }))} />
      default: return null
    }
  }

  return (
    <main className="admin">
      <header><h1>C:Talk Admin</h1></header>
      <nav aria-label="관리자 메뉴">
        {(Object.keys(tabs) as Tab[]).map((id) => <button key={id} aria-current={tab === id ? 'page' : undefined}
          onClick={() => {
            if (tab === id && cursor === null) return
            setStatus(null)
            setPage(null)
            setError('')
            setCursor(null)
            setTab(id)
          }}>{tabs[id]}</button>)}
        <button disabled={(!management && busy) || saving || !online} onClick={() => reload((value) => value + 1)}>새로고침</button>
      </nav>
      {!online && <p role="status">서버 연결을 기다리고 있습니다.</p>}
      {online && !management && busy && <p role="status">조회 중</p>}
      {error && <p className="error" role="alert">{error}</p>}
      {online && status && <dl>
        <div><dt>가동 시간</dt><dd>{status.uptimeSeconds}초</dd></div>
        <div><dt>CPU</dt><dd>{status.cpuPercent}%</dd></div>
        <div><dt>RAM</dt><dd>{mib(status.ramUsedBytes)}</dd></div>
        <div><dt>디스크</dt><dd>{mib(status.diskUsedBytes)} / {mib(status.diskTotalBytes)}</dd></div>
        <div><dt>DB 연결</dt><dd>{status.databaseOk ? '정상' : '연결 안 됨'}</dd></div>
      </dl>}
      {online && management && <DirectoryAdmin organizations={tab === 'organizations'} ownId={ownId} revision={revision} />}
      {online && !management && table()}
      {online && page && (cursor || page.nextCursor) && <div className="admin-pagination">
        <button disabled={!cursor} onClick={() => setCursor(null)}>첫 페이지</button>
        <button disabled={!page.nextCursor} onClick={() => setCursor(page.nextCursor)}>다음 페이지</button>
      </div>}
      {online && confirm && <Modal title={confirm.label} close={() => { if (!saving) setConfirm(null) }}>
        <p>이 작업을 적용할까요?</p>
        <button className="admin-action" disabled={saving} onClick={() => setConfirm(null)}>취소</button>
        <button className="primary" disabled={saving} onClick={() => void apply(confirm.request)}>적용</button>
      </Modal>}
    </main>
  )
}
