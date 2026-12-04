import { useEffect, useState } from 'react'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { Download } from 'lucide-react'
import { Modal } from './ui'

const CHECK_INTERVAL = 4 * 60 * 60 * 1000

export function AppUpdate() {
  const [version, setVersion] = useState<string | null>(null)
  const [open, setOpen] = useState(false)
  const [installing, setInstalling] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!isTauri()) return
    let active = true
    function check() {
      void invoke<string | null>('check_client_update').then(
        (version) => { if (active) setVersion(version) },
        () => undefined,
      )
    }
    const first = window.setTimeout(check, 1000)
    const timer = window.setInterval(check, CHECK_INTERVAL)
    return () => {
      active = false
      window.clearTimeout(first)
      window.clearInterval(timer)
    }
  }, [])

  async function install() {
    setError('')
    setInstalling(true)
    try {
      await invoke('install_client_update', { version })
    } catch (cause) {
      setError(cause === 'update_changed'
        ? '새 버전 정보가 바뀌었습니다. 앱을 다시 열어 확인하세요.'
        : '업데이트를 설치할 수 없습니다. 인터넷 연결을 확인하고 다시 시도하세요.')
    } finally {
      setInstalling(false)
    }
  }

  if (!version) return null
  return <>
    <button className="rail-link" type="button" title={`C:Talk v${version} 업데이트`}
      onClick={() => setOpen(true)}>
      <Download size={19} /><span>업데이트</span>
    </button>
    {open && <Modal title={`C:Talk v${version} 업데이트`} close={() => { if (!installing) setOpen(false) }}>
      <p>준비가 완료되면 C:Talk이 종료되고 새 버전으로 다시 열립니다.</p>
      {error && <p className="error" role="alert">{error}</p>}
      <button className="primary" type="button" disabled={installing} onClick={() => void install()}>
        {installing ? '업데이트 받는 중…' : '업데이트 설치'}
      </button>
    </Modal>}
  </>
}
