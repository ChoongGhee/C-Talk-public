import { useEffect, useState, type FormEvent } from 'react'
import { Modal } from '../ui'
import { errorMessage } from './bridge'
import { serverSettings, type CertificatePreview } from './serverConnection'

export function ServerSettingsButton({ disabled = false }: { disabled?: boolean }) {
  const [open, setOpen] = useState(false)
  return <>
    <button type="button" className="secondary" disabled={disabled} onClick={() => setOpen(true)}>서버 설정</button>
    {open && <ServerSettingsDialog close={() => setOpen(false)} />}
  </>
}

function ServerSettingsDialog({ close }: { close: () => void }) {
  const [host, setHost] = useState('')
  const [port, setPort] = useState('443')
  const [preview, setPreview] = useState<CertificatePreview | null>(null)
  const [operation, setOperation] = useState<'load' | 'preview' | 'save' | null>('load')
  const [error, setError] = useState('')
  const busy = operation !== null

  useEffect(() => {
    let active = true
    void serverSettings.current().then(address => {
      if (!active || !address) return
      setHost(address.host)
      setPort(String(address.port))
    }).catch(cause => {
      if (active) setError(errorMessage(cause))
    }).finally(() => {
      if (active) setOperation(null)
    })
    return () => { active = false }
  }, [])

  async function inspect(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    setError('')
    setPreview(null)
    setOperation('preview')
    try {
      setPreview(await serverSettings.preview(host.trim(), Number(port)))
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setOperation(null)
    }
  }

  async function save() {
    if (!preview || busy) return
    setError('')
    setOperation('save')
    try {
      await serverSettings.save(host.trim(), Number(port), preview.fingerprint)
    } catch (cause) {
      setPreview(null)
      setError(errorMessage(cause))
      setOperation(null)
    }
  }

  return <Modal title="서버 설정" close={() => { if (!busy) close() }}>
    <form className="native-dialog" onSubmit={(event) => void inspect(event)}>
      <label>서버 IP 주소
        <input value={host} disabled={busy} required maxLength={45} autoComplete="off"
          onChange={event => { setHost(event.target.value); setPreview(null); setError('') }} />
      </label>
      <label>포트
        <input type="number" value={port} disabled={busy} required min={1} max={65535} step={1}
          onChange={event => { setPort(event.target.value); setPreview(null); setError('') }} />
      </label>
      {preview && <div>
        <p>{preview.origin}</p>
        {preview.previousFingerprint && <p role="alert">
          이 주소에 저장된 인증서와 지문이 다릅니다. 이전 지문 <code style={{ overflowWrap: 'anywhere' }}>{preview.previousFingerprint}</code>
        </p>}
        <p>SHA-256 인증서 지문 <code style={{ overflowWrap: 'anywhere' }}>{preview.fingerprint}</code></p>
        <p className="muted">서버 관리자가 제공한 지문과 일치하는지 확인하세요. 저장하면 앱이 재시작되고 다시 로그인해야 합니다.</p>
      </div>}
      {error && <p className="error" role="alert">{error}</p>}
      {operation === 'save' && <p role="status">연결을 확인하고 앱을 다시 시작합니다…</p>}
      <div className="group-actions">
        <button type="button" className="secondary" disabled={busy} onClick={close}>취소</button>
        <button type="submit" className={preview ? 'secondary' : 'primary'} disabled={busy || !host.trim()}>
          {operation === 'preview' ? '인증서 가져오는 중…' : '인증서 가져오기'}
        </button>
        {preview && <button type="button" className="primary" disabled={busy}
          onClick={() => void save()}>지문 확인 및 저장</button>}
      </div>
    </form>
  </Modal>
}
