import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { Virtuoso, type VirtuosoHandle } from 'react-virtuoso'
import { ArrowDown } from 'lucide-react'
import type { MenuAnchor } from '../ContextMenu'
import { Modal } from '../ui'
import { deliveryLabels, MessageRow } from './MessageRow'
import type { Message } from './bridge'
import { useChat } from './store'
import { useDesktopSettings } from './DesktopSettings'
import { MessageEditor, newEditDraft, type EditDraft } from './MessageEditor'
import { MessageMenu } from './MessageMenu'
import { SearchMarkedText } from './MessageText'
import type { RoomTool } from './RoomPanel'
import type { DirectoryMember } from './MemberDirectory'

const date = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'full' })
const scrollKeys = new Set(['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', ' '])

function canGroup(previous: Message, next: Message) {
  const elapsed = next.sentAt - previous.sentAt
  return !previous.system && !next.system && !previous.deleted && !next.deleted
    && previous.senderId === next.senderId && (previous.senderId !== null
      || Boolean(previous.imported && previous.imported === next.imported && previous.senderName === next.senderName))
    && elapsed >= 0 && elapsed <= 5 * 60_000
}

export const Timeline = memo(function Timeline({ tool, profiles, onProfile, onAnnounce }: {
  onAnnounce: (message: Message) => void
  tool: RoomTool | null; profiles: ReadonlyMap<string, DirectoryMember>; onProfile: (userId: string) => void
}) {
  const { emojiSize } = useDesktopSettings()
  const previousEmojiSize = useRef(emojiSize)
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
  const bottomTarget = useChat((state) => state.bottomTarget)
  const historical = useChat((state) => state.historical)
  const browsingSince = useChat((state) => state.browsingSince)
  const arrivals = useChat((state) => state.arrivals)
  const online = useChat((state) => state.online)
  const roomId = useChat((state) => state.roomId)
  const list = useRef<VirtuosoHandle>(null)
  const userScrolling = useRef(false)
  const tailTarget = useRef<string | null>(null)
  const tailFrame = useRef(0)
  const handledArrivals = useRef(arrivals)
  const initialHighlight = useRef(highlight)
  const handledHighlight = useRef(highlight)
  const scroller = useRef<HTMLElement | null>(null)
  const stopUserScroll = useCallback(() => { userScrolling.current = false }, [])
  const cancelTail = useCallback(() => {
    tailTarget.current = null
    window.cancelAnimationFrame(tailFrame.current)
  }, [])
  function beginUserScroll() {
    cancelTail()
    userScrolling.current = true
  }
  const setScroller = useCallback((element: HTMLElement | Window | null) => {
    scroller.current?.removeEventListener('scrollend', stopUserScroll)
    scroller.current = element instanceof HTMLElement ? element : null
    scroller.current?.addEventListener('scrollend', stopUserScroll)
    if (!scroller.current) cancelTail()
  }, [cancelTail, stopUserScroll])
  const readTimer = useRef<number>(0)
  const readCycle = useRef(0)
  const previousTool = useRef(tool)
  const readingAllowed = useRef(!tool)
  const menuVersion = useRef(0)
  const [popup, setPopup] = useState<{
    messageId: string
    roomId: string
    anchor: MenuAnchor
    version: number
  } | null>(null)
  const [info, setInfo] = useState<Message | null>(null)
  const [edit, setEdit] = useState<EditDraft | null>(null)
  useLayoutEffect(() => {
    if (previousTool.current !== tool) {
      readingAllowed.current = false
      readCycle.current += 1
      window.clearTimeout(readTimer.current)
    }
    previousTool.current = tool
  }, [tool])

  const scheduleRead = useCallback(() => {
    const cycle = ++readCycle.current
    window.clearTimeout(readTimer.current)
    async function check(retries: number) {
      const viewport = scroller.current
      if (!viewport || viewport.closest('[inert]') || !readingAllowed.current || document.hidden || !document.hasFocus()
        || document.querySelector('dialog[open]') || document.activeElement?.closest('.room-tool')) return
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
  function readFromTimeline() {
    readingAllowed.current = true
    scheduleRead()
  }
  function updateScrollMode(viewport: HTMLElement) {
    if (!userScrolling.current) return
    const state = useChat.getState()
    if (state.historical) return
    const distance = viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop
    // A wider exit threshold keeps a small movement near the latest messages from toggling modes.
    const returnDistance = Math.max(32, Math.min(96, viewport.clientHeight * 0.12))
    const browseDistance = Math.max(144, Math.min(320, viewport.clientHeight * 0.5))
    if (state.browsingSince === null && distance > browseDistance)
      useChat.setState({ browsingSince: state.arrivals })
    else if (state.browsingSince !== null && distance <= returnDistance)
      useChat.setState({ browsingSince: null })
  }
  useEffect(() => {
    const focusTimeline = (event: FocusEvent) => {
      if (event.target instanceof Node && scroller.current?.contains(event.target)) {
        readingAllowed.current = true
        scheduleRead()
      }
    }
    const focusWindow = () => {
      if (!previousTool.current) readingAllowed.current = true
      scheduleRead()
    }
    window.addEventListener('focus', focusWindow)
    document.addEventListener('focusin', focusTimeline)
    document.addEventListener('visibilitychange', scheduleRead)
    return () => {
      readCycle.current += 1
      window.clearTimeout(readTimer.current)
      window.removeEventListener('focus', focusWindow)
      document.removeEventListener('focusin', focusTimeline)
      document.removeEventListener('visibilitychange', scheduleRead)
    }
  }, [scheduleRead])
  useLayoutEffect(scheduleRead, [scheduleRead, rows, online])
  const showMenu = useCallback((message: Message, anchor: MenuAnchor) => {
    const next = { messageId: message.id, roomId: message.roomId, anchor, version: ++menuVersion.current }
    setPopup((current) => !anchor.point && anchor.element instanceof HTMLButtonElement
      && current?.anchor.element === anchor.element ? null : next)
  }, [])
  const menuMessage = popup?.roomId === roomId ? rows.find((row) => row.id === popup.messageId) : undefined
  useLayoutEffect(() => {
    if (popup && (!menuMessage || !popup.anchor.element.isConnected)) setPopup(null)
  }, [popup, menuMessage])
  const alignTail = useCallback(() => {
    if (!tailTarget.current) return
    window.cancelAnimationFrame(tailFrame.current)
    tailFrame.current = window.requestAnimationFrame(() => {
      const target = tailTarget.current
      const viewport = scroller.current
      if (!target || !viewport) return
      if (useChat.getState().rows.at(-1)?.id !== target) {
        tailTarget.current = null
        return
      }
      // The virtual list may correct its estimated height after rendering the newest row.
      if (viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop > 1)
        viewport.scrollTop = viewport.scrollHeight
    })
  }, [])
  const scrollToBottom = useCallback(() => {
    stopUserScroll()
    tailTarget.current = useChat.getState().rows.at(-1)?.id ?? null
    alignTail()
  }, [alignTail, stopUserScroll])
  useLayoutEffect(() => {
    if (previousEmojiSize.current === emojiSize) return
    previousEmojiSize.current = emojiSize
    if (browsingSince === null && !historical) scrollToBottom()
  }, [emojiSize, browsingSince, historical, scrollToBottom])
  useLayoutEffect(() => {
    const newArrival = arrivals !== handledArrivals.current
    handledArrivals.current = arrivals
    if (!list.current) return
    if (bottomTarget) {
      const target = rows.find(({ id }) => id === bottomTarget.messageId)
      if (target && (!bottomTarget.waitForAttachments || target.attachments?.length)) {
        scrollToBottom()
        useChat.setState((state) => state.bottomTarget === bottomTarget
          ? { bottomTarget: null, browsingSince: null } : state)
        return
      }
    }
    if (newArrival && browsingSince === null && !historical) scrollToBottom()
  }, [arrivals, bottomTarget, browsingSince, historical, rows, scrollToBottom])
  useLayoutEffect(() => {
    if (highlight && highlight !== handledHighlight.current) {
      cancelTail()
      stopUserScroll()
      const index = useChat.getState().rows.findIndex((row) => row.id === highlight.id)
      if (index >= 0) list.current?.scrollToIndex({ index, align: 'center' })
    }
    handledHighlight.current = highlight
  }, [cancelTail, highlight, stopUserScroll])
  useEffect(() => {
    if (!highlight) return
    const timer = window.setTimeout(
      () =>
        useChat.setState((state) =>
          state.highlight === highlight ? { highlight: null } : state,
        ),
      2200,
    )
    return () => window.clearTimeout(timer)
  }, [highlight])

  if (!rows.length)
    return (
      <div className="timeline timeline-empty" role="status">
        {loading ? '대화 이력을 불러오는 중…'
          : error ? '대화 이력을 표시할 수 없습니다.' : '첫 메시지를 보내 대화를 시작하세요.'}
      </div>
    )

  const jumpIndex = initialHighlight.current ? rows.findIndex((row) => row.id === initialHighlight.current?.id) : -1
  const unseen = browsingSince === null ? 0 : arrivals - browsingSince
  return (
    <div className="timeline" data-emoji-size={emojiSize} aria-label="메시지 이력"
      onPointerDown={(event) => {
        if (event.target === scroller.current || (event.pointerType === 'touch' && scroller.current?.contains(event.target as Node)))
          beginUserScroll()
        else stopUserScroll()
      }}
      onKeyDown={(event) => {
        if (event.defaultPrevented || event.target !== scroller.current || !scrollKeys.has(event.key)) return
        if (event.key === 'End' && !historical) {
          event.preventDefault()
          useChat.setState({ browsingSince: null })
          scrollToBottom()
        } else beginUserScroll()
      }}
      onPointerUp={readFromTimeline}
      onWheel={(event) => {
        if (!event.ctrlKey && event.deltaY && !event.defaultPrevented && scroller.current?.contains(event.target as Node)) {
          beginUserScroll()
          readFromTimeline()
        }
      }}
    >
      {before !== null && (
        <button
          className="older"
          disabled={loadingOlder}
          onClick={() => {
            cancelTail()
            stopUserScroll()
            useChat.setState((state) => ({ browsingSince: state.browsingSince ?? state.arrivals }))
            void loadOlder()
          }}
        >
          {loadingOlder ? '불러오는 중…' : '이전 메시지 불러오기'}
        </button>
      )}
      <Virtuoso
        ref={list}
        data={rows}
        scrollerRef={setScroller}
        firstItemIndex={firstIndex}
        initialTopMostItemIndex={jumpIndex >= 0 ? { index: jumpIndex, align: 'center' }
          : { index: rows.length - 1, align: 'end' }}
        increaseViewportBy={180}
        computeItemKey={(_, message) => message.id}
        onScroll={(event) => {
          updateScrollMode(event.currentTarget)
          if (popup) setPopup(null)
          scheduleRead()
        }}
        rangeChanged={() => {
          alignTail()
          scheduleRead()
        }}
        totalListHeightChanged={alignTail}
        itemContent={(index, message) => {
          const day = date.format(message.sentAt)
          const previous = rows[index - firstIndex - 1]
          const heading = !previous || date.format(previous.sentAt) !== day ? day : null
          if (message.system) {
            return <div className="entry" data-read-seq={message.imported ? undefined : message.position}>
              {heading && <div className="date-rule">{heading}</div>}
              <p className="room-system-message">
                <SearchMarkedText text={message.text} searchTerm={highlight?.id === message.id ? highlight.searchTerm : undefined} />
                {message.imported && (!previous?.system || previous.senderName !== message.senderName || heading || previous.imported !== message.imported) && <> · {message.senderName} · {message.imported}</>}
              </p>
            </div>
          }
          const grouped = Boolean(previous && !heading && canGroup(previous, message))
          const next = rows[index - firstIndex + 1]
          const continues = next && canGroup(message, next) && date.format(next.sentAt) === day ? next : undefined
          const mapped = message.imported && message.senderId ? profiles.get(message.senderId)?.displayName : undefined
          return (
            <MessageRow
              message={mapped && mapped !== message.senderName ? { ...message, senderName: mapped } : message}
              onProfile={message.senderId && profiles.has(message.senderId) ? onProfile : undefined}
              showMenu={showMenu}
              menuOpen={menuMessage?.id === message.id}
              day={heading}
              grouped={grouped}
              groupEnd={!continues}
              nextSentPosition={continues?.delivery === 'sent' && !continues.imported ? continues.position : undefined}
              editor={edit?.id === message.id && !message.deleted ? <MessageEditor message={message}
                draft={edit} update={(change) => setEdit((current) => current?.id === message.id ? change(current) : current)} />
                : undefined}
            />
          )
        }}
      />
      {after && <button className="older newer" disabled={loadingOlder} onClick={() => void loadNewer()}>이후 메시지 불러오기</button>}
      {(browsingSince !== null || historical) && (
        <button
          className="jump"
          onClick={() => {
            const state = useChat.getState()
            if (historical) void state.select(state.roomId, state.peer?.phase === 'room' ? state.peer : null)
            else {
              useChat.setState({ browsingSince: null })
              scrollToBottom()
            }
          }}
        >
          <ArrowDown size={14} />
          최근 메시지{unseen > 0 && <span className="jump-count">새 메시지 {unseen}개</span>}
        </button>
      )}
      {popup && menuMessage && (
        <MessageMenu
          key={popup.version}
          anchor={popup.anchor}
          message={menuMessage}
          close={() => setPopup((current) => current === popup ? null : current)}
          editorOpen={Boolean(edit && !rows.some((row) => row.id === edit.id && row.deleted))}
          startEdit={() => {
            const latest = useChat.getState().rows.find((row) => row.id === menuMessage.id)
            if (latest && !latest.deleted) setEdit(newEditDraft(latest))
          }}
          details={() => setInfo(menuMessage)}
          announce={onAnnounce}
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
})
