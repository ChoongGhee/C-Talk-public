import { Channel, invoke } from '@tauri-apps/api/core'
import { X } from 'lucide-react'
import { useEffect, useLayoutEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import './style.css'
import './desktopNotifications.css'

type Card = {
  id: string
  roomName: string
  sender: string
  excerpt: string
  kind: 'message' | 'mention' | 'reply' | 'reaction' | 'announcement'
}
type Panel = { revision: number; cards: Card[] }

const descriptions = {
  message: '',
  mention: '나를 멘션했습니다',
  reply: '내 메시지에 답장했습니다',
  reaction: '내 메시지에 리액션을 달았습니다',
  announcement: '새 공지를 등록했습니다',
}

function DesktopNotifications() {
  const [panel, setPanel] = useState<Panel>()
  const [theme, setTheme] = useState(() => localStorage.getItem('ctalk.theme') ?? 'light')

  useEffect(() => {
    const channel = new Channel<Panel>(setPanel)
    void invoke('notification_subscribe', { channel }).catch(() => {})
    const updateTheme = (event: StorageEvent) => {
      if (event.key === 'ctalk.theme') setTheme(event.newValue ?? 'light')
    }
    window.addEventListener('storage', updateTheme)
    return () => {
      channel.onmessage = () => {}
      window.removeEventListener('storage', updateTheme)
    }
  }, [])

  useLayoutEffect(() => {
    if (panel?.cards.length) void invoke('notification_painted', { revision: panel.revision }).catch(() => {})
  }, [panel])

  return <main className="shell notification-stack" data-theme={theme} aria-label="C:Talk 알림">
    {panel?.cards.map((card) => <article className="desktop-notification" key={card.id}>
      <button type="button" className="notification-content" aria-label={card.roomName + ' 대화 열기'}
        onClick={() => void invoke('notification_activate', { id: card.id }).catch(() => {})}>
        <strong>{card.roomName}</strong>
        <span className="notification-sender">
          {card.sender}{descriptions[card.kind] && <span> · {descriptions[card.kind]}</span>}
        </span>
        <p>{card.excerpt}</p>
      </button>
      <button type="button" className="notification-dismiss" aria-label={card.roomName + ' 알림 닫기'}
        onClick={() => void invoke('notification_dismiss', { id: card.id }).catch(() => {})}>
        <X size={17} aria-hidden="true" />
      </button>
    </article>)}
  </main>
}

createRoot(document.getElementById('root')!).render(<DesktopNotifications />)
