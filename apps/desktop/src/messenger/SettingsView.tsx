import { ServerSettingsButton } from './ServerSettings'
import { pickMessengerFile } from './filePicker'
import { useContext, useLayoutEffect, useRef, useState, type FormEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { ArrowLeft, Bell, FileInput, Monitor, Smile, Stethoscope, UserRound } from 'lucide-react'
import { DiagnosticsButton, IconButton } from '../ui'
import { Avatar, AvatarPhotos, avatarThumbnail } from './Avatar'
import { errorMessage, type Member } from './bridge'
import { DesktopSettings } from './DesktopSettings'
import { ProfileImageButton } from './ProfileImage'
import { QuickReactionsSettings } from './reactions'

function AvatarSettings({ user, online }: { user: Member; online: boolean }) {
  const photo = useContext(AvatarPhotos).get(user.id)
  const [busy, setBusy] = useState(false)
  const [feedback, setFeedback] = useState<{ text: string; error?: boolean }>()
  async function save(remove = false) {
    setBusy(true)
    setFeedback(undefined)
    try {
      const file = remove ? null : await pickMessengerFile('profile')
      if (file === undefined) return
      if (file) {
        const thumbnail = await avatarThumbnail(file)
        const savedOriginal = await invoke<boolean>('save_avatar_original', await file.arrayBuffer(), {
          headers: { 'x-ctalk-thumbnail': thumbnail },
        })
        setFeedback({ text: savedOriginal ? '프로필 사진을 저장했습니다.'
          : '프로필 사진을 저장했습니다. 원본을 저장하려면 서버 업데이트가 필요합니다.' })
      } else {
        await invoke('native_set_avatar', { avatarJpeg: null })
        setFeedback({ text: '기본 아이콘으로 변경했습니다.' })
      }
    } catch (cause) {
      const code = (cause as { code?: string } | undefined)?.code
      setFeedback({ error: true, text: code === 'not_found'
        ? '프로필 사진을 변경하려면 서버를 v0.3.2 이상으로 업데이트하세요.' : errorMessage(cause) })
    } finally {
      setBusy(false)
    }
  }
  return <div className="settings-avatar-actions">
    <button type="button" className="secondary" disabled={busy || !online} onClick={() => void save()}>
      {busy ? '변경 중…' : '프로필 사진 변경'}
    </button>
    {photo && <button type="button" className="secondary" disabled={busy || !online}
      onClick={() => void save(true)}>기본 아이콘으로 변경</button>}
    {photo && <ProfileImageButton id={user.id} thumbnail={photo} title="내 프로필 사진" />}
    <small className="muted">등록한 원본 사진은 로그인한 멤버가 볼 수 있습니다.</small>
    {feedback && <p className={feedback.error ? 'error' : 'muted'} role={feedback.error ? 'alert' : 'status'}>{feedback.text}</p>}
  </div>
}

function PasswordSettings({ online }: { online: boolean }) {
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState('')
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy || !online) return
    const form = new FormData(event.currentTarget)
    const currentPassword = String(form.get('currentPassword'))
    const newPassword = String(form.get('newPassword'))
    if (newPassword !== form.get('confirmation')) {
      setError('새 비밀번호와 확인 값이 일치하지 않습니다.')
      return
    }
    if (!newPassword.trim() || newPassword === currentPassword) {
      setError('현재 비밀번호와 다른 새 비밀번호를 입력하세요.')
      return
    }
    setError('')
    setBusy(true)
    try {
      await invoke('change_password', { request: { currentPassword, newPassword } })
      setOpen(false)
      setSaved(true)
    } catch (cause) {
      const code = (cause as { code?: string } | undefined)?.code
      setError(code === 'auth_failed' ? '현재 비밀번호를 확인해 주세요.' : errorMessage(cause))
    } finally {
      setBusy(false)
    }
  }

  return <div className="settings-password">
    {!open && <button type="button" className="secondary" disabled={!online} onClick={() => {
      setSaved(false)
      setError('')
      setOpen(true)
    }}>비밀번호 변경</button>}
    {open && <form className="native-dialog" aria-label="비밀번호 변경" onSubmit={(event) => void submit(event)}>
      <label>현재 비밀번호<input name="currentPassword" type="password" autoComplete="current-password" required disabled={busy} maxLength={1024} /></label>
      <label>새 비밀번호<input name="newPassword" type="password" autoComplete="new-password" required disabled={busy} maxLength={1024} /></label>
      <label>새 비밀번호 확인<input name="confirmation" type="password" autoComplete="new-password" required disabled={busy} maxLength={1024} /></label>
      {error && <p className="error" role="alert">{error}</p>}
      <div className="group-actions">
        <button type="button" className="secondary" disabled={busy} onClick={() => setOpen(false)}>취소</button>
        <button type="submit" className="primary" disabled={busy || !online}>{busy ? '변경 중…' : '변경 저장'}</button>
      </div>
    </form>}
    {saved && <p className="muted" role="status">비밀번호를 변경했습니다.</p>}
  </div>
}

