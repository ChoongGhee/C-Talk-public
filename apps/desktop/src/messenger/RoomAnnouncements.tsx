import { invoke } from '@tauri-apps/api/core'
import { useEffect, useId, useRef, useState } from 'react'
import { errorMessage, type Message, type Room } from './bridge'
import { ActionStatus, useRoomAction, type RoomAttempts } from './GroupDialog'
import { trackedCommand } from './nativeChat'
import { useChat } from './store'

type Entry = {
  announcementId: string
  authorName: string | null
  createdAt: string | null
  sourceMessageId: string | null
  sourceAvailable: boolean
  text: string
  active: boolean
  canUnpin: boolean
}
type Page = { entries: Entry[]; nextBefore: string | null }

export function RoomAnnouncementEditor({ room, attempts, source, close }: {
  room: Room; attempts: RoomAttempts; source?: Message; close: () => void
}) {
  const key = 'announcement:' + room.id
  const field = useId()
  const online = useChat((state) => state.online)
  const managed = Boolean(room.announcement?.managed)
  const current = room.announcement?.text ?? ''
  const [text, setText] = useState(() => {
    const pendingText = attempts.get(key)?.data.text
    return typeof pendingText === 'string' ? pendingText : managed ? '' : current
  })
  const [notify, setNotify] = useState(() => attempts.get(key)?.data.notify === true)
  const input = useRef<HTMLTextAreaElement>(null)
  const send = useRef<HTMLButtonElement>(null)
  const action = useRoomAction(close, attempts, key)
  useEffect(() => { (input.current ?? send.current)?.focus({ preventScroll: true }) }, [])
  const value = text.trim()
  const tooLong = new TextEncoder().encode(value).length > 4096
  const ready = online && !action.attempt && !action.busy
  function save() {
    if (!ready || (!source && (!value || tooLong))) return
    if (managed) {
      void action.run(trackedCommand(room.id, 'room.announcement.pin', {
        text: source ? null : value, sourceMessageId: source?.id ?? null, notify,
      }))
    } else if (value !== current) {
      void action.run(trackedCommand(room.id, 'room.announcement.set', { text: value }))
    }
  }
  return <form className="native-dialog room-announcement" aria-label="채팅방 공지 등록" onSubmit={(event) => {
    event.preventDefault()
    save()
  }} onKeyDown={(event) => {
    if (event.key === 'Escape' && !event.nativeEvent.isComposing && !action.busy) {
      event.stopPropagation()
      close()
    }
  }}>
    {source ? <div><strong>선택한 메시지를 공지로 등록</strong>
      <p>{source.text || (source.isPoll ? '투표' : '첨부파일')}</p></div> : <>
      <label htmlFor={field}>공지 내용</label>
      <textarea id={field} ref={input} rows={3} value={text} readOnly={Boolean(action.attempt)}
        onChange={(event) => setText(event.target.value)} />
    </>}
    {tooLong && <p className="error" role="alert">공지는 4,096바이트 이하로 작성해 주세요.</p>}
    {managed && <label className="announcement-notify">
      <input type="checkbox" checked={notify} disabled={Boolean(action.attempt) || action.busy}
        onChange={(event) => setNotify(event.target.checked)} /> 참여자에게 알림 보내기
    </label>}
    <ActionStatus action={action} online={online} />
    <div className="group-actions">
      {!action.attempt && <>
        <button ref={send} className="primary" disabled={!ready || (!source && (!value || tooLong || (!managed && value === current)))}>
          공지 저장
        </button>
        {!managed && current && <button type="button" className="secondary" disabled={!ready}
          onClick={() => void action.run(trackedCommand(room.id, 'room.announcement.set', { text: null }))}>공지 해제</button>}
      </>}
      <button type="button" className="secondary" disabled={action.busy} onClick={close}>닫기</button>
    </div>
  </form>
}

export function RoomAnnouncementHistory({ room, attempts, close }: { room: Room; attempts: RoomAttempts; close: () => void }) {
  const [entries, setEntries] = useState<Entry[]>()
  const [before, setBefore] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState('')
  const [reload, setReload] = useState(0)
  const [jumping, setJumping] = useState(false)
  const [jumpError, setJumpError] = useState('')
  const generation = useRef(0)
  const online = useChat((state) => state.online)
  const deleted = useChat((state) => state.rows)
  const action = useRoomAction(() => setReload((value) => value + 1), attempts, 'unpin:' + room.id)

  useEffect(() => {
    const request = ++generation.current
    setEntries(undefined)
    setBefore(null)
    setFailed('')
    if (online) {
      setBusy(true)
      void read(null, request)
    } else {
      setBusy(false)
    }
    return () => { generation.current += 1 }
  }, [room.id, room.announcement?.announcementId, online, reload])

  async function read(cursor: string | null, request: number) {
    try {
      const page = await invoke<Page>('native_announcement_history', { roomId: room.id, before: cursor })
      if (generation.current !== request) return
      setEntries((previous) => cursor ? [...(previous ?? []), ...page.entries] : page.entries)
      setBefore(page.nextBefore)
    } catch (error) {
      if (generation.current === request) setFailed(errorMessage(error))
    } finally {
      if (generation.current === request) setBusy(false)
    }
  }

  async function jump(messageId: string) {
    setJumping(true)
    setJumpError('')
    const request = generation.current
    try {
      const found = await useChat.getState().goToMessage(room.id, messageId, {
        stillActive: () => useChat.getState().roomId === room.id && generation.current === request,
      })
      if (generation.current !== request) return
      if (found) close()
      else setJumpError('원본 메시지를 찾을 수 없습니다.')
    } catch (error) {
      if (generation.current === request) setJumpError(errorMessage(error))
    } finally { setJumping(false) }
  }

  return <div className="room-announcement-history">
    {!online && <p className="muted">연결 후 공지 이력을 볼 수 있습니다.</p>}
    {entries?.map((entry) => {
      const source = entry.sourceMessageId
      const missing = source && (!entry.sourceAvailable || deleted.some((row) => row.id === source && row.deleted))
      return <article key={entry.announcementId} className="announcement-record">
        <header><strong>{entry.active ? '현재 공지' : '이전 공지'}</strong>
          <small>{entry.authorName ?? '등록자 미확인'} · {entry.createdAt
            ? new Date(entry.createdAt).toLocaleString('ko-KR') : '등록 시간 미확인'}</small></header>
        <p>{entry.text}</p>
        {missing && <small className="muted">원본 메시지가 삭제되었습니다.</small>}
        <div className="group-actions">
          {source && !missing && <button type="button" className="secondary" disabled={jumping}
            onClick={() => void jump(source)}>원본 메시지로 이동</button>}
          {entry.canUnpin && <button type="button" className="secondary" disabled={!online || action.busy || Boolean(action.attempt)}
            onClick={() => void action.run(trackedCommand(room.id, 'room.announcement.unpin', {
              announcementId: entry.announcementId,
            }))}>공지 고정 해제</button>}
        </div>
      </article>
    })}
    <ActionStatus action={action} online={online} />
    {busy && <p role="status">공지 이력을 불러오는 중입니다.</p>}
    {entries?.length === 0 && <p className="muted">등록된 공지가 없습니다.</p>}
    {(jumpError || failed) && <p className="error" role="alert">{jumpError || failed}</p>}
    {(failed || before) && <button type="button" className="secondary" disabled={busy || !online} onClick={() => {
      setBusy(true)
      setFailed('')
      void read(before, generation.current)
    }}>{failed ? '다시 불러오기' : '이전 공지 더 보기'}</button>}
  </div>
}
