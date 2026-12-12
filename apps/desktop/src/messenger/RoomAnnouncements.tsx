import { invoke } from '@tauri-apps/api/core'
import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { errorMessage, type Message, type Room } from './bridge'
import { ActionStatus, useRoomAction, type RoomAttempts } from './GroupDialog'
import { nativeChat, trackedCommand } from './nativeChat'
import { useChat } from './store'
import { useAnnouncementPages } from './useAnnouncementPages'

type Entry = {
  announcementId: string
  authorName: string | null
  createdAt: string | null
  sourceMessageId: string | null
  sourceAvailable: boolean
  text: string
  active: boolean
  canUnpin: boolean
  commentCount?: string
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

function announcementDate(value: string | null) {
  return value ? new Date(value).toLocaleString('ko-KR') : '등록 시간 미확인'
}

function AnnouncementComments({ room, entry, attempts }: { room: Room; entry: Entry; attempts: RoomAttempts }) {
  const id = entry.announcementId
  const online = useChat((state) => state.online)
  const key = 'announcement-comment:' + room.id + ':' + id
  const [draft, setDraft] = useState(() => {
    const pendingText = attempts.get(key)?.data.text
    return typeof pendingText === 'string' ? pendingText : ''
  })
  const field = useId()
  const load = useCallback(async (before: string | null) => {
    const page = await nativeChat.threadPage(room.id, { kind: 'announcement', id }, before)
    return { messages: page?.messages ?? [], nextBefore: page?.nextBefore ?? null }
  }, [room.id, id])
  const comments = useAnnouncementPages(load, room.headEventSeq, online)
  const action = useRoomAction(() => {
    setDraft('')
    comments.refresh()
  }, attempts, key)
  const text = draft.trim()
  const tooLong = Array.from(text).length > 4096
  const messages = comments.pages.slice().reverse().flatMap((page) => page.messages)
  const pendingText = action.attempt?.data.text

  return <section className="announcement-comments" aria-label="공지 댓글">
    <h3>댓글 {entry.commentCount}개</h3>
    {comments.hasOlder && <button type="button" className="secondary" disabled={!online || comments.busy}
      onClick={comments.older}>이전 댓글 더 보기</button>}
    {comments.pages.length > 0 && !messages.some((message) => !message.deletedAt) && !comments.hasOlder
      && <p className="muted">표시할 댓글이 없습니다.</p>}
    {messages.map((message) => <article className="announcement-record" key={message.messageId}>
      <header><strong>{message.senderName}</strong>
        <small>{announcementDate(message.createdAt)}{message.editedAt && !message.deletedAt ? ' · 수정됨' : ''}</small>
      </header>
      <p>{message.deletedAt ? '삭제된 댓글입니다.' : message.text}</p>
    </article>)}
    {!online && <p className="muted">연결 후 댓글을 확인하고 작성할 수 있습니다.</p>}
    {comments.busy && <p role="status">댓글을 불러오는 중입니다.</p>}
    {comments.error && <div><p className="error" role="alert">{comments.error}</p>
      <button type="button" className="secondary" disabled={!online} onClick={comments.refresh}>댓글 다시 불러오기</button>
    </div>}
    {!room.archived && <form className="native-dialog" onSubmit={(event) => {
      event.preventDefault()
      if (!text || tooLong || !online || action.attempt || action.busy) return
      void action.run(trackedCommand(room.id, 'thread.message.create', {
        target: { kind: 'announcement', id }, messageId: crypto.randomUUID(), text,
      }))
    }}>
      <label htmlFor={field}>댓글 작성</label>
      <textarea id={field} rows={3} value={typeof pendingText === 'string' ? pendingText : draft}
        readOnly={Boolean(action.attempt)} onChange={(event) => setDraft(event.target.value)} />
      {tooLong && <p className="error" role="alert">댓글은 4,096자 이하로 작성해 주세요.</p>}
      <ActionStatus action={action} online={online} />
      {!action.attempt && <button type="submit" className="primary"
        disabled={!text || tooLong || !online || action.busy}>댓글 등록</button>}
    </form>}
  </section>
}

export function RoomAnnouncementHistory({ room, selectedId, select, attempts, close }: {
  room: Room; selectedId?: string; select: (id?: string) => void; attempts: RoomAttempts; close: () => void
}) {
  const [jumping, setJumping] = useState(false)
  const [jumpError, setJumpError] = useState('')
  const online = useChat((state) => state.online)
  const rows = useChat((state) => state.rows)
  const load = useCallback((before: string | null) =>
    invoke<Page>('native_announcement_history', { roomId: room.id, before }), [room.id])
  const history = useAnnouncementPages(load, room.headEventSeq, online)
  const entries = history.pages.flatMap((page) => page.entries)
  // Loaded history can shift when another participant pins a new announcement.
  const selected = entries.find((entry) => entry.announcementId === selectedId)
  const action = useRoomAction(history.refresh, attempts, 'unpin:' + room.id)
  const mounted = useRef(true)
  const detailHeading = useRef<HTMLHeadingElement>(null)
  const returnFocus = useRef<string | undefined>(undefined)
  const list = useRef<HTMLDivElement>(null)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  const openedId = selected?.announcementId
  useEffect(() => {
    if (openedId) detailHeading.current?.focus({ preventScroll: true })
    else if (returnFocus.current) {
      list.current?.querySelector<HTMLButtonElement>('[data-announcement="' + returnFocus.current + '"]')?.focus()
      returnFocus.current = undefined
    }
  }, [openedId])

  async function jump(messageId: string) {
    setJumping(true)
    setJumpError('')
    try {
      const found = await useChat.getState().goToMessage(room.id, messageId, {
        stillActive: () => mounted.current && useChat.getState().roomId === room.id,
      })
      if (!mounted.current) return
      if (found) close()
      else setJumpError('원본 메시지를 찾을 수 없습니다.')
    } catch (error) {
      if (mounted.current) setJumpError(errorMessage(error))
    } finally { if (mounted.current) setJumping(false) }
  }

  return <div className="room-announcement-history" ref={list}>
    {selectedId && <button type="button" className="secondary" disabled={jumping} onClick={() => {
      returnFocus.current = selectedId
      setJumpError('')
      select()
    }}>공지 목록으로</button>}
    {!online && <p className="muted">연결 후 공지 이력을 갱신할 수 있습니다.</p>}
    {(selectedId ? selected ? [selected] : [] : entries).map((entry) => {
      const source = entry.sourceMessageId
      const missing = source && (!entry.sourceAvailable || rows.some((row) => row.id === source && row.deleted))
      return <article key={entry.announcementId} className="announcement-record">
        <header>
          {selectedId
            ? <h3 ref={detailHeading} tabIndex={-1}>{entry.active ? '현재 공지' : '이전 공지'}</h3>
            : <strong>{entry.active ? '현재 공지' : '이전 공지'}</strong>}
          <small>{entry.authorName ?? '등록자 미확인'} · {announcementDate(entry.createdAt)}</small>
        </header>
        <p>{entry.text}</p>
        {missing && <small className="muted">원본 메시지가 삭제되었습니다.</small>}
        <div className="group-actions">
          {!selectedId && <button type="button" className="secondary" data-announcement={entry.announcementId}
            onClick={() => { setJumpError(''); select(entry.announcementId) }}>
            {entry.commentCount === undefined ? '상세 보기' : '상세 보기 · 댓글 ' + entry.commentCount + '개'}
          </button>}
          {source && !missing && <button type="button" className="secondary" disabled={jumping}
            onClick={() => void jump(source)}>원본 메시지로 이동</button>}
          {entry.canUnpin && <button type="button" className="secondary" disabled={!online || action.busy || Boolean(action.attempt)}
            onClick={() => void action.run(trackedCommand(room.id, 'room.announcement.unpin', {
              announcementId: entry.announcementId,
            }))}>공지 고정 해제</button>}
        </div>
      </article>
    })}
    {selected && (selected.commentCount === undefined
      ? <p className="muted">현재 서버에서는 공지 댓글을 사용할 수 없습니다.</p>
      : <AnnouncementComments key={selected.announcementId} room={room} entry={selected} attempts={attempts} />)}
    <ActionStatus action={action} online={online} />
    {history.busy && !entries.length && <p role="status">공지 이력을 불러오는 중입니다.</p>}
    {!selectedId && history.pages.length > 0 && !entries.length && <p className="muted">등록된 공지가 없습니다.</p>}
    {selectedId && !selected && history.pages.length > 0 && !history.busy && <p className="muted">이 페이지에서 공지를 찾을 수 없습니다.</p>}
    {(jumpError || history.error) && <p className="error" role="alert">{jumpError || history.error}</p>}
    {(history.error || (!selected && history.hasOlder)) && <button type="button" className="secondary"
      disabled={history.busy || !online} onClick={history.error ? history.refresh : history.older}>
      {history.error ? '다시 불러오기' : '이전 공지 더 보기'}
    </button>}
  </div>
}
