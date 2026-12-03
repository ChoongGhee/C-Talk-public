import { useEffect, useRef, useState } from 'react'
import { flushSync } from 'react-dom'
import {
  AtSign,
  BarChart3,
  Reply,
  SendHorizontal,
  Smile,
  X,
} from 'lucide-react'
import { Modal } from '../ui'
import { trace } from '../diagnostics'
import { errorMessage, type Member, type Room } from './bridge'
import { PollComposer } from './Poll'
import { noMentions, useChat } from './store'

const emojis = ['👍', '❤️', '🎉', '👀', '🙌', '😊', '🚀', '✨']

type SlashCommand = {
  name: string
  alias?: string
  description: string
  run?: () => void
}

export function Composer({ room, onSearch }: { room?: Room; onSearch?: () => void }) {
  const roomId = useChat((state) => state.roomId)
  const peer = useChat((state) => state.peer)
  const peerId = roomId ? '' : peer?.member.userId ?? ''
  const direct = useChat((state) => state.directDrafts[peerId])
  const canSend = useChat((state) => room ? !state.native || (state.online && !room.archived)
    : !roomId && state.online && peer?.phase === 'new')
  const text = useChat((state) => roomId ? state.drafts[roomId] ?? '' : direct?.text ?? '')
  const selected = useChat(
    (state) => state.draftMentions[roomId] ?? noMentions,
  )
  const members = useChat((state) => state.members)
  const draft = useChat((state) => state.draft)
  const send = useChat((state) => state.send)
  const replyTo = useChat((state) => room ? state.replies[roomId] : undefined)
  const clearReply = useChat((state) => state.reply)
  const input = useRef<HTMLTextAreaElement>(null)
  const composing = useRef(false)
  const busy = useRef(false)
  const [sending, setSending] = useState(false)
  const [smiles, setSmiles] = useState(false)
  const [poll, setPoll] = useState(false)
  const [help, setHelp] = useState(false)
  const [error, setError] = useState('')
  const [caret, setCaret] = useState(text.length)
  const [dismissed, setDismissed] = useState(false)
  const [candidate, setCandidate] = useState<number | null>(null)
  const oversized = new TextEncoder().encode(text.trim()).length > 4096
  const selectedRange = selected.some(
    (range) => range.start < caret && caret <= range.end,
  )
  const match =
    room && !dismissed &&
    !selectedRange &&
    text.slice(0, caret).match(/(?:^|\s)@([^\s@]*)$/u)
  const needle = match ? match[1].toLowerCase() : ''
  const mentionMatches = match
    ? members.filter(
        (member) =>
          member.name.toLowerCase().includes(needle) ||
          member.id.includes(needle),
      )
    : []
  const commands: SlashCommand[] = [
    { name: 'help', description: '사용 가능한 명령어 보기', run: () => setHelp(true) },
    { name: 'poll', alias: '투표', description: '투표 만들기', run: room && canSend ? () => setPoll(true) : undefined },
    { name: 'search', description: '현재 대화방에서 메시지 검색', run: onSearch },
  ]
  const availableCommands = commands.filter((command) => command.run)
  const commandQuery = !dismissed && !direct?.attempt && caret === text.length
    ? /^[ \t]*\/([\p{L}\p{N}_-]*)[ \t]*$/u.exec(text)?.[1].toLowerCase()
    : undefined
  const commandMatches = commandQuery === undefined ? [] : availableCommands.filter(
    ({ name, alias }) => name.startsWith(commandQuery) || alias?.startsWith(commandQuery),
  )
  const exactCommand = commandMatches.find(({ name, alias }) => name === commandQuery || alias === commandQuery)
  const suggestionList = match ? 'mention-candidates' : commandMatches.length ? 'slash-commands' : undefined
  const suggestionCount = match ? mentionMatches.length : commandMatches.length
  const defaultCandidate = match ? 0 : exactCommand ? commandMatches.indexOf(exactCommand) : -1
  const highlighted = Math.min(candidate ?? defaultCandidate, suggestionCount - 1)

  useEffect(() => {
    if (replyTo) input.current?.focus()
  }, [replyTo])

  function insert(
    value: string,
    start = input.current?.selectionStart ?? text.length,
    end = input.current?.selectionEnd ?? start,
    member?: Member,
  ) {
    const next = text.slice(0, start) + value + text.slice(end)
    const range = member
      ? { userId: member.id, start, end: start + value.length - 1 }
      : undefined
    flushSync(() => draft(roomId, next, range))
    const position = start + value.length
    input.current?.focus()
    input.current?.setSelectionRange(position, position)
    setCaret(position)
    setCandidate(null)
  }

  function pick(member: Member) {
    if (!match) return
    insert('@' + member.name + ' ', caret - match[1].length - 1, caret, member)
    setDismissed(true)
  }

  function runCommand(command: SlashCommand) {
    if (!command.run || composing.current || busy.current) return
    if (roomId) draft(roomId, '')
    else useChat.getState().draftDirect(peerId, '')
    setCaret(0)
    setCandidate(null)
    input.current?.focus()
    command.run()
  }

  async function transmit() {
    if (!canSend || composing.current || busy.current || !text.trim() || oversized) return
    if (!room) {
      trace('message_send')
      await useChat.getState().sendDirect(peerId)
      return
    }
    busy.current = true
    trace('message_send')
    setSending(true)
    setError('')
    try {
      await send(room.id, text)
      setCaret(0)
      input.current?.focus()
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      busy.current = false
      setSending(false)
    }
  }

  return (
    <div className="compose-wrap">
      {direct?.sending && <p className="empty peer-send-status" role="status">첫 메시지를 보내는 중입니다.</p>}
      {direct?.attempt && !direct.sending && <p className="empty peer-send-status" role="status">
        전송 결과를 확인하지 못했습니다. 다시 시도하면 같은 요청을 확인합니다.
      </p>}
      {(error || direct?.error || oversized) && (
        <p className="error" role="alert">
          {oversized
            ? '메시지는 UTF-8 기준 4,096바이트까지 보낼 수 있습니다.'
            : direct?.error || error}
        </p>
      )}
      <div className="composer">
        {replyTo && (
          <div className="reply-preview">
            <Reply size={15} />
            <div>
              <b>{replyTo.senderName}에게 답장</b>
              <span>{replyTo.text}</span>
            </div>
            <button
              className="icon"
              aria-label="답장 취소"
              onClick={() => {
                clearReply(roomId)
                input.current?.focus()
              }}
            >
              <X size={15} />
            </button>
          </div>
        )}
        {selected.length > 0 && (
          <div className="draft-mentions" aria-label="선택한 멘션">
            {selected.map((range) => (
              <mark data-user-id={range.userId} key={range.start}>
                {text.slice(range.start, range.end)}{' '}
                <small>· {range.userId}</small>
              </mark>
            ))}
          </div>
        )}
        {match && (
          <div
            className="suggest"
            role="listbox"
            id="mention-candidates"
            aria-label="멘션 후보"
          >
            {mentionMatches.length ? (
              mentionMatches.map((member, index) => (
                <button
                  role="option"
                  aria-selected={index === highlighted}
                  id={'mention-candidates-' + index}
                  key={member.id}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => pick(member)}
                >
                  {member.name} <small>· {member.id}</small>
                </button>
              ))
            ) : (
              <small>일치하는 참여자가 없습니다.</small>
            )}
          </div>
        )}
        {commandMatches.length > 0 && (
          <div className="suggest" role="listbox" id="slash-commands" aria-label="슬래시 명령어">
            {commandMatches.map((command, index) => (
              <button
                type="button"
                role="option"
                tabIndex={-1}
                aria-selected={index === highlighted}
                id={'slash-commands-' + index}
                key={command.name}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => runCommand(command)}
              >
                <b>/{command.name}</b> <small>{command.description}</small>
              </button>
            ))}
          </div>
        )}
        <textarea
          ref={input}
          aria-label="메시지 작성"
          placeholder={room?.selfChat ? '나에게 메시지 보내기'
            : (peer?.member.displayName ?? room?.name ?? '대화방') + '에 메시지 보내기'}
          aria-controls={suggestionList}
          aria-activedescendant={
            suggestionList && highlighted >= 0
              ? suggestionList + '-' + highlighted
              : undefined
          }
          value={text}
          readOnly={Boolean(direct?.attempt)}
          rows={2}
          onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
          onChange={(event) => {
            if (roomId) draft(roomId, event.target.value)
            else useChat.getState().draftDirect(peerId, event.target.value)
            setCaret(event.target.selectionStart)
            setDismissed(false)
            setCandidate(null)
          }}
          onCompositionStart={() => {
            composing.current = true
          }}
          onCompositionEnd={() => {
            composing.current = false
          }}
          onKeyDown={(event) => {
            if (
              composing.current ||
              event.nativeEvent.isComposing ||
              event.nativeEvent.keyCode === 229
            ) {
              if (event.key === 'Enter') event.preventDefault()
              return
            }
            if (event.key === 'Escape' && suggestionList) {
              event.preventDefault()
              setDismissed(true)
              setCandidate(null)
              return
            }
            if (
              suggestionCount &&
              (event.key === 'ArrowDown' || event.key === 'ArrowUp')
            ) {
              event.preventDefault()
              const down = event.key === 'ArrowDown'
              const next = highlighted < 0
                ? (down ? 0 : suggestionCount - 1)
                : (highlighted + (down ? 1 : -1) + suggestionCount) % suggestionCount
              setCandidate(next)
              return
            }
            if (event.key !== 'Enter' || event.shiftKey) return
            event.preventDefault()
            if (mentionMatches[highlighted]) pick(mentionMatches[highlighted])
            else if (commandMatches[highlighted]) runCommand(commandMatches[highlighted])
            else void transmit()
          }}
        />
        <div className="compose-actions">
          <div>
            {room && (
              <>
                <button
                  className="icon"
                  aria-label="투표 만들기"
                  title="투표 만들기 · /투표"
                  onClick={() => setPoll(true)}
                >
                  <BarChart3 />
                </button>
                <button
                  className="icon"
                  aria-label="멘션 추가"
                  title="멘션 추가"
                  onClick={() => {
                    const position = input.current?.selectionStart ?? text.length
                    insert(
                      position > 0 && !/\s/u.test(text[position - 1]) ? ' @' : '@',
                    )
                    setDismissed(false)
                  }}
                >
                  <AtSign />
                </button>
                <button
                  className="icon"
                  title="이모지 입력"
                  aria-label="이모지 입력"
                  onClick={() => setSmiles(true)}
                >
                  <Smile />
                </button>
              </>
            )}
          </div>
          <div>
            <span className="send-hint">Shift + Enter 줄바꿈</span>
            <button
              className="send-btn"
              aria-label={direct?.attempt && !direct.sending ? '전송 다시 시도' : '메시지 전송'}
              title="메시지 전송 (Enter)"
              disabled={!canSend || sending || direct?.sending || !text.trim() || oversized}
              onClick={() => exactCommand ? runCommand(exactCommand) : void transmit()}
            >
              <SendHorizontal size={16} />
            </button>
          </div>
        </div>
      </div>
      {room && poll && (
        <PollComposer
          roomId={room.id}
          close={() => setPoll(false)}
          submitted={() => setPoll(false)}
        />
      )}
      {help && (
        <Modal title="사용 가능한 명령어" close={() => setHelp(false)}>
          <dl>
            {availableCommands.map(({ name, alias, description }) => (
              <div key={name}>
                <dt><b>/{name}</b>{alias && <small> · /{alias}</small>}</dt>
                <dd>{description}</dd>
              </div>
            ))}
          </dl>
        </Modal>
      )}
      {room && smiles && (
        <Modal title="이모지 입력" close={() => setSmiles(false)}>
          <div className="emoji-grid">
            {emojis.map((emoji) => (
              <button
                key={emoji}
                onClick={() => {
                  const start = input.current?.selectionStart ?? text.length
                  const end = input.current?.selectionEnd ?? start
                  setSmiles(false)
                  requestAnimationFrame(() => insert(emoji, start, end))
                }}
              >
                {emoji}
              </button>
            ))}
          </div>
        </Modal>
      )}
    </div>
  )
}
