import { memo, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { Ellipsis, MessageSquareMore, Reply, SmilePlus } from 'lucide-react'
import { isMenuKey, type MenuAnchor } from '../ContextMenu'
import { Avatar } from './Avatar'
import { MessageAttachments } from './Attachments'
import { trace } from '../diagnostics'
import {
  errorMessage,
  messenger,
  type Message,
  type ReactionSummary,
} from './bridge'
import { customReactionName, EmojiPalette, emojiById, ReactionGlyph, reactionLabel, useReactionPreferences } from './reactions'
import { useCustomEmoji } from './customEmoji'
import { PickerPopover } from './PickerPopover'
import { useChat } from './store'
import { PollCard } from './Poll'
import { MessageText } from './MessageText'
import { isEmojiOnly } from './emojiText'
import { PeopleList, PeoplePopover } from './PeoplePopover'
import { ReadReceipt, readParticipants } from './ReadReceipt'
import { canRespondToMessage, replyToMessage } from './messageActions'
import { LinkPreview } from './LinkPreview'
import { isVisualAttachment } from './attachmentTransfer'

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
              <span>{original.text || original.attachments?.[0]?.name}</span>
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

const MessageContent = memo(function MessageContent({ message, userId, searchTerm }: {
  message: Message
  userId?: string
  searchTerm?: string
}) {
  const catalog = useCustomEmoji()?.catalog
  const native = useChat((state) => state.native)
  if (message.isPoll) return <PollCard message={message} />
  const emojiText = catalog?.size && message.text.includes(':ctalk/')
    ? message.text.replace(/:ctalk\/([a-z0-9][a-z0-9_-]{1,23}):/g, (token, name: string) => catalog.has(name) ? '🙂' : token)
    : message.text
  const emoji = !message.deleted && !message.mentions.length && !message.attachments?.length && isEmojiOnly(emojiText)
  const body = message.text && <MessageText message={message} userId={userId} searchTerm={searchTerm} />
  const visual = message.attachments?.filter(isVisualAttachment) ?? []
  const files = visual.length ? message.attachments?.filter((file) => !isVisualAttachment(file)) : message.attachments
  const content = <>
    {message.replyTo && <ReplyQuote roomId={message.roomId} id={message.replyTo} />}
    {emoji ? <span className="emoji-message">{body}</span> : body}
    {native && !message.deleted && !message.system && !emoji && <LinkPreview text={message.text} />}
    <MessageAttachments message={message} files={files} />
  </>
  if (!visual.length) return <div className={emoji ? 'emoji-content' : 'bubble'}>{content}</div>
  return <div className="message-media">
    {(message.replyTo || body || Boolean(files?.length)) && <div className="bubble">{content}</div>}
    <MessageAttachments message={message} files={visual} visual />
  </div>
})

export const MessageRow = memo(function MessageRow({
  message,
  day,
  grouped,
  groupEnd,
  nextSentPosition,
  showMenu,
  menuOpen,
  editor,
}: {
  message: Message
  day: string | null
  grouped: boolean
  groupEnd: boolean
  nextSentPosition?: Message['position']
  showMenu: (message: Message, anchor: MenuAnchor) => void
  menuOpen: boolean
  editor?: ReactNode
}) {
  const userId = useChat((state) => state.user?.id)
  const readLabel = useChat((state) => {
    if (!message.senderId || message.delivery !== 'sent' || message.imported || message.deleted) return null
    const room = state.rooms.find((item) => item.id === message.roomId)
    if (!room?.memberReads || room.selfChat) return null
    const { readCount, unread } = readParticipants(room.memberReads, message.senderId, message.position)
    if (!readCount && !unread.length) return null
    if (nextSentPosition !== undefined
      && unread.length === readParticipants(room.memberReads, message.senderId, nextSentPosition).unread.length) return null
    if (!unread.length) return '읽음'
    return room.kind === 'direct' ? '안 읽음' : unread.length
  })
  const highlight = useChat((state) => state.highlight?.id === message.id ? state.highlight : null)
  const reactionChange = useChat(
    (state) => state.changes['reaction:' + message.id],
  )
  const quick = useReactionPreferences((state) => state.quick)
  const live = useChat((state) => !state.native || state.online)
  const native = useChat((state) => state.native)
  const [summary, setSummary] = useState<ReactionSummary[]>([])
  const [picker, setPicker] = useState(false)
  const pickerId = useId()
  const pickerButton = useRef<HTMLButtonElement>(null)
  const emojiCatalog = useCustomEmoji()?.catalog
  const [localChange, setLocalChange] = useState(0)
  const [error, setError] = useState('')
  const pendingClick = useRef(false)
  const followReaction = useRef<{ id: string; generation: number; highlight: ReturnType<typeof useChat.getState>['highlight'] } | null>(null)
  const article = useRef<HTMLElement>(null)
  const surface = useRef<HTMLDivElement>(null)
  const toolbar = useRef<HTMLDivElement>(null)
  const [hovered, setHovered] = useState(false)
  const [keyboard, setKeyboard] = useState(false)
  const [dismissed, setDismissed] = useState(false)
  const enabled = canRespondToMessage(message, native)
  const own = userId !== undefined && userId === message.senderId
  const showDelivery = own && !message.imported
  const showTime = groupEnd || (showDelivery && message.delivery !== 'sent')
  const sentTime = time.format(message.sentAt)
  const pickerOpen = picker && enabled && live && !editor
  const showTools = !editor && (pickerOpen || ((hovered || keyboard) && !dismissed))

  useEffect(() => { if (picker && !pickerOpen) setPicker(false) }, [picker, pickerOpen])
  function closePicker(restore: boolean) {
    setPicker(false)
    if (restore && pickerButton.current?.isConnected) {
      setKeyboard(true)
      pickerButton.current.focus({ preventScroll: true })
    }
  }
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

  useLayoutEffect(() => {
    const follow = followReaction.current
    if (!follow || !summary.some(({ reaction, members }) =>
      reaction === follow.id && members.some(({ id }) => id === userId))) return
    followReaction.current = null
    const state = useChat.getState()
    const head = state.rooms.find(({ id }) => id === message.roomId)?.headMessageSeq
    if (state.generation === follow.generation && (!state.highlight || state.highlight === follow.highlight)
      && !state.after && state.rows.at(-1)?.id === message.id
      && (!head || BigInt(message.position) >= BigInt(head))) {
      useChat.setState({ bottomTarget: { messageId: message.id } })
    }
  }, [summary, userId, message])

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
    const { generation, highlight, rows, after } = useChat.getState()
    followReaction.current = null
    try {
      const result = await messenger.toggleReaction(message.roomId, message.id, id)
      const added = result === true || (typeof result === 'string' && !active.has(id))
      if (added && !after && rows.at(-1)?.id === message.id) followReaction.current = { id, generation, highlight }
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
          + (groupEnd ? '' : ' group-continues') + (highlight && !highlight.searchTerm ? ' highlighted' : '')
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
          if (!editor && !picker && event.target === event.currentTarget && surface.current && isMenuKey(event.nativeEvent)) {
            event.preventDefault()
            showMenu(message, { element: surface.current, focus: event.currentTarget })
            return
          }
          if (event.key === 'Escape' && showTools) {
            event.stopPropagation()
            setDismissed(true)
            event.currentTarget.focus({ preventScroll: true })
          }
        }}
      >
        {!own && !grouped && (
          <Avatar member={message.senderId ? { id: message.senderId, name: message.senderName } : undefined} />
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
              onContextMenu={(event) => {
                if (event.defaultPrevented || editor || picker || !article.current) return
                event.preventDefault()
                showMenu(message, {
                  element: event.currentTarget,
                  focus: article.current,
                  point: { x: event.clientX, y: event.clientY },
                })
              }}
              onMouseEnter={() => {
                setDismissed(false)
                setHovered(true)
              }}
              onMouseLeave={(event) => leaveTools(event.relatedTarget)}
            >
              {editor ?? <MessageContent message={message} userId={userId} searchTerm={highlight?.searchTerm} />}
            </div>
            {(showTime || readLabel !== null) && <div className="message-meta">
              {showTime && <time>{sentTime}</time>}
              {showTime && showDelivery && <small data-delivery={message.delivery}>{deliveryLabels[message.delivery]}</small>}
              {readLabel !== null && message.senderId && <ReadReceipt roomId={message.roomId} position={message.position}
                senderId={message.senderId} label={readLabel} />}
            </div>}
          </div>
          <div className="reaction-line" aria-label="메시지 반응">
            {summary.map((group) => {
              const label = reactionLabel(group.reaction)
              const count = group.members.length
              if (!count) return null
              return (
                <PeoplePopover key={group.reaction} label={label + ' 반응 참여자'} button={{
                  className: 'reaction-chip' + (active.has(group.reaction) ? ' mine' : ''),
                  'data-reaction': group.reaction,
                  'aria-pressed': active.has(group.reaction),
                  'aria-label': label + ' · ' + count + '명',
                  disabled: !live,
                  onClick: () => void toggle(group.reaction),
                  children: <><ReactionGlyph id={group.reaction} /><b>{count}</b></>,
                }}>
                  <strong>{label} · {count}명</strong>
                  <PeopleList members={group.members} />
                </PeoplePopover>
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
            const label = reactionLabel(id)
            const name = customReactionName(id)
            const available = emojiById.has(id) || Boolean(name && emojiCatalog?.has(name))
            return (
              <button
                key={id}
                title={label}
                aria-label={label + ' 빠른 반응'}
                disabled={!enabled || !live || !available}
                aria-pressed={active.has(id)}
                onClick={() => void toggle(id)}
              >
                <ReactionGlyph id={id} />
              </button>
            )
          })}
          <button
            ref={pickerButton}
            className="tool-sep"
            title="전체 리액션"
            aria-label="전체 리액션"
            aria-haspopup="dialog"
            aria-expanded={pickerOpen}
            aria-controls={pickerOpen ? pickerId : undefined}
            disabled={!enabled || !live}
            onClick={() => { if (pickerOpen) closePicker(true); else setPicker(true) }}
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
            onClick={() => replyToMessage(message)}
          >
            <Reply />
          </button>
          <button
            title="더보기"
            aria-label="더보기"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            onClick={(event) => {
              if (article.current) showMenu(message, { element: event.currentTarget, focus: article.current })
            }}
          >
            <Ellipsis />
          </button>
        </div>
        {pickerOpen && pickerButton.current && <PickerPopover anchor={pickerButton.current}
          id={pickerId} label="전체 리액션" close={closePicker}>
          <EmojiPalette active={active} choose={(item) => {
            if (item.kind !== 'emoji') return
            closePicker(true)
            void toggle(item.id)
          }} />
        </PickerPopover>}
      </article>
    </div>
  )
})
