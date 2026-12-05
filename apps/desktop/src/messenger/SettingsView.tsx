import { useLayoutEffect, useRef } from 'react'
import { ArrowLeft } from 'lucide-react'
import { DiagnosticsButton, IconButton } from '../ui'
import { Avatar } from './Avatar'
import type { Member } from './bridge'
import { DesktopSettings } from './DesktopSettings'
import { QuickReactionsSettings } from './reactions'

export function SettingsView({ user, native, roomId, close, importHistory, online }: {
  user: Member | null
  native: boolean
  roomId?: string
  close: () => void
  importHistory?: () => void
  online: boolean
}) {
  const title = useRef<HTMLHeadingElement>(null)
  useLayoutEffect(() => title.current?.focus({ preventScroll: true }), [])

  return (
    <section className="settings-view" aria-labelledby="settings-title" onKeyDown={(event) => {
      if (event.key === 'Escape' && !event.defaultPrevented) {
        event.preventDefault()
        close()
      }
    }}>
      <header className="settings-header">
        <IconButton label="대화로 돌아가기" onClick={close}><ArrowLeft /></IconButton>
        <h2 id="settings-title" ref={title} tabIndex={-1}>환경설정</h2>
      </header>
      <div className="settings-scroll">
        <div className="settings-content">
          {user && <section className="settings-section" aria-labelledby="settings-account">
            <h3 id="settings-account">계정</h3>
            <div className="person settings-profile">
              <Avatar member={user} presence={native} />
              <div><b>{user.name}</b><small>{user.id.toUpperCase()}</small></div>
            </div>
          </section>}
          {native && <DesktopSettings key={roomId ?? ''} roomId={roomId} />}
          <QuickReactionsSettings />
          <section className="settings-section" aria-labelledby="settings-tools">
            <h3 id="settings-tools">진단 및 대화 이력</h3>
            <div className="settings-tools">
              <DiagnosticsButton />
              {importHistory && <button type="button" className="secondary" disabled={!online}
                onClick={importHistory}>대화 이력 가져오기</button>}
            </div>
          </section>
        </div>
      </div>
    </section>
  )
}
