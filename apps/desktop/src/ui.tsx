import { useEffect, useRef, useState, type ComponentProps, type ReactNode, type RefObject } from 'react'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { Search, X } from 'lucide-react'
import { trace } from './diagnostics'

export function IconButton({ label, title = label, className = 'icon', children, ...props }:
  Omit<ComponentProps<'button'>, 'aria-label' | 'type'> & { label: string }) {
  return <button {...props} type="button" className={className} aria-label={label} title={title}>{children}</button>
}

export function SearchField({ label, value, onChange, inputRef, disabled, required, maxLength }: {
  label: string
  value: string
  onChange: (value: string) => void
  inputRef?: RefObject<HTMLInputElement | null>
  disabled?: boolean
  required?: boolean
  maxLength?: number
}) {
  const localRef = useRef<HTMLInputElement>(null)
  const field = inputRef ?? localRef

  return <div className="room-search">
    <Search size={15} aria-hidden="true" />
    <input ref={field} aria-label={label} placeholder={label} value={value}
      disabled={disabled} required={required} maxLength={maxLength}
      onChange={(event) => onChange(event.target.value)} />
    {value && <IconButton className="clear" label={label + ' 지우기'} title="검색어 지우기"
      disabled={disabled} onClick={() => {
        onChange('')
        field.current?.focus({ preventScroll: true })
      }}><X size={13} /></IconButton>}
  </div>
}

export function DiagnosticsButton() {
  const [failed, setFailed] = useState(false)
  if (!isTauri()) return null
  return <>
    <button type="button" className="secondary" onClick={() => {
      trace('menu_selected')
      setFailed(false)
      void invoke('open_diagnostics').catch(() => setFailed(true))
    }}>진단 로그 열기</button>
    {failed && <p className="error" role="alert">진단 창을 열 수 없습니다.</p>}
  </>
}
export function Modal({
  title,
  close,
  className,
  children,
}: {
  title: string
  close: () => void
  className?: string
  children: ReactNode
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    trace('dialog_opened')
    return () => { dialog.close(); trace('dialog_closed') }
  }, [])
  return (
    <dialog
      ref={ref}
      className={className ? 'modal ' + className : 'modal'}
      aria-label={title}
      onCancel={(e) => {
        e.preventDefault()
        e.stopPropagation()
        close()
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          const r = e.currentTarget.getBoundingClientRect()
          if (
            e.clientX < r.left ||
            e.clientX > r.right ||
            e.clientY < r.top ||
            e.clientY > r.bottom
          )
            close()
        }
      }}
    >
      <header>
        <h2>{title}</h2>
        <IconButton label="닫기" onClick={close}>
          <X size={18} />
        </IconButton>
      </header>
      {children}
    </dialog>
  )
}
