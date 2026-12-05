import { memo, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { Ellipsis, MessageSquareMore, Reply, SmilePlus } from 'lucide-react'
import { Avatar } from './Avatar'
import { trace } from '../diagnostics'
import {
  errorMessage,
  messenger,
  type Message,
  type ReactionSummary,
} from './bridge'
import { emojiById, ReactionPicker, useReactionPreferences } from './reactions'
import { useChat } from './store'
import { PollCard } from './Poll'
import { MessageText } from './MessageText'
import { isEmojiOnly } from './emojiText'
import { ReadReceipt } from './ReadReceipt'

export const deliveryLabels = {
  pending: '전송 대기',
  unknown: '전송 확인 중',
  sent: '전송됨',
  failed: '전송 실패',
}
const time = new Intl.DateTimeFormat('ko-KR', {
  hour: '2-digit',
  minute: '2-digit',
  hour12: false,
})
const canExtend = (message: Message) =>
  !message.deleted && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(
    message.id,
  )

function ReplyQuote({ roomId, id }: { roomId: string; id: string }) {
  const change = useChat((state) => state.changes['message:' + id])
  const goTo = useChat((state) => state.goToMessage)
  const canFetch = useChat((state) => state.native && state.online)
  const [original, setOriginal] = useState<Message | null | undefined>()
  const [error, setError] = useState('')
  useEffect(() => {
    let current = true
    void messenger
      .message(roomId, id)
      .then((message) => {
        if (current) setOriginal(message)
      })
      .catch(() => {
        if (current) setOriginal(null)
      })
    return () => {
      current = false
    }
  }, [roomId, id, change])
  return (
    <>
      <button
        className="reply-quote"
        aria-label="원문으로 이동"
        disabled={!original && !canFetch}
        onClick={async () => {
          try {
            if (!(await goTo(roomId, id)))
              setError('이 대화방에서 원문을 찾을 수 없습니다.')
          } catch (cause) {
            setError(errorMessage(cause))
          }
        }}
      >
        <Reply size={13} />
        <span>
          {original ? (
            <>
              <b>{original.senderName}</b>
              <span>{original.text}</span>
            </>
          ) : original === undefined ? (
            '원문을 불러오는 중…'
          ) : (
            canFetch ? '원문 위치 열기' : '원문을 찾을 수 없습니다.'
          )}
        </span>
      </button>
      {error && (
        <small className="error" role="alert">
          {error}
        </small>
      )}
    </>
  )
}

function EmojiMessage({ text }: { text: string }) {
  return <span className="emoji-message">{text}</span>
}

const MessageContent = memo(function MessageContent({ message, userId }: {
  message: Message
  userId?: string
}) {
  if (message.isPoll) return <PollCard message={message} />
  const emoji = !message.deleted && !message.mentions.length && isEmojiOnly(message.text)
  return <div className={emoji ? 'emoji-content' : 'bubble'}>
    {message.replyTo && <ReplyQuote roomId={message.roomId} id={message.replyTo} />}
    {emoji ? <EmojiMessage text={message.text} /> : <MessageText message={message} userId={userId} />}
  </div>
})

export const MessageRow = memo(function MessageRow({
  message,
  day,
  grouped,
  groupEnd,
  nextSentPosition,
  showMenu,
  editor,
}: {
  message: Message
  day: string | null
  grouped: boolean
  groupEnd: boolean
  nextSentPosition?: Message['position']
  showMenu: (message: Message, anchor: HTMLButtonElement) => void
  editor?: ReactNode
}) {
  const userId = useChat((state) => state.user?.id)
  const readLabel = useChat((state) => {
    if (message.senderId !== state.user?.id || message.delivery !== 'sent' || message.imported || message.deleted) return null
    const room = state.rooms.find((item) => item.id === message.roomId)
    if (!room?.memberReads || room.selfChat) return null
    const peers = room.memberReads.filter((reader) => reader.userId !== state.user?.id)
    if (!peers.length) return null
    const unreadAt = (position: Message['position']) => {
      const sequence = BigInt(position)
      return peers.filter((reader) => BigInt(reader.lastReadMessageSeq) < sequence).length
    }
    const unread = unreadAt(message.position)
    if (nextSentPosition !== undefined && unread === unreadAt(nextSentPosition)) return null
    if (!unread) return '읽음'
    return room.kind === 'direct' ? '안 읽음' : unread
  })
  const highlight = useChat((state) => state.highlight?.id === message.id ? state.highlight : null)
  const reactionChange = useChat(
    (state) => state.changes['reaction:' + message.id],
  )
  const reply = useChat((state) => state.reply)
  const quick = useReactionPreferences((state) => state.quick)
  const live = useChat((state) => !state.native || state.online)
  const native = useChat((state) => state.native)
  const [summary, setSummary] = useState<ReactionSummary[]>([])
  const [picker, setPicker] = useState(false)
  const [localChange, setLocalChange] = useState(0)
  const [error, setError] = useState('')
  const pendingClick = useRef(false)
  const article = useRef<HTMLElement>(null)
  const surface = useRef<HTMLDivElement>(null)
  const toolbar = useRef<HTMLDivElement>(null)
  const [hovered, setHovered] = useState(false)
  const [keyboard, setKeyboard] = useState(false)
  const [dismissed, setDismissed] = useState(false)
  const enabled = canExtend(message) && (!native || message.delivery === 'sent')
  const own = !message.imported && userId === message.senderId
  const showTime = groupEnd || (own && message.delivery !== 'sent')
  const sentTime = time.format(message.sentAt)
  const showTools = (hovered || keyboard) && !dismissed && !editor && !picker
  const leaveTools = (target: EventTarget | null) => {
    if (target instanceof Node && (surface.current?.contains(target) || toolbar.current?.contains(target))) return
    setHovered(false)
  }
  useLayoutEffect(() => {
    if (highlight?.focus) article.current?.focus({ preventScroll: true })
  }, [highlight])

  useLayoutEffect(() => {
    if (!showTools || !surface.current || !toolbar.current) return
    const anchor = surface.current
    const tools = toolbar.current
    const viewport = anchor.closest('[data-virtuoso-scroller]')
    const item = anchor.closest('.entry')?.parentElement
    const metadata = article.current?.querySelector('.message-meta')
    const reactions = article.current?.querySelector('.reaction-line')
    const position = () => {
      const rect = anchor.getBoundingClientRect()
      const bounds = viewport?.getBoundingClientRect()
      const left = Math.max(4, bounds?.left ?? 0)
      const right = Math.min(window.innerWidth, bounds?.right ?? window.innerWidth) - 4
      const top = Math.max(0, bounds?.top ?? 0)
      const bottom = Math.min(window.innerHeight, bounds?.bottom ?? window.innerHeight)
      tools.style.maxWidth = Math.max(0, right - left) + 'px'
      const width = tools.offsetWidth
      const height = tools.offsetHeight
      if (width > right - left || height > bottom - top
        || rect.bottom <= top || rect.top >= bottom || rect.right <= left || rect.left >= right) {
        tools.style.visibility = 'hidden'
        return
      }

      const overlap = 6
      const aligned = own ? rect.right - width : rect.left
      const innerSide = own ? rect.left - width + overlap : rect.right - overlap
      // Prefer the bubble's lower corner. Try nearby positions when it covers adjacent content.
      const candidates = [
        [aligned, rect.bottom - overlap],
        [aligned, rect.bottom],
        [innerSide, rect.bottom - height + overlap],
        [aligned, rect.top - height + overlap],
      ].map(([x, y]) => ({
        x: Math.max(left, Math.min(x, right - width)),
        y: Math.max(top, Math.min(y, bottom - height)),
      }))
      const occupied = [
        metadata, reactions,
        item?.previousElementSibling?.querySelector('.msg-content, .room-system-message'),
        item?.nextElementSibling?.querySelector('.msg-content, .room-system-message'),
      ].flatMap((element) => element ? [element.getBoundingClientRect()] : [])
      occupied.push(new DOMRect(
        rect.left + 8, rect.top + 8, Math.max(0, rect.width - 16), Math.max(0, rect.height - 16),
      ))
      const covered = ({ x, y }: (typeof candidates)[number]) => occupied.reduce((area, target) =>
        area + Math.max(0, Math.min(x + width, target.right) - Math.max(x, target.left))
          * Math.max(0, Math.min(y + height, target.bottom) - Math.max(y, target.top)), 0)
      const best = candidates.reduce((best, candidate) => covered(candidate) < covered(best) ? candidate : best)
      tools.style.left = best.x + 'px'
      tools.style.top = best.y + 'px'
      tools.style.visibility = 'visible'
    }
    position()
    const resize = new ResizeObserver(position)
    resize.observe(anchor)
    resize.observe(tools)
    if (article.current) resize.observe(article.current)
    if (metadata) resize.observe(metadata)
    if (reactions) resize.observe(reactions)
    if (viewport) resize.observe(viewport)
    viewport?.addEventListener('scroll', position, { passive: true })
    window.addEventListener('resize', position)
    return () => {
      tools.style.visibility = 'hidden'
      resize.disconnect()
      viewport?.removeEventListener('scroll', position)
      window.removeEventListener('resize', position)
    }
  }, [showTools, own, readLabel, showTime])

  useEffect(() => {
    if (!enabled) return
    let current = true
    void messenger
      .reactions(message.roomId, message.id)
      .then((groups) => {
        if (current) setSummary(groups)
      })
      .catch((cause) => {
        if (current) setError(errorMessage(cause))
      })
    return () => {
      current = false
    }
  }, [enabled, message.roomId, message.id, reactionChange, localChange])

  const active = new Set(
    summary
      .filter((group) => group.members.some((member) => member.id === userId))
      .map((group) => group.reaction),
  )

  async function toggle(id: string) {
    trace('reaction_selected')
    if (!live) return
    if (!enabled || pendingClick.current) return
    pendingClick.current = true
    setError('')
    try {
      await messenger.toggleReaction(message.roomId, message.id, id)
      setLocalChange((value) => value + 1)
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      pendingClick.current = false
    }
  }

  return (
    <div className="entry" data-id={message.id} data-read-seq={message.delivery === 'sent' ? message.position : undefined}>
      {day && (
        <div className="date-rule">
          <span>{day}</span>
        </div>
      )}
      <article
        ref={article}
        tabIndex={0}
        className={
          'message' + (own ? ' own' : '') + (grouped ? ' grouped' : '')
          + (groupEnd ? '' : ' group-continues') + (highlight ? ' highlighted' : '')
        }
        aria-label={message.senderName + ' ' + sentTime}
        onFocus={(event) => {
          const movedInside = event.currentTarget.contains(event.relatedTarget)
          if (!movedInside) setDismissed(false)
          setKeyboard((previous) => event.target.matches(':focus-visible') || (movedInside && previous))
        }}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget)) setKeyboard(false)
        }}
        onKeyDown={(event) => {
          if (event.key === 'Escape' && showTools) {
            event.stopPropagation()
            setDismissed(true)
            event.currentTarget.focus({ preventScroll: true })
          }
        }}
      >
        {!own && !grouped && (
          <Avatar member={{ id: message.senderId, name: message.senderName }} />
        )}
        <div className="msg-content">
          {(!grouped || message.imported || (message.editedAt && !message.deleted)) && <div className="byline">
            {!grouped && <b>{message.senderName}</b>}
            {own && !grouped && <small>나</small>}
            {message.imported && <small title="가져온 대화 이력">{message.imported}</small>}
            {message.editedAt && !message.deleted && <small>수정됨</small>}
          </div>}
          <div className="message-body">
            <div className="message-surface" ref={surface}
              onMouseEnter={() => {
                setDismissed(false)
                setHovered(true)
              }}
              onMouseLeave={(event) => leaveTools(event.relatedTarget)}
            >
              {editor ?? <MessageContent message={message} userId={userId} />}
            </div>
            {(showTime || readLabel !== null) && <div className="message-meta">
              {showTime && <time>{sentTime}</time>}
              {showTime && own && <small data-delivery={message.delivery}>{deliveryLabels[message.delivery]}</small>}
              {readLabel !== null && <ReadReceipt roomId={message.roomId} position={message.position} label={readLabel} />}
            </div>}
          </div>
          <div className="reaction-line" aria-label="메시지 반응">
            {summary.map((group) => {
              const emoji = emojiById.get(group.reaction)
              const count = group.members.length
              if (!emoji || !count) return null
              const names = group.members
                .map((member) => member.name)
                .join(', ')
              return (
                <button
                  className={
                    'reaction-chip ' +
                    (active.has(group.reaction) ? 'mine' : '')
                  }
                  key={group.reaction}
                  data-reaction={group.reaction}
                  aria-pressed={active.has(group.reaction)}
                  aria-label={[emoji.label, count + '명', names].join(' · ')}
                  title={names}
                  disabled={!live}
                  onClick={() => void toggle(group.reaction)}
                >
                  <span>{emoji.emoji}</span>
                  <b>{count}</b>
                </button>
              )
            })}
            {error && (
              <small className="error" role="alert">
                {error}
              </small>
            )}
          </div>
        </div>
        <div
          ref={toolbar}
          className="toolbar"
          onMouseLeave={(event) => leaveTools(event.relatedTarget)}
          role="toolbar"
          aria-label="메시지 도구"
          title={enabled ? undefined : '공통 메시지 ID를 확인할 수 없습니다.'}
        >
          {quick.map((id) => {
            const emoji = emojiById.get(id)!
            return (
              <button
                key={id}
                title={emoji.label}
                aria-label={emoji.label + ' 빠른 반응'}
                disabled={!enabled || !live}
                aria-pressed={active.has(id)}
                onClick={() => void toggle(id)}
              >
                {emoji.emoji}
              </button>
            )
          })}
          <button
            className="tool-sep"
            title="전체 리액션"
            aria-label="전체 리액션"
            disabled={!enabled || !live}
            onClick={() => setPicker(true)}
          >
            <SmilePlus />
          </button>
          <span className="disabled-tool" title="스레드 열기 · 준비 중">
            <button disabled aria-label="스레드 열기">
              <MessageSquareMore />
            </button>
          </span>
          <button
            title="답장"
            aria-label="답장"
            disabled={!enabled}
            onClick={() => { trace('reply_selected'); reply(message.roomId, message) }}
          >
            <Reply />
          </button>
          <button
            title="더보기"
            aria-label="더보기"
            onClick={(event) => showMenu(message, event.currentTarget)}
          >
            <Ellipsis />
          </button>
        </div>
        {picker && (
          <ReactionPicker
            active={active}
            close={() => setPicker(false)}
            choose={(id) => {
              setPicker(false)
              void toggle(id)
            }}
          />
        )}
      </article>
    </div>
  )
})
