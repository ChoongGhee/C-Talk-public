import { useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Download } from 'lucide-react'
import { Modal } from './ui'

export function AppUpdate({ version }: { version: string | null }) {
  const [open, setOpen] = useState(false)
  const [installing, setInstalling] = useState(false)
  const [error, setError] = useState('')

  async function install() {
    setError('')
    setInstalling(true)
    try {
      await invoke('install_client_update', { version })
    } catch (cause) {
      setError(cause === 'update_busy' ? '새 버전을 확인 중입니다. 잠시 후 다시 시도하세요.'
        : cause === 'update_changed' ? '새 버전 정보가 바뀌었습니다. 업데이트 아이콘에서 다시 확인하세요.'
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
