import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { Virtuoso, type VirtuosoHandle } from 'react-virtuoso'
import { ArrowDown, Copy, Info } from 'lucide-react'
import { Modal } from '../ui'
import { deliveryLabels, MessageRow } from './MessageRow'
import { errorMessage, type Message } from './bridge'
import { useChat } from './store'
import { nativeChat } from './nativeChat'
import { MessageEditor, newEditDraft, type EditDraft } from './MessageEditor'

const date = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'full' })

function MessageMenu({
  anchor,
  message,
  close,
  details,
  startEdit,
  editorOpen,
}: {
  anchor: HTMLButtonElement
  message: Message
  close: () => void
  details: () => void
  startEdit: () => void
  editorOpen: boolean
}) {
  const ref = useRef<HTMLDivElement>(null)
  const [status, setStatus] = useState('')
  const [confirmDelete, setConfirmDelete] = useState(false)
  const canModify = useChat((state) => state.native && state.online
    && !message.imported && state.user?.id === message.senderId && state.rooms.find((room) => room.id === message.roomId)?.archived === false)
  async function deleteMessage() {
    setStatus('')
    try {
      await nativeChat.command(message.roomId, 'message.delete', { messageId: message.id })
      close()
    } catch (error) { setStatus(errorMessage(error)) }
  }
  useLayoutEffect(() => {
    const menu = ref.current!
    const rect = anchor.getBoundingClientRect()
    menu.style.left =
      Math.max(
        6,
        Math.min(
          rect.right - menu.offsetWidth,
          innerWidth - menu.offsetWidth - 6,
        ),
      ) + 'px'
    menu.style.top =
      (rect.bottom + menu.offsetHeight + 8 <= innerHeight
        ? rect.bottom + 4
        : Math.max(6, rect.top - menu.offsetHeight - 4)) + 'px'
    menu.querySelector('button')?.focus()
  }, [anchor])
  useEffect(() => {
    const outside = (event: PointerEvent) => {
      if (
        !ref.current?.contains(event.target as Node) &&
        !anchor.contains(event.target as Node)
      )
        close()
    }
    document.addEventListener('pointerdown', outside)
    window.addEventListener('resize', close)
    return () => {
      document.removeEventListener('pointerdown', outside)
      window.removeEventListener('resize', close)
    }
  }, [anchor, close])
  return (
    <div
      className="floating more"
      ref={ref}
      role="group"
      aria-label="메시지 메뉴"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault()
          close()
        }
      }}
    >
      <button
        onClick={async () => {
          try {
            await navigator.clipboard.writeText(message.text)
            close()
          } catch {
            setStatus('클립보드 접근이 제한됐습니다.')
          }
        }}
      >
        <Copy size={15} />
        본문 복사
      </button>
      <button onClick={details}>
        <Info size={15} />
        메시지 정보
      </button>
      {canModify && message.delivery === 'sent' && !message.deleted && (
        <>
          {!message.isPoll && <button disabled={editorOpen} onClick={startEdit}>메시지 수정</button>}
          <button onClick={() => setConfirmDelete(true)}>메시지 삭제</button>
          {confirmDelete && <button onClick={() => void deleteMessage()}>삭제 확인</button>}
        </>
      )}
      {status && <small role="status">{status}</small>}
    </div>
  )
}

