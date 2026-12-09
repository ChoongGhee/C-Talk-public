
import { useLayoutEffect, useRef, type ReactNode } from 'react'
import { createPortal } from 'react-dom'

let closeCurrent: (() => void) | undefined

export function PickerPopover({ anchor, id, label, close, children }: {
  anchor: HTMLButtonElement
  id: string
  label: string
  close: (restoreFocus: boolean) => void
  children: ReactNode
}) {
  const panel = useRef<HTMLDivElement>(null)
  const closeRef = useRef(close)

  useLayoutEffect(() => { closeRef.current = close }, [close])

  useLayoutEffect(() => {
    const popup = panel.current
    if (!popup) return
    const dismiss = (restore: boolean) => closeRef.current(restore)
    closeCurrent?.()
    const replaced = () => dismiss(false)
    closeCurrent = replaced

    const clip = anchor.closest('.settings-scroll')
    let frame = 0
    const place = () => {
      const rect = anchor.getBoundingClientRect()
      const bounds = clip?.getBoundingClientRect()
      if (!anchor.isConnected || !rect.width || getComputedStyle(anchor).visibility === 'hidden'
        || rect.bottom <= Math.max(0, bounds?.top ?? 0)
        || rect.top >= Math.min(innerHeight, bounds?.bottom ?? innerHeight)) {
        dismiss(false)
        return
      }
      const margin = 8
      const gap = 6
      const above = Math.max(0, rect.top - gap - margin)
      const below = Math.max(0, innerHeight - rect.bottom - gap - margin)
      const lift = below < 340 && above > below
      popup.style.maxHeight = Math.min(440, lift ? above : below) + 'px'
      popup.style.left = Math.max(margin, Math.min(rect.left, innerWidth - margin - popup.offsetWidth)) + 'px'
      popup.style.top = (lift ? rect.top - gap - popup.offsetHeight : rect.bottom + gap) + 'px'
    }
    const schedule = () => {
      cancelAnimationFrame(frame)
      frame = requestAnimationFrame(place)
    }
    const scroll = (event: Event) => {
      if (!(event.target instanceof Node) || !popup.contains(event.target)) schedule()
    }
    const outside = (target: EventTarget | null) =>
      target instanceof Node && !popup.contains(target) && !anchor.contains(target)
    const pointer = (event: PointerEvent) => {
      if (!outside(event.target)) return
      const action = event.target instanceof Element && event.target.closest(
        'button, a, input, textarea, select, label, [tabindex], [contenteditable]',
      )
      dismiss(false)
      if (!action) requestAnimationFrame(() => {
        // Let the native pointer focus action finish before restoring the trigger.
        if (anchor.isConnected && (document.activeElement === document.body
          || popup.contains(document.activeElement))) dismiss(true)
      })
    }
    const focus = (event: FocusEvent) => {
      if (outside(event.target)) dismiss(false)
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.isComposing || event.keyCode === 229) return
      event.preventDefault()
      event.stopPropagation()
      dismiss(true)
    }

    schedule()
    popup.querySelector('input')?.focus({ preventScroll: true })
    const resize = new ResizeObserver(schedule)
    resize.observe(popup)
    resize.observe(anchor)
    window.addEventListener('resize', schedule)
    window.addEventListener('scroll', scroll, true)
    document.addEventListener('pointerdown', pointer, true)
    document.addEventListener('focusin', focus)
    document.addEventListener('keydown', escape, true)
    return () => {
      if (closeCurrent === replaced) closeCurrent = undefined
      cancelAnimationFrame(frame)
      resize.disconnect()
      window.removeEventListener('resize', schedule)
      window.removeEventListener('scroll', scroll, true)
      document.removeEventListener('pointerdown', pointer, true)
      document.removeEventListener('focusin', focus)
      document.removeEventListener('keydown', escape, true)
    }
  }, [anchor])

  return createPortal(
    <div className="content-picker" ref={panel} id={id} role="dialog" aria-label={label}>
      {children}
    </div>,
    anchor.closest('.shell') ?? document.body,
  )
}
