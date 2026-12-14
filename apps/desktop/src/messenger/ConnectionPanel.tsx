import { ServerSettingsButton } from './ServerSettings'
import { useEffect, useState, type FormEvent } from 'react'
import { trace } from '../diagnostics'
import { DiagnosticsButton } from '../ui'
import { errorMessage, messenger, type NetworkUpdate } from './bridge'

const rememberedAccountKey = 'ctalk.remembered-account'

function readRememberedAccount() {
  try { return localStorage.getItem(rememberedAccountKey) ?? '' }
  catch { return '' }
}

export function ConnectionPanel({ network }: { network: NetworkUpdate }) {
  const { snapshot, configurationError } = network
  const [account, setAccount] = useState(readRememberedAccount)
  const [rememberAccount, setRememberAccount] = useState(() => Boolean(account))
  const [password, setPassword] = useState('')
  const [newPassword, setNewPassword] = useState('')
  const [confirmation, setConfirmation] = useState('')
  const [changing, setChanging] = useState(false)
  const [changed, setChanged] = useState(false)
  const [operation, setOperation] = useState<'submit' | 'check' | null>(null)
  const [error, setError] = useState('')
  const [serverChecked, setServerChecked] = useState(false)
  const busy = operation !== null
  useEffect(() => {
    trace('login_mounted')
    return () => trace('view_unmounted')
  }, [])
  const status = operation === 'check' ? '서버 연결 확인 중…'
    : operation === 'submit' ? '서버 응답을 기다리고 있습니다…'
    : changing ? '계속하려면 임시 비밀번호를 변경해 주세요.'
    : changed ? '비밀번호를 변경했습니다. 새 비밀번호로 로그인하세요.'
    : snapshot?.phase === 'ended' ? '세션 종료'
    : snapshot?.phase === 'blocked' ? '연결 중단'
    : snapshot ? '로그인 대기' : '연결 대기'

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    if (changing && (!newPassword.trim() || newPassword !== confirmation || password === newPassword)) {
      setError('임시 비밀번호와 다른 새 비밀번호를 입력하고 확인해 주세요.')
      return
    }
    setOperation('submit')
    setChanged(false)
    setServerChecked(false)
    setError('')
    try {
      if (changing) {
        await messenger.changeInitialPassword(account.trim(), password, newPassword)
        setChanging(false)
        setChanged(true)
      } else {
        const login = account.trim()
        await messenger.login(login, password)
        if (rememberAccount) {
          try { localStorage.setItem(rememberedAccountKey, login) }
          catch { /* A local preference must not fail an established login. */ }
        }
      }
    } catch (cause) {
      if (typeof cause === 'object' && cause && 'code' in cause && cause.code === 'password_change_required') {
        setChanging(true)
      } else {
        setError(errorMessage(cause))
      }
    } finally {
      setPassword('')
      setNewPassword('')
      setConfirmation('')
      setOperation(null)
    }
  }

  async function checkServer() {
    if (busy) return
    setOperation('check')
    setError('')
    setServerChecked(false)
    try {
      await messenger.checkServer()
      setServerChecked(true)
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setOperation(null)
    }
  }

  return (
    <main className="connection-screen">
      <section className="connection-panel" aria-label="메신저 연결">
        <h1>{changing ? '임시 비밀번호 변경' : 'C:Talk 로그인'}</h1>
        <p role="status">{status}</p>
        {serverChecked && <p role="status">서버의 HTTPS 연결과 프로토콜 버전을 확인했습니다.</p>}
        {configurationError && <p role="alert">{configurationError}</p>}
        {error && <p role="alert">{error}</p>}
        {snapshot?.phase === 'ended' && <p className="muted">다시 로그인해 주세요.</p>}
        {snapshot?.certificateChanged
          ? <p role="alert">서버 인증서가 바뀌었습니다. 서버 설정에서 새 지문을 다시 확인하세요.</p>
          : snapshot?.phase === 'blocked' && <p className="muted">다른 연결 또는 서버 버전을 확인해 주세요.</p>}
        {!snapshot && <p className="muted">서버 설정에서 IP 주소와 포트를 입력하세요.</p>}
        {snapshot && (
          <form onSubmit={(event) => void submit(event)}>
            <label>계정
              <input autoComplete="username" required readOnly={changing || busy} value={account} onChange={(event) => setAccount(event.target.value)} />
            </label>
            <label>{changing ? '임시 비밀번호' : '비밀번호'}
              <input type="password" autoComplete="current-password" required disabled={busy} value={password}
                onChange={(event) => setPassword(event.target.value)} />
            </label>
            {!changing && <label className="remember-account">
              <input type="checkbox" checked={rememberAccount} disabled={busy} onChange={(event) => {
                const enabled = event.target.checked
                setRememberAccount(enabled)
                if (!enabled) {
                  try { localStorage.removeItem(rememberedAccountKey) }
                  catch { /* Storage may be unavailable in this profile. */ }
                }
              }} /> 아이디 저장
            </label>}
            {changing && <>
              <label>새 비밀번호<input type="password" autoComplete="new-password" required disabled={busy}
                value={newPassword} onChange={(event) => setNewPassword(event.target.value)} /></label>
              <label>새 비밀번호 확인<input type="password" autoComplete="new-password" required disabled={busy}
                value={confirmation} onChange={(event) => setConfirmation(event.target.value)} /></label>
            </>}
            <div className="connection-actions">
              <button className="primary" aria-busy={operation === 'submit'} disabled={busy || !account.trim() || !password}>
                {operation === 'submit' ? (changing ? '변경 중…' : '로그인 중…') : (changing ? '비밀번호 변경' : '로그인')}
              </button>
              {changing && <button type="button" className="secondary" disabled={busy} onClick={() => {
                setChanging(false)
                setError('')
                setPassword('')
                setNewPassword('')
                setConfirmation('')
              }}>로그인으로 돌아가기</button>}
            </div>
          </form>
        )}
        <div className="connection-tools">
          {snapshot && <button className="secondary" type="button" aria-busy={operation === 'check'} disabled={busy}
            onClick={() => void checkServer()}>{operation === 'check' ? '연결 확인 중…' : '서버 연결 확인'}</button>}
          <ServerSettingsButton disabled={busy} />
          <DiagnosticsButton />
        </div>
      </section>
    </main>
  )
}