export function Timeline() {
  const rows = useChat((state) => state.rows)
  const before = useChat((state) => state.before)
  const after = useChat((state) => state.after)
  const loadNewer = useChat((state) => state.loadNewer)
  const loading = useChat((state) => state.loading)
  const error = useChat((state) => state.error)
  const loadingOlder = useChat((state) => state.loadingOlder)
  const loadOlder = useChat((state) => state.loadOlder)
  const firstIndex = useChat((state) => state.firstIndex)
  const highlight = useChat((state) => state.highlight)
  const historical = useChat((state) => state.historical)
  const online = useChat((state) => state.online)
  const roomId = useChat((state) => state.roomId)
  const list = useRef<VirtuosoHandle>(null)
  const scroller = useRef<HTMLElement | null>(null)
  const readTimer = useRef<number>(0)
  const readCycle = useRef(0)
  const [bottom, setBottom] = useState(true)
  const [popup, setPopup] = useState<{
    message: Message
    anchor: HTMLButtonElement
  } | null>(null)
  const [info, setInfo] = useState<Message | null>(null)
  const [edit, setEdit] = useState<EditDraft | null>(null)
  const scheduleRead = useCallback(() => {
    const cycle = ++readCycle.current
    window.clearTimeout(readTimer.current)
    async function check(retries: number) {
      const viewport = scroller.current
      if (!viewport || document.hidden || !document.hasFocus() || document.querySelector('dialog[open]')) return
      const bounds = viewport.getBoundingClientRect()
      const entries = viewport.querySelectorAll<HTMLElement>('[data-read-seq]')
      for (let index = entries.length - 1; index >= 0; index--) {
        const entry = entries[index]
        const rect = entry.getBoundingClientRect()
        // Virtuoso also renders overscan rows beyond both viewport edges.
        if (rect.bottom > bounds.top && rect.bottom <= bounds.bottom + 1 && entry.dataset.readSeq) {
          const settled = await useChat.getState().markRead(roomId, entry.dataset.readSeq)
          if (!settled && retries && cycle === readCycle.current)
            readTimer.current = window.setTimeout(() => void check(retries - 1), 350)
          break
        }
      }
    }
    readTimer.current = window.setTimeout(() => void check(3), 120)
  }, [roomId])
  useEffect(() => {
    window.addEventListener('focus', scheduleRead)
    document.addEventListener('focusin', scheduleRead)
    document.addEventListener('visibilitychange', scheduleRead)
    return () => {
      readCycle.current += 1
      window.clearTimeout(readTimer.current)
      window.removeEventListener('focus', scheduleRead)
      document.removeEventListener('focusin', scheduleRead)
      document.removeEventListener('visibilitychange', scheduleRead)
    }
  }, [scheduleRead])
  useLayoutEffect(scheduleRead, [scheduleRead, rows, online])
  const showMenu = useCallback(
    (message: Message, anchor: HTMLButtonElement) =>
      setPopup({ message, anchor }),
    [],
  )
  useEffect(() => {
    if (!highlight) return
    const index = useChat
      .getState()
      .rows.findIndex((row) => row.id === highlight.id)
    if (index >= 0) list.current?.scrollToIndex({ index, align: 'center' })
    const timer = window.setTimeout(
      () =>
        useChat.setState((state) =>
          state.highlight === highlight ? { highlight: null } : state,
        ),
      2200,
    )
    return () => window.clearTimeout(timer)
  }, [highlight])

  function close() {
    const row = popup?.anchor.closest('article')
    if (row?.isConnected) row.focus({ preventScroll: true })
    setPopup(null)
  }

  if (!rows.length)
    return (
      <div className="timeline timeline-empty" role="status">
        {loading ? '대화 이력을 불러오는 중…'
          : error ? '대화 이력을 표시할 수 없습니다.' : '첫 메시지를 보내 대화를 시작하세요.'}
      </div>
    )

  return (
    <div className="timeline" aria-label="메시지 이력" onPointerUp={scheduleRead}>
      {before !== null && (
        <button
          className="older"
          disabled={loadingOlder}
          onClick={() => void loadOlder()}
        >
          {loadingOlder ? '불러오는 중…' : '이전 메시지 불러오기'}
        </button>
      )}
      <Virtuoso
        ref={list}
        data={rows}
        scrollerRef={(element) => { scroller.current = element instanceof HTMLElement ? element : null }}
        firstItemIndex={firstIndex}
        initialTopMostItemIndex={{ index: rows.length - 1, align: 'end' }}
        atBottomStateChange={(atEnd) => {
          setBottom(atEnd)
          scheduleRead()
        }}
        atBottomThreshold={32}
        followOutput={(atEnd) => (atEnd && !historical ? 'auto' : false)}
        increaseViewportBy={180}
        computeItemKey={(_, message) => message.id}
        onScroll={() => {
          if (popup) setPopup(null)
          scheduleRead()
        }}
        rangeChanged={scheduleRead}
        itemContent={(index, message) => {
          const day = date.format(message.sentAt)
          const previous = rows[index - firstIndex - 1]
          const heading = !previous || date.format(previous.sentAt) !== day ? day : null
          if (message.system) {
            return <div className="entry" data-read-seq={message.position}>
              {heading && <div className="date-rule">{heading}</div>}
              <p className="room-system-message">{message.text}
                {message.imported && <> · {message.senderName} · {new Date(message.sentAt).toLocaleString('ko-KR')} · {message.imported}</>}
              </p>
            </div>
          }
          return (
            <MessageRow
              message={message}
              showMenu={showMenu}
              day={heading}
              editor={edit?.id === message.id && !message.deleted ? <MessageEditor message={message}
                draft={edit} update={(change) => setEdit((current) => current?.id === message.id ? change(current) : current)} />
                : undefined}
            />
          )
        }}
      />
      {after && <button className="older" disabled={loadingOlder} onClick={() => void loadNewer()}>이후 메시지 불러오기</button>}
      {(!bottom || historical) && (
        <button
          className="jump"
          onClick={() => {
            const state = useChat.getState()
            if (historical) void state.select(state.roomId, state.peer?.phase === 'room' ? state.peer : null)
            else list.current?.scrollToIndex({ index: 'LAST', align: 'end' })
          }}
        >
          <ArrowDown size={14} />
          최근 메시지
        </button>
      )}
      {popup && (
        <MessageMenu
          {...popup}
          close={close}
          editorOpen={Boolean(edit && !rows.some((row) => row.id === edit.id && row.deleted))}
          startEdit={() => {
            const latest = useChat.getState().rows.find((row) => row.id === popup.message.id)
            if (latest && !latest.deleted) setEdit(newEditDraft(latest))
            setPopup(null)
          }}
          details={() => {
            setInfo(popup.message)
            setPopup(null)
          }}
        />
      )}
      {info && (
        <Modal title="메시지 정보" close={() => setInfo(null)}>
          <dl>
            <dt>작성자</dt>
            <dd>{info.senderName}</dd>
            <dt>메시지 UUID</dt>
            <dd>{info.id}</dd>
            {info.eventId && <><dt>이벤트 UUID</dt><dd>{info.eventId}</dd></>}
            <dt>전송 상태</dt>
            <dd>{deliveryLabels[info.delivery]}</dd>
          </dl>
        </Modal>
      )}
    </div>
  )
}
