import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ComponentProps, type KeyboardEvent, type MouseEvent, type ReactNode } from 'react'

export type MenuAnchor = {
  element: HTMLElement
  focus: HTMLElement
  point?: { x: number; y: number }
}

export function isMenuKey(event: globalThis.KeyboardEvent) {
  return !event.isComposing && (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))
}

export function useContextMenu<T>() {
  const version = useRef(0)
  const [target, setTarget] = useState<{ value: T; anchor: MenuAnchor; version: number } | null>(null)
  const open = useCallback((event: KeyboardEvent<HTMLElement> | MouseEvent<HTMLElement>, value: T, focus = event.currentTarget) => {
    if (event.defaultPrevented || ('key' in event && !isMenuKey(event.nativeEvent))) return
    event.preventDefault()
    event.stopPropagation()
    setTarget({ value, version: ++version.current, anchor: {
      element: event.currentTarget,
      focus,
      point: 'key' in event || event.type === 'click' ? undefined : { x: event.clientX, y: event.clientY },
    } })
  }, [])
  return {
    target,
    open,
    close() { setTarget((current) => current === target ? null : current) },
  }
}

export function MenuItem(props: Omit<ComponentProps<'button'>, 'role' | 'tabIndex' | 'type'>) {
  return <button {...props} type="button" role="menuitem" tabIndex={-1} />
}

function items(menu: HTMLElement) {
  return Array.from(menu.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]:enabled'))
}

export function ContextMenu({ anchor, label, close, children }: {
  anchor: MenuAnchor
  label: string
  close: () => void
  children: (dismiss: (restoreFocus?: boolean) => void) => ReactNode
}) {
  const ref = useRef<HTMLDivElement>(null)
  const closeRef = useRef(close)
  useLayoutEffect(() => { closeRef.current = close }, [close])

  function dismiss(restoreFocus = false) {
    if (restoreFocus && ref.current?.contains(document.activeElement) && anchor.focus.isConnected)
      anchor.focus.focus({ preventScroll: true })
    close()
  }

  useLayoutEffect(() => {
    const menu = ref.current!
    function position() {
      if (!anchor.element.isConnected || !anchor.element.getClientRects().length) {
        closeRef.current()
        return
      }
      const edge = 6
      const rect = anchor.element.getBoundingClientRect()
      const width = menu.offsetWidth
      const height = menu.offsetHeight
      const left = anchor.point?.x ?? rect.right - width
      const below = anchor.point?.y ?? rect.bottom + 4
      const above = (anchor.point?.y ?? rect.top - 4) - height
      const top = below + height <= innerHeight - edge ? below : above
      menu.style.left = Math.max(edge, Math.min(left, innerWidth - edge - width)) + 'px'
      menu.style.top = Math.max(edge, Math.min(top, innerHeight - edge - height)) + 'px'
    }
    position()
    const first = items(menu)[0] ?? menu
    first.focus({ preventScroll: true })
    const resize = new ResizeObserver(position)
    resize.observe(menu)
    resize.observe(anchor.element)
    return () => resize.disconnect()
  }, [anchor, label])

  useEffect(() => {
    function outside(event: Event) {
      if (!(event.target instanceof Node) || ref.current?.contains(event.target)) return
      if (event.type === 'focusin' && event.target === anchor.focus) return
      // The trigger handles its own left-click toggle.
      if (event instanceof PointerEvent && event.type === 'pointerdown' && event.button === 0 && !anchor.point
        && anchor.element instanceof HTMLButtonElement && anchor.element.contains(event.target)) return
      close()
    }
    document.addEventListener('pointerdown', outside, true)
    document.addEventListener('contextmenu', outside, true)
    document.addEventListener('focusin', outside, true)
    document.addEventListener('scroll', outside, true)
    window.addEventListener('resize', close)
    return () => {
      document.removeEventListener('pointerdown', outside, true)
      document.removeEventListener('contextmenu', outside, true)
      document.removeEventListener('focusin', outside, true)
      document.removeEventListener('scroll', outside, true)
      window.removeEventListener('resize', close)
    }
  }, [anchor, close])

  return <div ref={ref} className="floating context-menu" role="menu" aria-label={label} tabIndex={-1}
    onContextMenu={(event) => { event.preventDefault(); event.stopPropagation() }}
    onKeyDown={(event) => {
      if (isMenuKey(event.nativeEvent)) {
        event.preventDefault()
        event.stopPropagation()
        return
      }
      if (event.key === 'Escape' || event.key === 'Tab') {
        event.stopPropagation()
        if (event.key === 'Escape') event.preventDefault()
        dismiss(true)
        return
      }
      if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return
      event.preventDefault()
      const actions = items(event.currentTarget)
      if (!actions.length) return
      const index = actions.indexOf(document.activeElement as HTMLButtonElement)
      const last = actions.length - 1
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? last
        : event.key === 'ArrowDown' ? (index + 1) % actions.length : index <= 0 ? last : index - 1
      actions[next].focus()
    }}>
    {children(dismiss)}
  </div>
}
