import { useLayoutEffect, useRef, type ReactNode, type RefObject } from 'react'
import { X } from 'lucide-react'
import { IconButton } from '../ui'

export const roomPanelId = 'room-tool'
export type RoomTool = 'members' | 'invite' | 'search' | 'announcements'
const titleId = roomPanelId + '-title'

export function RoomPanel({ title, panelRef, close, children }: {
  title: string
  panelRef: RefObject<HTMLElement | null>
  close: () => void
  children: ReactNode
}) {
  const heading = useRef<HTMLHeadingElement>(null)
  useLayoutEffect(() => {
    if (!panelRef.current?.contains(document.activeElement))
      heading.current?.focus({ preventScroll: true })
  }, [panelRef])

  return <aside id={roomPanelId} className="room-tool" ref={panelRef}
    aria-labelledby={titleId} onKeyDown={(event) => {
      if (event.key !== 'Escape' || event.nativeEvent.isComposing
        || (event.target instanceof Element && event.target.closest('dialog'))) return
      event.stopPropagation()
      close()
    }}>
    <header>
      <h2 id={titleId} ref={heading} tabIndex={-1}>{title}</h2>
      <IconButton label="패널 닫기" onClick={close}><X size={17} /></IconButton>
    </header>
    <div className="room-tool-content">{children}</div>
  </aside>
}