const categories = [
  { id: 'account', label: '계정', icon: UserRound },
  { id: 'general', label: '일반', icon: Monitor },
  { id: 'notifications', label: '알림', icon: Bell },
  { id: 'reactions', label: '이모지 및 반응', icon: Smile },
  { id: 'tools', label: '진단 및 대화 이력', icon: Stethoscope },
] as const

export function SettingsView({ user, native, roomId, close, importHistory, online }: {
  user: Member | null
  native: boolean
  roomId?: string
  close: () => void
  importHistory?: () => void
  online: boolean
}) {
  const [category, setCategory] = useState<(typeof categories)[number]['id']>(user ? 'account' : native ? 'general' : 'reactions')
  const title = useRef<HTMLHeadingElement>(null)
  const detail = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => { if (detail.current) detail.current.scrollTop = 0 }, [category])
  useLayoutEffect(() => title.current?.focus({ preventScroll: true }), [])

  return (
    <section className="settings-view" aria-labelledby="settings-title" onKeyDown={(event) => {
      if (event.key === 'Escape' && !event.defaultPrevented && !(event.target as HTMLElement).closest('dialog')) {
        event.preventDefault()
        close()
      }
    }}>
      <header className="settings-header">
        <IconButton label="대화로 돌아가기" onClick={close}><ArrowLeft /></IconButton>
        <h2 id="settings-title" ref={title} tabIndex={-1}>환경설정</h2>
      </header>
      <div className="settings-layout">
        <nav className="settings-categories" aria-label="환경설정 카테고리">
          {categories.filter(({ id }) => id === 'account' ? Boolean(user)
            : native || (id !== 'general' && id !== 'notifications')).map(({ id, label, icon: Icon }) =>
            <button type="button" key={id} aria-current={category === id ? 'page' : undefined}
              onClick={() => setCategory(id)}><Icon size={16} aria-hidden="true" /><span>{label}</span></button>)}
        </nav>
        <div className="settings-scroll" ref={detail}>
          <div className="settings-content">
            <div hidden={category !== 'account'}>
              {user && <section className="settings-section" aria-labelledby="settings-account">
                <h3 id="settings-account">계정</h3>
                <div className="person settings-profile">
                  <Avatar member={user} presence={native} />
                  <div><b>{user.name}</b><small>{user.id.toUpperCase()}</small></div>
                </div>
                {native && <AvatarSettings user={user} online={online} />}
                {native && <PasswordSettings online={online} />}
              </section>}
            </div>
            {native && category === 'general' && <section className="settings-section" aria-label="서버 연결">
              <ServerSettingsButton />
            </section>}
            {native && <DesktopSettings key={roomId ?? ''} roomId={roomId}
              category={category === 'general' || category === 'notifications' || category === 'reactions' ? category : undefined} />}
            <div hidden={category !== 'reactions'}><QuickReactionsSettings /></div>
            <div hidden={category !== 'tools'}>
              <section className="settings-section" aria-labelledby="settings-tools">
                <h3 id="settings-tools">진단 및 대화 이력</h3>
                <div className="settings-tools">
                  <DiagnosticsButton />
                  {importHistory && <button type="button" className="secondary" disabled={!online}
                    onClick={importHistory}><FileInput size={15} />대화 이력 가져오기</button>}
                </div>
              </section>
            </div>
          </div>
        </div>
      </div>
    </section>
  )
}
