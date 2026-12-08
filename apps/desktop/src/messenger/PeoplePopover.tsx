import { useId, useLayoutEffect, useRef, useState, type ComponentPropsWithoutRef, type ReactNode } from 'react'
import { Avatar } from './Avatar'
import type { Member } from './bridge'

export function PeopleList({ members }: { members: Member[] }) {
  return <ul>{members.map((member) =>
    <li key={member.id}><Avatar member={member} /><span>{member.name}</span></li>
  )}</ul>
}

export function PeoplePopover({ className, button, label, children }: {
  className?: string
  button: ComponentPropsWithoutRef<'button'> & { [attribute: `data-${string}`]: string | number | undefined }
  label: string
  children: ReactNode
}) {
  const id = useId()
  const anchor = useRef<HTMLButtonElement>(null)
  const panel = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)

  useLayoutEffect(() => {
    const trigger = anchor.current
    const popup = panel.current
    if (!open || !trigger || !popup) return
    const viewport = trigger.closest('[data-virtuoso-scroller]')
    const close = () => setOpen(false)
    const place = () => {
      const rect = trigger.getBoundingClientRect()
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
      const width = popup.offsetWidth
      popup.style.left = Math.max(left, Math.min(rect.right - width, right - width)) + 'px'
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

  return <div className={className} onMouseEnter={() => setOpen(true)} onMouseLeave={(event) => {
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
    <button {...button} ref={anchor} type="button" aria-expanded={open} aria-controls={open ? id : undefined}
      onFocus={(event) => { if (event.currentTarget.matches(':focus-visible')) setOpen(true) }}
      onClick={(event) => { setOpen(true); button.onClick?.(event) }} />
    {open && <div ref={panel} id={id} className="people-popover" role="region" aria-label={label} tabIndex={0}>
      {children}
    </div>}
  </div>
}
