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
  reactionNotifications: boolean
}
type DesktopPreferences = {
  options: Options
  roomNotifications: boolean | null
  trayAvailable: boolean
}

type SettingsChange = { options?: Options; roomNotifications?: boolean }
type DownloadDirectory = { path: string; useDefault: boolean }

export function desktopSettings(roomId?: string, change?: SettingsChange) {
  return invoke<DesktopPreferences>('desktop_settings', { roomId, ...change })
}

export function DesktopSettings({ roomId, category }: {
  roomId?: string
  category?: 'general' | 'notifications'
}) {
  const [settings, setSettings] = useState<DesktopPreferences | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let live = true
    void desktopSettings(roomId).then((current) => {
      if (live) setSettings(current)
    }).catch((cause) => { if (live) setError(errorMessage(cause)) })
    return () => { live = false }
  }, [roomId])

  async function save(change: SettingsChange) {
    if (!settings || busy) return
    setBusy(true)
    setError('')
    setSettings({ ...settings, ...change })
    try { setSettings(await desktopSettings(roomId, change)) }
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

  return <>
    <div hidden={category !== 'general'}>
      <section className="settings-section desktop-settings" aria-labelledby="settings-startup">
        <h3 id="settings-startup">시작 및 시스템 트레이</h3>
        <StartupSetting />
        {toggle('showTray', '시스템 트레이 아이콘 표시')}
        {toggle('closeToTray', '창을 닫아도 시스템 트레이에서 실행', !settings?.options.showTray || !settings?.trayAvailable)}
        {settings?.options.showTray && !settings.trayAvailable &&
          <p role="status">트레이 아이콘을 등록할 수 없습니다. 창을 닫으면 앱이 종료됩니다.</p>}
      </section>
      <DownloadFolderSettings />
    </div>
    <div hidden={category !== 'notifications'}>
      {settings && <section className="settings-section desktop-settings" aria-labelledby="settings-notifications">
        <h3 id="settings-notifications">알림</h3>
        {toggle('desktopNotifications', '데스크톱 알림 표시')}
        {toggle('notificationSound', '알림 소리 사용', !settings.options.desktopNotifications)}
        {toggle('reactionNotifications', '내 메시지의 리액션 알림', !settings.options.desktopNotifications)}
        {toggle('unreadBadge', '트레이에 미확인 메시지 표시', !settings.options.showTray)}
        {settings.roomNotifications !== null && <label>
          <input type="checkbox" checked={settings.roomNotifications} disabled={busy}
            onChange={(event) => void save({ roomNotifications: event.target.checked })} />
          현재 대화방 알림 허용
        </label>}
      </section>}
    </div>
    {category && !settings && !error && <p className="muted settings-error" role="status">환경설정을 불러오는 중…</p>}
    {category && error && <p className="error settings-error" role="alert">{error}</p>}
  </>
}

function DownloadFolderSettings() {
  const [saved, setSaved] = useState<DownloadDirectory>()
  const [path, setPath] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let current = true
    void invoke<DownloadDirectory>('attachment_download_directory').then((directory) => {
      if (current) { setSaved(directory); setPath(directory.path) }
    }).catch((cause) => { if (current) setError(errorMessage(cause)) })
    return () => { current = false }
  }, [])

  async function save(change: string) {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      const directory = await invoke<DownloadDirectory>('attachment_download_directory', { change })
      setSaved(directory)
      setPath(directory.path)
    } catch (cause) { setError(errorMessage(cause)) }
    finally { setBusy(false) }
  }

  return <section className="settings-section desktop-settings" aria-labelledby="settings-downloads">
    <h3 id="settings-downloads">첨부파일 다운로드</h3>
    <form className="download-folder-settings" onSubmit={(event) => { event.preventDefault(); void save(path) }}>
      <label htmlFor="attachment-download-directory">다운로드 폴더</label>
      <input id="attachment-download-directory" value={path} disabled={!saved || busy}
        onChange={(event) => setPath(event.target.value)} spellCheck={false} />
      <div>
        <button className="primary" disabled={!path.trim() || path.trim() === saved?.path || busy}>경로 저장</button>
        <button className="secondary" type="button" disabled={!saved || (saved.useDefault && path === saved.path) || busy}
          onClick={() => void save('')}>기본 폴더 사용</button>
      </div>
      {error && <small className="error" role="alert">{error}</small>}
    </form>
  </section>
}
