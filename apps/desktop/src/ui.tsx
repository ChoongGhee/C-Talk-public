import { useEffect, useRef, useState, type ReactNode } from 'react'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { X } from 'lucide-react'
import { trace } from './diagnostics'

export function DiagnosticsButton() {
  const [failed, setFailed] = useState(false)
  if (!isTauri()) return null
  return <>
    <button type="button" className="secondary" onClick={() => {
      trace('menu_selected')
      setFailed(false)
      void invoke('open_diagnostics').catch(() => setFailed(true))
    }}>진단 로그 열기</button>
    {failed && <p role="alert">진단 창을 열 수 없습니다.</p>}
  </>
}
export function Modal({
  title,
  close,
  children,
}: {
  title: string
  close: () => void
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
      className="modal"
      aria-label={title}
      onCancel={(e) => {
        e.preventDefault()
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
        <button className="icon" aria-label="닫기" onClick={close}>
          <X size={18} />
        </button>
      </header>
      {children}
    </dialog>
  )
}
