import { useId, useLayoutEffect, useRef, useState } from 'react'
import { Avatar } from './Avatar'
import type { Message } from './bridge'
import { useChat } from './store'

type ReceiptMessage = Pick<Message, 'roomId' | 'position'>

function UnreadMembers({ roomId, position }: ReceiptMessage) {
  const self = useChat((state) => state.user?.id)
  const members = useChat((state) => state.roomId === roomId ? state.members : undefined)
  const cursors = useChat((state) => state.rooms.find((room) => room.id === roomId)?.memberReads)
  const sequence = BigInt(position)
  const readers = cursors?.filter((reader) =>
    reader.userId !== self && BigInt(reader.lastReadMessageSeq) < sequence) ?? []
  return <>
    <strong>읽지 않은 사람</strong>
    {readers.length ? <ul>
      {readers.map(({ userId }) => {
        const member = members?.find(({ id }) => id === userId)
          ?? { id: userId, name: '이름을 확인할 수 없는 참여자' }
        return <li key={userId}><Avatar member={member} /><span>{member.name}</span></li>
      })}
    </ul> : <p>모두 읽었습니다.</p>}
  </>
}

export function ReadReceipt({ roomId, position, label }: ReceiptMessage & { label: string | number }) {
  const id = useId()
  const anchor = useRef<HTMLButtonElement>(null)
  const panel = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)

  useLayoutEffect(() => {
    const button = anchor.current
    const popup = panel.current
    if (!open || !button || !popup) return
    const viewport = button.closest('[data-virtuoso-scroller]')
    const close = () => setOpen(false)
    function place() {
      if (!button || !popup) return
      const rect = button.getBoundingClientRect()
      const bounds = viewport?.getBoundingClientRect()
      const left = Math.max(0, bounds?.left ?? 0) + 4
      const right = Math.min(innerWidth, bounds?.right ?? innerWidth) - 4
      const top = Math.max(0, bounds?.top ?? 0) + 4
      const bottom = Math.min(innerHeight, bounds?.bottom ?? innerHeight) - 4
      popup.style.maxWidth = Math.max(0, right - left) + 'px'
      const above = Math.max(0, rect.top - top)
      const below = Math.max(0, bottom - rect.bottom)
      const lift = below < Math.min(popup.scrollHeight, 224) && above > below
      popup.style.maxHeight = Math.min(lift ? above : below, 224) + 'px'
      popup.style.left = Math.max(left, Math.min(rect.right - popup.offsetWidth, right - popup.offsetWidth)) + 'px'
      popup.style.top = (lift ? rect.top - popup.offsetHeight : rect.bottom) + 'px'
    }
    place()
    const resize = new ResizeObserver(place)
    resize.observe(popup)
    viewport?.addEventListener('scroll', close, { passive: true })
    window.addEventListener('resize', close)
    window.addEventListener('blur', close)
    return () => {
      resize.disconnect()
      viewport?.removeEventListener('scroll', close)
      window.removeEventListener('resize', close)
      window.removeEventListener('blur', close)
    }
  }, [open])

  return <div className="read-receipt" onMouseEnter={() => setOpen(true)} onMouseLeave={(event) => {
    const focused = document.activeElement
    if (!event.currentTarget.contains(focused) || !focused?.matches(':focus-visible')) setOpen(false)
  }} onBlur={(event) => {
    if (!event.currentTarget.contains(event.relatedTarget) && !event.currentTarget.matches(':hover')) setOpen(false)
  }} onKeyDown={(event) => {
    if (!open || event.key !== 'Escape') return
    event.stopPropagation()
    event.preventDefault()
    anchor.current?.focus({ preventScroll: true })
    setOpen(false)
  }}>
    <button ref={anchor} className="message-read" type="button" data-read-status={label}
      aria-label={typeof label === 'number' ? '읽지 않은 참여자 ' + label + '명' : label}
      aria-expanded={open} aria-controls={open ? id : undefined}
      onFocus={(event) => { if (event.currentTarget.matches(':focus-visible')) setOpen(true) }}
      onClick={() => setOpen(true)}>{label}</button>
    {open && <div ref={panel} id={id} className="read-receipt-people" role="region" aria-label="읽지 않은 사람" tabIndex={0}>
      <UnreadMembers roomId={roomId} position={position} />
    </div>}
  </div>
}
