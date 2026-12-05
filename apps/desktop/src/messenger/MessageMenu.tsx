import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { Copy, Info } from 'lucide-react'
import { errorMessage, type Message } from './bridge'
import { nativeChat } from './nativeChat'
import { useChat } from './store'

export function MessageMenu({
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
    function position() {
      const rect = anchor.getBoundingClientRect()
      const bounds = anchor.closest('[data-virtuoso-scroller]')?.getBoundingClientRect()
      const left = Math.max(6, (bounds?.left ?? 0) + 6)
      const right = Math.min(innerWidth, bounds?.right ?? innerWidth) - 6
      menu.style.maxWidth = Math.max(0, right - left) + 'px'
      menu.style.left = Math.max(left, Math.min(rect.right - menu.offsetWidth, right - menu.offsetWidth)) + 'px'
      menu.style.top = (rect.bottom + menu.offsetHeight + 8 <= innerHeight
        ? rect.bottom + 4
        : Math.max(6, rect.top - menu.offsetHeight - 4)) + 'px'
    }
    position()
    const resize = new ResizeObserver(position)
    resize.observe(menu)
    menu.querySelector('button')?.focus({ preventScroll: true })
    return () => resize.disconnect()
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
