import { invoke } from '@tauri-apps/api/core'
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react'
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
type StandaloneEmojiSize = 'small' | 'standard' | 'large'

type DesktopPreferences = {
  standaloneEmojiSize: StandaloneEmojiSize
  options: Options
  trayAvailable: boolean
  mutedRoomIds: string[]
}

type SettingsChange = { options?: Partial<Options>; roomNotifications?: boolean; standaloneEmojiSize?: StandaloneEmojiSize }
type DownloadDirectory = { path: string; useDefault: boolean }

function useDesktopPreferences(accountId?: string) {
  const [settings, setSettings] = useState<DesktopPreferences | null>(null)
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [error, setError] = useState('')
  const [pendingEmojiSize, setPendingEmojiSize] = useState<StandaloneEmojiSize>()
  const writing = useRef(new Set<string>())
  const writes = useRef(Promise.resolve())

  useEffect(() => {
    if (!accountId) return
    let live = true
    void invoke<DesktopPreferences>('desktop_settings', { accountId }).then((value) => {
      if (live) setSettings(value)
    }).catch((cause) => { if (live) setError(errorMessage(cause)) })
    return () => { live = false }
  }, [accountId])

  async function save(key: string, value: boolean | StandaloneEmojiSize, change: SettingsChange, roomId?: string) {
    if (!settings || writing.current.has(key)) return false
    writing.current.add(key)
    if (typeof value === 'boolean') setPending((current) => ({ ...current, [key]: value }))
    else setPendingEmojiSize(value)
    setError('')
    const write = writes.current.then(() => invoke<DesktopPreferences>('desktop_settings', { accountId, roomId, ...change }))
    writes.current = write.then(() => {}, () => {})
    try {
      setSettings(await write)
      return true
    } catch (cause) {
      setError(errorMessage(cause))
      return false
    } finally {
      writing.current.delete(key)
      if (typeof value !== 'boolean') setPendingEmojiSize(undefined)
      else setPending((current) => {
        const next = { ...current }
        delete next[key]
        return next
      })
    }
  }

  return {
    options: settings?.options,
    emojiSize: pendingEmojiSize ?? settings?.standaloneEmojiSize ?? 'standard',
    emojiSizePending: pendingEmojiSize !== undefined,
    saveEmojiSize: (size: StandaloneEmojiSize) => save('standaloneEmojiSize', size, { standaloneEmojiSize: size }),
    trayAvailable: settings?.trayAvailable,
    pending,
    error,
    roomEnabled: (roomId: string) => settings ? pending[roomId] ?? !settings.mutedRoomIds.includes(roomId) : undefined,
    saveOption: (key: keyof Options, value: boolean) => save(key, value, { options: { [key]: value } }),
    saveRoom: (roomId: string, value: boolean) => save(roomId, value, { roomNotifications: value }, roomId),
  }
}

const DesktopPreferencesContext = createContext<ReturnType<typeof useDesktopPreferences> | null>(null)

export function DesktopPreferencesProvider({ accountId, children }: { accountId?: string; children: ReactNode }) {
  const preferences = useDesktopPreferences(accountId)
  return <DesktopPreferencesContext.Provider value={preferences}>{children}</DesktopPreferencesContext.Provider>
}

export function useDesktopSettings() {
  const preferences = useContext(DesktopPreferencesContext)
  if (!preferences) throw new Error('Desktop settings provider missing')
  return preferences
}

export function DesktopSettings({ roomId, category }: {
  roomId?: string
  category?: 'general' | 'notifications' | 'reactions'
}) {
  const { options, trayAvailable, pending, error, roomEnabled, saveOption, saveRoom } = useDesktopSettings()
  const { emojiSize, emojiSizePending, saveEmojiSize } = useDesktopSettings()
  const roomNotifications = roomId ? roomEnabled(roomId) : undefined
  const showTray = pending.showTray ?? options?.showTray
  const desktopNotifications = pending.desktopNotifications ?? options?.desktopNotifications

  function toggle(key: keyof Options, label: string, disabled = false) {
    return options && <label>
      <input type="checkbox" checked={pending[key] ?? options[key]} disabled={key in pending || disabled}
        onChange={(event) => void saveOption(key, event.target.checked)} />
      {label}
    </label>
  }

  return <>
    <div hidden={category !== 'general'}>
      <section className="settings-section desktop-settings" aria-labelledby="settings-startup">
        <h3 id="settings-startup">시작 및 시스템 트레이</h3>
        <StartupSetting />
        {toggle('showTray', '시스템 트레이 아이콘 표시')}
        {toggle('closeToTray', '창을 닫아도 시스템 트레이에서 실행', !showTray || !trayAvailable)}
        {showTray && !trayAvailable &&
          <p role="status">트레이 아이콘을 등록할 수 없습니다. 창을 닫으면 앱이 종료됩니다.</p>}
      </section>
      <DownloadFolderSettings />
    </div>
    <div hidden={category !== 'notifications'}>
      {options && <section className="settings-section desktop-settings" aria-labelledby="settings-notifications">
        <h3 id="settings-notifications">알림</h3>
        {toggle('desktopNotifications', '데스크톱 알림 표시')}
        {toggle('notificationSound', '알림 소리 사용', !desktopNotifications)}
        {toggle('reactionNotifications', '내 메시지의 리액션 알림', !desktopNotifications)}
        {toggle('unreadBadge', '트레이에 미확인 알림 표시', !showTray)}
        {roomId && roomNotifications !== undefined && <label>
          <input type="checkbox" checked={roomNotifications} disabled={roomId in pending}
            onChange={(event) => void saveRoom(roomId, event.target.checked)} />
          현재 대화방 알림 허용
        </label>}
      </section>}
    </div>
    {category === 'reactions' && options && <section className="settings-section desktop-settings" aria-labelledby="settings-emoji-size">
      <h3 id="settings-emoji-size">이모지 표시</h3>
      <div className="emoji-display-controls">
        <label htmlFor="standalone-emoji-size">단독 이모지 크기</label>
        <select id="standalone-emoji-size" value={emojiSize} disabled={emojiSizePending}
          onChange={(event) => void saveEmojiSize(event.target.value as StandaloneEmojiSize)}>
          <option value="small">작게</option>
          <option value="standard">기본</option>
          <option value="large">크게</option>
        </select>
        <button type="button" className="secondary" disabled={emojiSizePending || emojiSize === 'standard'}
          onClick={() => void saveEmojiSize('standard')}>기본 크기로 복원</button>
      </div>
    </section>}
    {category && !options && !error && <p className="muted settings-error" role="status">환경설정을 불러오는 중…</p>}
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
