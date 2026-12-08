import { useEffect, useRef } from 'react'
import { errorMessage, type Mention, type Message } from './bridge'
import { nativeChat, trackedCommand, type TrackedCommand } from './nativeChat'
import { adjustMentions, useChat, wireMentions } from './store'

export type EditDraft = {
  id: string
  originalText: string
  text: string
  mentions: Mention[]
  attempt?: TrackedCommand
  saving?: boolean
  error?: string
}

export function newEditDraft(message: Message): EditDraft {
  const chars = Array.from(message.text)
  return {
    id: message.id,
    originalText: message.text,
    text: message.text,
    mentions: message.mentions.map((mention) => ({
      ...mention,
      start: chars.slice(0, mention.start).join('').length,
      end: chars.slice(0, mention.end).join('').length,
    })),
  }
}

export function MessageEditor({ message, draft, update }: {
  message: Message
  draft: EditDraft
  update: (change: (current: EditDraft) => EditDraft | null) => void
}) {
  const field = useRef<HTMLTextAreaElement>(null)
  const online = useChat((state) => state.online && !message.imported && state.user?.id === message.senderId
    && state.rooms.find((room) => room.id === message.roomId)?.archived === false)
  const oversized = new TextEncoder().encode(draft.text).length > 4096
  const canSave = online && !message.deleted && !draft.saving && !oversized && Boolean(draft.text.trim())
    && (draft.text !== draft.originalText || Boolean(draft.attempt))
  useEffect(() => {
    const input = field.current
    input?.focus({ preventScroll: true })
    if (input) input.selectionStart = input.selectionEnd = input.value.length
  }, [])

  async function save() {
    if (!canSave) return
    const attempt = draft.attempt ?? trackedCommand(message.roomId, 'message.edit', {
      messageId: message.id, text: draft.text, mentions: wireMentions(draft.text, draft.mentions),
    })
    update((current) => ({ ...current, attempt, saving: true, error: undefined }))
    try {
      const result = await nativeChat.track(attempt, Boolean(draft.attempt))
      update((current) => {
        if (current.attempt !== attempt) return current
        if (result?.outcome === 'committed') return null
        if (result?.outcome === 'rejected') return { ...current, saving: false, attempt: undefined,
          error: '메시지 수정이 거부되었습니다. ' + (result.error?.code ?? '') }
        return { ...current, saving: false, error: '수정 결과를 확인하지 못했습니다. 다시 저장하면 같은 요청을 확인합니다.' }
      })
    } catch (cause) {
      update((current) => current.attempt === attempt
        ? { ...current, saving: false, error: errorMessage(cause) } : current)
    }
  }

  return (
    <form className="message-editor" aria-label="메시지 수정"
      onSubmit={(event) => { event.preventDefault(); void save() }}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !event.nativeEvent.isComposing && !draft.saving) {
          event.stopPropagation()
          update(() => null)
        }
      }}>
      <textarea ref={field} aria-label="수정할 메시지" rows={3} value={draft.text} readOnly={draft.saving}
        onChange={(event) => {
          const text = event.target.value
          update((current) => ({ ...current, text, mentions: adjustMentions(current.text, text, current.mentions),
            attempt: undefined, error: undefined }))
        }} />
      {draft.saving && <small role="status">수정 결과를 확인하는 중입니다.</small>}
      {(draft.error || oversized) && <small className="error" role="alert">
        {oversized ? '메시지는 UTF-8 기준 4,096바이트까지 저장할 수 있습니다.' : draft.error}
      </small>}
      <div className="message-editor-actions">
        <button type="button" className="secondary" disabled={draft.saving} onClick={() => update(() => null)}>취소</button>
        <button type="submit" className="primary" aria-busy={draft.saving} disabled={!canSave}>수정 저장</button>
      </div>
    </form>
  )
}
