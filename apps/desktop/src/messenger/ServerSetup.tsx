import { useEffect, useState, type FormEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './bridge'

type Address = { host: string; port: number }
type Certificate = { id: string; address: string; fingerprint: string; previousFingerprint: string | null }

export function ServerSetup({ close }: { close: () => void }) {
  const [ip, setIp] = useState('')
  const [port, setPort] = useState('443')
  const [candidate, setCandidate] = useState<Certificate>()
  const [waiting, setWaiting] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let live = true
    void invoke<Address | null>('saved_server').then((address) => {
      if (live && address) { setIp(address.host); setPort(String(address.port)) }
    }, () => undefined)
    return () => { live = false }
  }, [])

  async function preview(event: FormEvent) {
    event.preventDefault()
    setWaiting(true)
    setError('')
    try {
      setCandidate(await invoke<Certificate>('preview_server_certificate', { address: ip, port: Number(port) }))
    } catch (cause) {
      setError(typeof cause === 'string' ? cause : errorMessage(cause))
    } finally {
      setWaiting(false)
    }
  }

  async function trust(certificate: Certificate) {
    setWaiting(true)
    setError('')
    try {
      await invoke('save_server_trust', { id: certificate.id })
    } catch (cause) {
      setCandidate(undefined)
      setError(typeof cause === 'string' ? cause : errorMessage(cause))
    } finally {
      setWaiting(false)
    }
  }

  if (candidate) return <div className="certificate-review">
    <p>{candidate.address}</p>
    {candidate.previousFingerprint && <p role="alert">기존 인증서와 다릅니다. 기존 SHA-256 <code>{candidate.previousFingerprint}</code></p>}
    <p>인증서 SHA-256 <code>{candidate.fingerprint}</code></p>
    <p>서버 관리자가 알려준 지문과 일치하면 이 인증서를 신뢰하세요.</p>
    <button className="primary" type="button" disabled={waiting} onClick={() => void trust(candidate)}>
      {waiting ? '서버 확인 중…' : '예, 신뢰합니다'}
    </button>
    <button className="secondary" type="button" disabled={waiting} onClick={() => setCandidate(undefined)}>아니요</button>
  </div>

  return <form className="server-setup" onSubmit={(event) => void preview(event)}>
    <label>서버 IP<input required value={ip} disabled={waiting} placeholder="예: 192.0.2.10"
      onChange={(event) => setIp(event.target.value)} /></label>
    <label>포트<input required min={1} max={65535} type="number" disabled={waiting} value={port}
      onChange={(event) => setPort(event.target.value)} /></label>
    {error && <p role="alert">{error}</p>}
    <button className="primary" type="submit" disabled={waiting}>
      {waiting ? '인증서 확인 중…' : '인증서 확인'}
    </button>
    <button className="secondary" type="button" onClick={close}>나중에 설정</button>
  </form>
}
