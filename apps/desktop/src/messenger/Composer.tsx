import { hasWindowsPicker, pickWebFiles } from './filePicker'
import { useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react'
import { flushSync } from 'react-dom'
import {
  AtSign,
  BarChart3,
  Paperclip,
  Reply,
  SendHorizontal,
  Smile,
  X,
} from 'lucide-react'
import { trace } from '../diagnostics'
import { errorMessage, everyoneMentionId, type Member, type Room } from './bridge'
import type { DirectorySnapshot } from './MemberDirectory'
import { PollComposer } from './Poll'
import { EmojiPalette } from './reactions'
import { PickerPopover } from './PickerPopover'
import { useCustomEmoji, type CustomContentKind } from './customEmoji'
import { noMentions, useChat } from './store'
import { useAttachmentDrop } from './useAttachmentDrop'
import { AttachmentDraftList } from './Attachments'
import {
  attachmentLimit, chooseAttachmentFiles, type AttachmentSource, clipboardImages, isGif, nativeClipboardGif, releaseSelectedAttachments,
} from './attachmentTransfer'

type TextSelection = { start: number; end: number; direction: 'forward' | 'backward' | 'none' }
type PickerSelection = TextSelection & { mode: CustomContentKind; roomId: string }
type SlashCommand = {
  name: string
  alias?: string
  description: string
  run?: () => void
}

export function Composer({ conversation, room, onSearch, onCommandResponse, directory }: {
  conversation: RefObject<HTMLElement | null>
  room?: Room
  onSearch?: () => void
  onCommandResponse: (content: ReactNode) => void
  directory: DirectorySnapshot | null
}) {
  const roomId = useChat((state) => state.roomId)
  const peer = useChat((state) => state.peer)
  const peerId = roomId ? '' : peer?.member.userId ?? ''
  const direct = useChat((state) => state.directDrafts[peerId])
  const attachmentKey = peer ? 'peer:' + peer.member.userId : roomId
  const attachments = useChat((state) => state.attachmentDrafts[attachmentKey])
  const gif = useChat((state) => state.gifSends[attachmentKey])
  const gifsAvailable = useCustomEmoji()?.gifsAvailable
  const native = useChat((state) => state.native)
  const hasAttachments = Boolean(attachments?.files.length)
  const [choosing, setChoosing] = useState(false)
  const canSend = useChat((state) => room ? !state.native || (state.online && !room.archived)
    : !roomId && state.online && peer?.phase === 'new')
  const text = useChat((state) => roomId ? state.drafts[roomId] ?? '' : direct?.text ?? '')
  const selected = useChat(
    (state) => state.draftMentions[roomId] ?? noMentions,
  )
  const members = useChat((state) => state.members)
  const mentionDetails = useMemo(() => {
    const organizations = new Map(directory?.organizations.map((org) => [org.organizationId, org.name]))
    return new Map(directory?.members.map(({ userId, profile }) => [
      userId,
      [organizations.get(profile.organizationId ?? ''), profile.jobGrade, profile.position]
        .filter(Boolean).join(' · '),
    ]))
  }, [directory])
  const draft = useChat((state) => state.draft)
  const send = useChat((state) => state.send)
  const replyTo = useChat((state) => room ? state.replies[roomId] : undefined)
  const clearReply = useChat((state) => state.reply)
  const input = useRef<HTMLTextAreaElement>(null)
  const emojiButton = useRef<HTMLButtonElement>(null)
  const gifButton = useRef<HTMLButtonElement>(null)
  const pickerId = useId()
  const composing = useRef(false)
  const busy = useRef(false)
  const [sending, setSending] = useState(false)
  const [selection, setSelection] = useState<PickerSelection | null>(null)
  const picker = selection?.roomId === roomId ? selection : null
  const pickerAnchor = picker?.mode === 'gif' ? gifButton.current : emojiButton.current
  const [poll, setPoll] = useState<{ commandText?: string } | null>(null)
  const [error, setError] = useState('')
  const [validation, setValidation] = useState<{ message: string }>()
  useEffect(() => {
    if (!validation) return
    const timer = window.setTimeout(() => setValidation(undefined), 6000)
    return () => window.clearTimeout(timer)
  }, [validation])
  const [caret, setCaret] = useState(text.length)
  const [dismissed, setDismissed] = useState(false)
  const [candidate, setCandidate] = useState<number | null>(null)
  const oversized = new TextEncoder().encode(text.trim()).length > 4096
  const selectedRange = selected.some(
    (range) => range.start < caret && caret <= range.end,
  )
  const match =
    room && !poll && !picker && !dismissed &&
    !selectedRange &&
    text.slice(0, caret).match(/(?:^|\s)@([^\s@]*)$/u)
  const needle = match ? match[1].toLowerCase() : ''
  const mentionMatches = match
    ? [...members.filter((member) => member.name.toLowerCase().includes(needle)),
        ...(room?.everyoneMentions && 'everyone'.startsWith(needle) ? [{ id: everyoneMentionId, name: 'everyone' }] : [])]
    : []
  const commands: SlashCommand[] = [
    { name: 'help', description: '사용 가능한 명령어 보기', run: showHelp },
    { name: 'poll', alias: '투표', description: '투표 만들기', run: room && canSend ? () => openPoll(true) : undefined },
    { name: 'search', description: '현재 대화방에서 메시지 검색', run: onSearch },
  ]
  const availableCommands = commands.filter((command) => command.run)
  const typedCommand = /^[ \t]*\/([\p{L}\p{N}_-]*)[ \t]*$/u.exec(text)?.[1].toLowerCase()
  const commandQuery = !poll && !picker && !dismissed && !direct?.attempt && !hasAttachments && caret === text.length ? typedCommand : undefined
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

  useEffect(() => { setSelection(null) }, [roomId])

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
    flushSync(() => {
      if (roomId) draft(roomId, next, range)
      else useChat.getState().draftDirect(peerId, next)
    })
    const position = start + value.length
    input.current?.focus({ preventScroll: true })
    input.current?.setSelectionRange(position, position)
    setCaret(position)
    setCandidate(null)
  }

  function pick(member: Member) {
    if (!match) return
    insert('@' + member.name + ' ', caret - match[1].length - 1, caret, member)
    setDismissed(true)
  }

  function showHelp() {
    onCommandResponse(<>
      <p>사용 가능한 명령어</p>
      <dl className="command-help-list">
        {availableCommands.map(({ name, alias, description }) => (
          <div key={name}>
            <dt><code>/{name}</code>{alias && <> · <code>/{alias}</code></>}</dt>
            <dd>{description}</dd>
          </div>
        ))}
      </dl>
    </>)
  }

  function runCommand(command: SlashCommand) {
    if (!command.run || composing.current || busy.current) return
    if (command.name === 'poll') {
      command.run()
      return
    }
    if (roomId) draft(roomId, '')
    else useChat.getState().draftDirect(peerId, '')
    setCaret(0)
    setCandidate(null)
    input.current?.focus()
    command.run()
  }

  function openPoll(fromCommand = false) {
    if (!canSend || composing.current || busy.current || attachments?.sending || attachments?.attempt) return
    setDismissed(true)
    setCandidate(null)
    setSelection(null)
    setPoll({ commandText: fromCommand || typedCommand === 'poll' || typedCommand === '투표' ? text : undefined })
  }

  function closePicker(restore = true) {
    if (!picker) return
    setSelection(null)
    if (restore) input.current?.focus({ preventScroll: true })
    input.current?.setSelectionRange(picker.start, picker.end, picker.direction)
  }

  function openPicker(mode: CustomContentKind) {
    const field = input.current
    if (!field || composing.current || busy.current) return
    if (picker?.mode === mode) closePicker()
    else setSelection({
      mode, roomId, start: field.selectionStart, end: field.selectionEnd, direction: field.selectionDirection,
    })
  }

  function closePoll(published = false) {
    if (!input.current) return
    if (published && room) {
      const state = useChat.getState()
      if (poll?.commandText !== undefined && state.drafts[room.id] === poll.commandText) {
        draft(room.id, '')
        setCaret(0)
      }
      if (state.roomId === room.id && state.historical)
        void state.select(room.id, state.peer?.phase === 'room' ? state.peer : null)
    }
    setPoll(null)
    requestAnimationFrame(() => input.current?.focus({ preventScroll: true }))
  }

  async function transmit() {
    if (!canSend || composing.current || busy.current || gif?.sending || attachments?.sending || (!text.trim() && !hasAttachments) || oversized) return
    if (hasAttachments) {
      trace('message_send')
      await useChat.getState().sendAttachments(attachmentKey, roomId, text)
      return
    }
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

  const canAttach = native && canSend && !sending && !direct?.attempt && !attachments?.sending && !attachments?.attempt && !poll
  const canSendGif = canAttach && !gif?.sending && !direct?.sending
  const retrying = (!attachments?.sending && (attachments?.attempt || (hasAttachments && attachments?.error)))
    || (direct?.attempt && !direct.sending)
  const addFiles = useCallback((files: AttachmentSource[], fromClipboard = false) => {
    if (!files.length) return
    const message = useChat.getState().addAttachments(attachmentKey, files, fromClipboard)
    setValidation(message ? { message } : undefined)
  }, [attachmentKey])
  const generation = useChat((state) => state.generation)
  useAttachmentDrop(conversation, canAttach && !choosing && !direct?.sending && !gif?.sending, generation, addFiles)

  function sameDestination(before: ReturnType<typeof useChat.getState>) {
    const after = useChat.getState()
    return after.user?.id === before.user?.id && after.generation === before.generation
  }

  async function chooseFiles() {
    if (!canAttach || choosing) return
    trace('attachment_picker')
    const limit = attachmentLimit - (attachments?.files.length ?? 0)
    if (!limit) {
      setValidation({ message: '메시지에 파일을 최대 10개 첨부할 수 있습니다.' })
      return
    }
    const before = useChat.getState()
    setChoosing(true)
    setValidation(undefined)
    try {
      const files = await (hasWindowsPicker ? chooseAttachmentFiles(limit) : pickWebFiles('', true))
      if (sameDestination(before)) addFiles(files)
      else releaseSelectedAttachments(files)
    } catch (cause) {
      if (sameDestination(before)) setValidation({ message: errorMessage(cause) })
    } finally {
      setChoosing(false)
    }
  }

  return (
    <div className="compose-wrap">
      {direct?.sending && <p className="empty peer-send-status" role="status">첫 메시지를 보내는 중입니다.</p>}
      {direct?.attempt && !direct.sending && <p className="empty peer-send-status" role="status">
        전송 결과를 확인하지 못했습니다. 다시 시도하면 같은 요청을 확인합니다.
      </p>}
      {gif?.sending && <p className="empty peer-send-status" role="status">GIF 전송 중…</p>}
      {gif?.error && <div className="gif-send-error">
        <small className="error" role="alert">{gif.error}</small>
        {gif.attempt && <button className="secondary" type="button" disabled={!canSendGif}
          onClick={() => void useChat.getState().sendGif(attachmentKey, roomId)}>GIF 전송 다시 확인</button>}
      </div>}
      {(error || direct?.error || attachments?.error || oversized) && (
        <p className="error" role="alert">
          {oversized
            ? '메시지는 UTF-8 기준 4,096바이트까지 보낼 수 있습니다.'
            : attachments?.error || direct?.error || error}
        </p>
      )}
      {validation && <div className="attachment-validation">
        <p className="error" role="alert">{validation.message}</p>
        <button type="button" className="icon" aria-label="첨부 안내 닫기" onClick={() => setValidation(undefined)}>
          <X size={15} />
        </button>
      </div>}
      <div className="composer" data-attachment-drop="">
        {replyTo && (
          <div className="reply-preview">
            <Reply size={15} />
            <div>
              <b>{replyTo.senderName}에게 답장</b>
              <span>{replyTo.text || replyTo.attachments?.[0]?.name}</span>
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
              <mark key={range.start} title={mentionDetails.get(range.userId) || undefined}>
                {text.slice(range.start, range.end)}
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
              mentionMatches.map((member, index) => {
                const details = member.id === everyoneMentionId ? '채팅방 전체 참여자' : mentionDetails.get(member.id)
                return <button
                  type="button"
                  className="mention-option"
                  role="option"
                  aria-selected={index === highlighted}
                  id={'mention-candidates-' + index}
                  key={member.id}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => pick(member)}
                >
                  <b>{member.name}</b> {details && <small>{details}</small>}
                </button>
              })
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
        {hasAttachments && attachments && <AttachmentDraftList files={attachments.files} sending={Boolean(attachments.sending)}
          locked={Boolean(attachments.attempt)} failed={Boolean(attachments.error)}
          remove={(id) => useChat.getState().removeAttachment(attachmentKey, id)} />}
        <textarea
          ref={input}
          aria-label="메시지 작성"
          data-clipboard-images={canAttach ? '' : undefined}
          placeholder={room?.selfChat ? '나에게 메시지 보내기'
            : (peer?.member.displayName ?? room?.name ?? '대화방') + '에 메시지 보내기'}
          aria-controls={suggestionList}
          aria-activedescendant={
            suggestionList && highlighted >= 0
              ? suggestionList + '-' + highlighted
              : undefined
          }
          value={text}
          readOnly={Boolean(direct?.attempt || attachments?.attempt)}
          rows={2}
          onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
          onPaste={(event) => {
            if (!canAttach) return
            const images = clipboardImages(event.clipboardData)
            const tryNative = event.isTrusted && !images.some(isGif)
              && (images.length > 0 || !event.clipboardData.types.some((type) => type.startsWith('text/')))
            if (!images.length && !tryNative) return
            event.preventDefault()
            if (!tryNative) {
              addFiles(images, true)
              return
            }
            const field = event.currentTarget
            const before = useChat.getState()
            void nativeClipboardGif().then((gif) => {
              if (sameDestination(before) && field === input.current && field.dataset.clipboardImages !== undefined) {
                addFiles(gif ? [gif] : images, true)
              }
            })
          }}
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
            {native && <>
              <button type="button" className="icon" aria-label="파일 첨부" title="파일 첨부" disabled={!canAttach || choosing}
                aria-busy={choosing} onClick={() => void chooseFiles()}><Paperclip /></button>
            </>}
            {room && (
              <>
                <button
                  type="button"
                  className="icon"
                  aria-label="투표 만들기"
                  title="투표 만들기 · /투표"
                  disabled={!canSend || sending || Boolean(attachments?.sending || attachments?.attempt)}
                  onClick={() => openPoll()}
                >
                  <BarChart3 />
                </button>
                <button
                  className="icon"
                  aria-label="멘션 추가"
                  title="멘션 추가"
                  disabled={Boolean(attachments?.attempt)}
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
              </>
            )}
          </div>
          <div>
            <span className="send-hint">Shift + Enter 줄바꿈</span>
            {gifsAvailable && <button type="button" className="icon gif-button" title="GIF 보내기" aria-label="GIF 보내기"
              ref={gifButton} aria-haspopup="dialog" aria-expanded={picker?.mode === 'gif'}
              aria-controls={picker?.mode === 'gif' ? pickerId : undefined}
              disabled={!canSendGif || Boolean(gif?.attempt)}
              onPointerDown={(event) => { if (composing.current) event.preventDefault() }}
              onClick={() => openPicker('gif')}>GIF</button>}
            <button type="button" className="icon" title="이모지 입력" aria-label="이모지 입력"
              ref={emojiButton} aria-haspopup="dialog" aria-expanded={picker?.mode === 'emoji'}
              aria-controls={picker?.mode === 'emoji' ? pickerId : undefined}
              disabled={sending || Boolean(direct?.attempt || attachments?.attempt)}
              onPointerDown={(event) => { if (composing.current) event.preventDefault() }}
              onClick={() => openPicker('emoji')}><Smile /></button>
            <button
              className="send-btn"
              aria-label={retrying ? '전송 다시 시도' : '메시지 전송'}
              aria-busy={sending || Boolean(direct?.sending || attachments?.sending)}
              title="메시지 전송 (Enter)"
              disabled={(!canSend && !exactCommand) || sending || gif?.sending || direct?.sending || attachments?.sending || (!text.trim() && !hasAttachments) || oversized}
              onClick={() => exactCommand ? runCommand(exactCommand) : void transmit()}
            >
              <SendHorizontal size={16} />
            </button>
          </div>
        </div>
        {room && poll && <PollComposer
          roomId={room.id}
          canPublish={canSend}
          close={() => closePoll()}
          submitted={() => closePoll(true)}
        />}
        {picker && pickerAnchor && <PickerPopover key={picker.mode} anchor={pickerAnchor}
          id={pickerId} label={picker.mode === 'gif' ? 'GIF 보내기' : '이모지 입력'} close={closePicker}>
          <EmojiPalette mode={picker.mode} choose={(item) => {
            if (item.kind === 'gif') {
              if (!canSendGif) return
              closePicker()
              void useChat.getState().sendGif(attachmentKey, roomId, item.name)
            } else {
              setSelection(null)
              insert(item.emoji, picker.start, picker.end)
            }
          }} />
        </PickerPopover>}
      </div>
    </div>
  )
}
