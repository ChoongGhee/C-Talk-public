import { invoke } from '@tauri-apps/api/core'
import { useEffect, useRef, useState } from 'react'
import { errorMessage } from './bridge'

export type RoomFolder = { id: string; name: string; collapsed: boolean }
export type RoomOrganization = {
  favorites: string[]
  folders: RoomFolder[]
  folderByRoom: Record<string, string>
  folderOrder: Record<string, string[]>
}
export type RoomInsertion = { roomId: string; side: 'before' | 'after' }

export function orderedFolderRooms(preferences: RoomOrganization, folderId: string) {
  const ordered = preferences.folderOrder[folderId] ?? []
  const known = new Set(ordered)
  const missing = Object.keys(preferences.folderByRoom)
    .filter((id) => preferences.folderByRoom[id] === folderId && !known.has(id))
    .sort()
  return [...ordered, ...missing]
}

export function insertRoom(order: string[], roomId: string, insertion?: RoomInsertion) {
  if (insertion?.roomId === roomId) return order
  const next = order.filter((id) => id !== roomId)
  const anchor = insertion ? next.indexOf(insertion.roomId) : -1
  const index = anchor < 0 ? next.length : anchor + (insertion?.side === 'after' ? 1 : 0)
  next.splice(index, 0, roomId)
  return next
}

export function placeRoomInFolder(
  preferences: RoomOrganization, roomId: string, folderId?: string, insertion?: RoomInsertion,
) {
  const previous = preferences.folderByRoom[roomId]
  const folderByRoom = { ...preferences.folderByRoom }
  const folderOrder = { ...preferences.folderOrder }
  if (previous && previous !== folderId && folderOrder[previous])
    folderOrder[previous] = folderOrder[previous].filter((id) => id !== roomId)
  if (folderId) {
    folderByRoom[roomId] = folderId
    folderOrder[folderId] = insertRoom(orderedFolderRooms(preferences, folderId), roomId, insertion)
  } else delete folderByRoom[roomId]
  return { ...preferences, folderByRoom, folderOrder }
}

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
