import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'
import { errorMessage } from './bridge'

export function StartupSetting() {
  const [enabled, setEnabled] = useState<boolean | null>(null)
  const [busy, setBusy] = useState(true)
  const [error, setError] = useState('')

  useEffect(() => {
    let live = true
    void invoke<boolean>('windows_autostart').then((value) => {
      if (live) setEnabled(value)
    }).catch((cause) => {
      if (live) setError(errorMessage(cause))
    }).finally(() => {
      if (live) setBusy(false)
    })
    return () => { live = false }
  }, [])

  async function change(value: boolean) {
    setBusy(true)
    setError('')
    try { setEnabled(await invoke<boolean>('windows_autostart', { enabled: value })) }
    catch (cause) { setError(errorMessage(cause)) }
    finally { setBusy(false) }
  }

  return (
    <div className="startup-setting">
      <label>
        <input type="checkbox" checked={enabled === true} disabled={busy || enabled === null}
          onChange={(event) => void change(event.target.checked)} />
        Windows 로그인 시 자동 실행
      </label>
      {error && <p role="alert">{error}</p>}
    </div>
  )
}
