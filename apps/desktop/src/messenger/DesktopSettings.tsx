import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'
import { errorMessage } from './bridge'
import { StartupSetting } from './StartupSetting'

type Options = {
  showTray: boolean
  closeToTray: boolean
  unreadBadge: boolean
  desktopNotifications: boolean
  notificationSound: boolean
}
type SettingsView = {
  options: Options
  roomNotifications: boolean | null
  trayAvailable: boolean
}

export function DesktopSettings({ roomId }: { roomId?: string }) {
  const [settings, setSettings] = useState<SettingsView | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let live = true
    void invoke<SettingsView>('desktop_settings', { roomId }).then((current) => {
      if (live) setSettings(current)
    }).catch((cause) => { if (live) setError(errorMessage(cause)) })
    return () => { live = false }
  }, [roomId])

  async function save(change: { options?: Options; roomNotifications?: boolean }) {
    if (!settings || busy) return
    setBusy(true)
    setError('')
    setSettings({ ...settings, ...change })
    try { setSettings(await invoke<SettingsView>('desktop_settings', { roomId, ...change })) }
    catch (cause) {
      setSettings(settings)
      setError(errorMessage(cause))
    }
    finally { setBusy(false) }
  }

  function toggle(key: keyof Options, label: string, disabled = false) {
    return settings && <label>
      <input type="checkbox" checked={settings.options[key]} disabled={busy || disabled}
        onChange={(event) => void save({ options: { ...settings.options, [key]: event.target.checked } })} />
      {label}
    </label>
  }

  return <div className="desktop-settings">
    <fieldset>
      <legend>일반</legend>
      <StartupSetting />
      {toggle('showTray', '시스템 트레이 아이콘 표시')}
      {toggle('closeToTray', '창을 닫아도 시스템 트레이에서 실행', !settings?.options.showTray || !settings?.trayAvailable)}
      {settings?.options.showTray && !settings.trayAvailable &&
        <p role="status">트레이 아이콘을 등록할 수 없습니다. 창을 닫으면 앱이 종료됩니다.</p>}
    </fieldset>
    {settings && <fieldset>
      <legend>알림</legend>
      {toggle('desktopNotifications', '데스크톱 알림 표시')}
      {toggle('notificationSound', '알림 소리 사용', !settings.options.desktopNotifications)}
      {toggle('unreadBadge', '트레이에 미확인 메시지 표시', !settings.options.showTray)}
      {settings.roomNotifications !== null && <label>
        <input type="checkbox" checked={settings.roomNotifications} disabled={busy}
          onChange={(event) => void save({ roomNotifications: event.target.checked })} />
        현재 대화방 알림 허용
      </label>}
    </fieldset>}
    {error && <p className="error" role="alert">{error}</p>}
  </div>
}
