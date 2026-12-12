import { useState } from 'react'
import { Copy, Info, Megaphone, Pencil, Reply, Trash2 } from 'lucide-react'
import { ContextMenu, MenuItem, type MenuAnchor } from '../ContextMenu'
import { errorMessage, messenger, type Message } from './bridge'
import { canRespondToMessage, replyToMessage } from './messageActions'
import { nativeChat } from './nativeChat'
import { useChat } from './store'

export function MessageMenu({ anchor, message, close, details, startEdit, editorOpen, announce }: {
  anchor: MenuAnchor
  message: Message
  close: () => void
  details: () => void
  startEdit: () => void
  editorOpen: boolean
  announce: (message: Message) => void
}) {
  const [status, setStatus] = useState('')
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const native = useChat((state) => state.native)
  const canModify = useChat((state) => state.native && state.online && !message.imported
    && state.user?.id === message.senderId
    && state.rooms.find((room) => room.id === message.roomId)?.archived === false)
    && message.delivery === 'sent' && !message.deleted

  const canAnnounce = useChat((state) => state.native && state.online && state.rooms.some((room) =>
    room.id === message.roomId && !room.archived && room.announcement?.managed))
    && message.delivery === 'sent' && !message.deleted && !message.system

  async function deleteMessage(done: () => void) {
    if (!canModify || deleting) return
    setStatus('')
    setDeleting(true)
    try {
      await nativeChat.command(message.roomId, 'message.delete', { messageId: message.id })
      done()
    } catch (error) {
      setStatus(errorMessage(error))
    } finally {
      setDeleting(false)
    }
  }

  return <ContextMenu anchor={anchor} label="메시지 메뉴" close={close}>
    {(dismiss) => <>
      {!message.deleted && message.text && <MenuItem
        onClick={async () => {
          try {
            let text = message.text
            if (message.isPoll) {
              const poll = await messenger.poll(message.roomId, message.id)
              const total = poll.options.reduce((count, option) => count + option.count, 0)
              text = [
                '[투표] ' + poll.title, '',
                ...poll.options.map(({ label, count }) => '- ' + label + ': ' + count + '표'),
                '', '총 투표 인원: ' + total + '명',
              ].join('\n')
            }
            await navigator.clipboard.writeText(text)
            dismiss(true)
          } catch {
            setStatus('클립보드 접근이 제한됐습니다.')
          }
        }}><Copy size={15} />본문 복사</MenuItem>}
      {canRespondToMessage(message, native) && <MenuItem
        onClick={() => { dismiss(); replyToMessage(message) }}><Reply size={15} />답장</MenuItem>}
      {canAnnounce && <MenuItem onClick={() => { dismiss(); announce(message) }}><Megaphone size={15} />공지 등록</MenuItem>}
      <MenuItem onClick={() => { dismiss(); details() }}><Info size={15} />메시지 정보</MenuItem>
      {canModify && <>
        {!message.isPoll && <MenuItem disabled={editorOpen}
          onClick={() => { dismiss(); startEdit() }}><Pencil size={15} />메시지 수정</MenuItem>}
        <MenuItem className="danger" disabled={deleting}
          onClick={() => setConfirmDelete(true)}><Trash2 size={15} />메시지 삭제</MenuItem>
        {confirmDelete && <MenuItem className="danger" autoFocus
          disabled={deleting} onClick={() => void deleteMessage(() => dismiss(true))}>삭제 확인</MenuItem>}
      </>}
      {status && <small role="status">{status}</small>}
    </>}
  </ContextMenu>
}
