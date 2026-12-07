import { useContext, useLayoutEffect, useRef, useState, type FormEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { ArrowLeft } from 'lucide-react'
import { DiagnosticsButton, IconButton } from '../ui'
import { Avatar, AvatarPhotos, avatarJpegPrefix } from './Avatar'
import { errorMessage, type Member } from './bridge'
import { DesktopSettings } from './DesktopSettings'
import { QuickReactionsSettings } from './reactions'

async function avatarThumbnail(file: File) {
  if (!['image/jpeg', 'image/png', 'image/webp'].includes(file.type) || file.size > 10 * 1024 * 1024) {
    throw new Error('10 MB 이하의 JPG, PNG 또는 WebP 이미지를 선택하세요.')
  }
  const bitmap = await createImageBitmap(file).catch(() => { throw new Error('이미지 파일을 읽을 수 없습니다.') })
  try {
    const canvas = document.createElement('canvas')
    canvas.width = canvas.height = 96
    const context = canvas.getContext('2d')
    if (!context) throw new Error('프로필 사진을 준비할 수 없습니다.')
    const side = Math.min(bitmap.width, bitmap.height)
    context.fillStyle = '#ffffff'
    context.fillRect(0, 0, 96, 96)
    context.drawImage(bitmap, (bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side, 0, 0, 96, 96)
    for (const quality of [0.85, 0.7, 0.55, 0.4]) {
      const url = canvas.toDataURL('image/jpeg', quality)
      if (url.startsWith(avatarJpegPrefix) && url.length - avatarJpegPrefix.length <= 6144) {
        return url.slice(avatarJpegPrefix.length)
      }
    }
    throw new Error('프로필 사진으로 변환할 수 없습니다.')
  } finally {
    bitmap.close()
  }
}

function AvatarSettings({ user, online }: { user: Member; online: boolean }) {
  const photo = useContext(AvatarPhotos).get(user.id)
  const input = useRef<HTMLInputElement>(null)
  const [busy, setBusy] = useState(false)
  const [feedback, setFeedback] = useState<{ text: string; error?: boolean }>()
  async function save(file: File | null) {
    setBusy(true)
    setFeedback(undefined)
    try {
      const avatarJpeg = file ? await avatarThumbnail(file) : null
      await invoke('native_set_avatar', { avatarJpeg })
      setFeedback({ text: file ? '프로필 사진을 저장했습니다.' : '기본 아이콘으로 변경했습니다.' })
    } catch (cause) {
      const code = (cause as { code?: string } | undefined)?.code
      setFeedback({ error: true, text: code === 'not_found'
        ? '프로필 사진을 변경하려면 서버를 v0.3.2 이상으로 업데이트하세요.' : errorMessage(cause) })
    } finally {
      setBusy(false)
    }
  }
  return <div className="settings-avatar-actions">
    <input ref={input} hidden type="file" accept="image/jpeg,image/png,image/webp"
      aria-label="프로필 사진 파일" onChange={(event) => {
        const file = event.currentTarget.files?.[0]
        event.currentTarget.value = ''
        if (file) void save(file)
      }} />
    <button type="button" className="secondary" disabled={busy || !online} onClick={() => input.current?.click()}>
      {busy ? '변경 중…' : '프로필 사진 변경'}
    </button>
    {photo && <button type="button" className="secondary" disabled={busy || !online}
      onClick={() => void save(null)}>기본 아이콘으로 변경</button>}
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
            {native && <AvatarSettings user={user} online={online} />}
            {native && <PasswordSettings online={online} />}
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
