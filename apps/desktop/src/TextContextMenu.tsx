import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { ClipboardPaste, Copy, Scan, Scissors } from 'lucide-react'
import { ContextMenu, isMenuKey, MenuItem, type MenuAnchor } from './ContextMenu'
import { nativeClipboardGif } from './messenger/attachmentTransfer'

type TextField = HTMLInputElement | HTMLTextAreaElement
type TextTarget = {
  anchor: MenuAnchor
  field: TextField
  value: string
  start: number
  end: number
  direction: 'forward' | 'backward' | 'none'
  version: number
}

async function readPaste(field: TextField): Promise<string | File> {
  if (field.dataset.clipboardImages !== undefined) {
    const native = await nativeClipboardGif()
    if (native) return native
  }
  if (field.dataset.clipboardImages !== undefined && navigator.clipboard.read) {
    const content = await navigator.clipboard.read().catch(() => [])
    const gif = content.find((item) => item.types.includes('image/gif'))
    if (gif) return new File([await gif.getType('image/gif')], 'clipboard.gif', { type: 'image/gif' })
    for (const item of content) {
      const type = item.types.find((value) => ['image/png', 'image/jpeg', 'image/webp'].includes(value))
      if (type) return new File([await item.getType(type)], 'clipboard.' + type.split('/')[1], { type })
    }
    const plain = content.find((item) => item.types.includes('text/plain'))
    if (plain) return (await plain.getType('text/plain')).text()
  }
  return navigator.clipboard.readText()
}

function EditorMenu({ target, close, isCurrent }: { target: TextTarget; close: () => void; isCurrent: () => boolean }) {
  const { field, anchor, value, start, end, direction } = target
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const canEdit = !field.readOnly && !field.disabled
  const hasSelection = start < end

  function focusField() {
    field.focus({ preventScroll: true })
    field.setSelectionRange(start, end, direction)
  }

  async function perform(action: 'cut' | 'copy' | 'paste', dismiss: (restoreFocus?: boolean) => void) {
    if (busy || !field.isConnected || (action !== 'copy' && !canEdit)) return
    setBusy(true)
    setError('')
    try {
      let insertion: string | File = ''
      if (action === 'paste') insertion = await readPaste(field)
      else await navigator.clipboard.writeText(value.slice(start, end))
      if (!isCurrent() || !field.isConnected) return
      if (action === 'copy') {
        dismiss(true)
        return
      }
      if (field.value !== value || field.disabled || field.readOnly) {
        dismiss()
        return
      }
      if (action === 'paste' && !insertion) {
        setError('붙여넣을 내용이 없습니다.')
        return
      }
      focusField()
      // Native text edits also update React's controlled values and WebView2 undo history.
      if (insertion instanceof File) {
        const clipboardData = new DataTransfer()
        clipboardData.items.add(insertion)
        if (field.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }))) {
          setError('이 작성창에 이미지를 붙여넣을 수 없습니다.')
          return
        }
      } else if (!document.execCommand(action === 'cut' ? 'delete' : 'insertText', false, insertion)) {
        setError('선택한 편집 동작을 실행할 수 없습니다.')
        return
      }
      dismiss()
    } catch {
      setError(action === 'paste' ? '클립보드를 읽을 수 없습니다. Ctrl+V로 붙여넣어 보세요.'
        : '클립보드에 복사할 수 없습니다.')
    } finally { setBusy(false) }
  }

  return <ContextMenu anchor={anchor} label="텍스트 편집 메뉴" close={close}>
    {(dismiss) => <>
      <MenuItem disabled={!canEdit || !hasSelection || busy} onClick={() => void perform('cut', dismiss)}><Scissors size={15} />잘라내기</MenuItem>
      <MenuItem disabled={!hasSelection || busy} onClick={() => void perform('copy', dismiss)}><Copy size={15} />복사</MenuItem>
      <MenuItem disabled={!canEdit || busy} onClick={() => void perform('paste', dismiss)}><ClipboardPaste size={15} />붙여넣기</MenuItem>
      <MenuItem disabled={!value || busy} onClick={() => { focusField(); field.select(); dismiss() }}><Scan size={15} />전체 선택</MenuItem>
      {error && <small role="status">{error}</small>}
    </>}
  </ContextMenu>
}

export function TextContextMenu() {
  const [target, setTarget] = useState<TextTarget | null>(null)
  const current = useRef<TextTarget | null>(null)
  useEffect(() => {
    let version = 0
    let composing: EventTarget | null = null
    function composition(event: Event) { composing = event.type === 'compositionstart' ? event.target : null }
    function open(event: MouseEvent | KeyboardEvent) {
      if (event.defaultPrevented || (event instanceof KeyboardEvent && !isMenuKey(event))) return
      const field = event.target
      if (!(field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement)
        || field === composing || field.disabled || (field instanceof HTMLInputElement && field.type === 'password')) return
      const { selectionStart: start, selectionEnd: end, selectionDirection, value } = field
      if (start === null || end === null) return
      event.preventDefault()
      const point = event instanceof MouseEvent ? { x: event.clientX, y: event.clientY } : undefined
      current.current = { field, anchor: { element: field, focus: field, point }, value, start, end,
        direction: selectionDirection ?? 'none', version: ++version }
      setTarget(current.current)
    }
    document.addEventListener('contextmenu', open)
    document.addEventListener('keydown', open)
    document.addEventListener('compositionstart', composition, true)
    document.addEventListener('compositionend', composition, true)
    return () => {
      current.current = null
      document.removeEventListener('contextmenu', open)
      document.removeEventListener('keydown', open)
      document.removeEventListener('compositionstart', composition, true)
      document.removeEventListener('compositionend', composition, true)
    }
  }, [])

  if (!target) return null
  return createPortal(<EditorMenu key={target.version} target={target} isCurrent={() => current.current === target}
    close={() => {
      if (current.current !== target) return
      current.current = null
      setTarget(null)
    }} />, target.field.closest('dialog[open], .shell') ?? document.body)
}
