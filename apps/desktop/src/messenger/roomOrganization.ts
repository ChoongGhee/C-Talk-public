import { invoke } from '@tauri-apps/api/core'
import { useEffect, useRef, useState } from 'react'
import { errorMessage } from './bridge'

export type RoomFolder = { id: string; name: string; collapsed: boolean }
export type RoomOrganization = { favorites: string[]; folders: RoomFolder[]; folderByRoom: Record<string, string> }

export function useRoomOrganization(accountId?: string) {
  const [loaded, setLoaded] = useState<{ accountId: string; value: RoomOrganization }>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const changing = useRef(false)

  useEffect(() => {
    setError('')
    if (!accountId) return
    let active = true
    void invoke<RoomOrganization>('room_list_preferences', { accountId }).then((value) => {
      if (active) setLoaded({ accountId, value })
    }).catch((cause) => { if (active) setError(errorMessage(cause)) })
    return () => { active = false }
  }, [accountId])

  async function save(change: RoomOrganization) {
    if (!accountId || loaded?.accountId !== accountId || changing.current) return false
    changing.current = true
    setBusy(true)
    setError('')
    try {
      const value = await invoke<RoomOrganization>('room_list_preferences', { accountId, change })
      setLoaded((current) => current?.accountId === accountId ? { accountId, value } : current)
      return true
    } catch (cause) {
      setError(errorMessage(cause))
      return false
    } finally {
      changing.current = false
      setBusy(false)
    }
  }

  return { preferences: loaded?.accountId === accountId ? loaded?.value : undefined, busy, error, save }
}
