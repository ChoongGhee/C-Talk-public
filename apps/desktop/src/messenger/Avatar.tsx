import { createContext, useContext } from 'react'
import { UserRound } from 'lucide-react'
import type { Member } from './bridge'
import { useChat } from './store'

export const AvatarPhotos = createContext<ReadonlyMap<string, string>>(new Map())
export const avatarJpegPrefix = 'data:image/jpeg;base64,'
const presenceLabels = {
  online: '온라인',
  away: '자리 비움',
  offline: '오프라인',
  unknown: '접속 확인 중',
}

export function Presence({ userId, label = false }: { userId: string; label?: boolean }) {
  const status = useChat((state) => {
    if (!state.online) return 'unknown'
    if (!state.onlineUsers.has(userId)) return 'offline'
    return state.awayUsers.has(userId) ? 'away' : 'online'
  })
  const description = presenceLabels[status]
  return label ? <span className="presence-label">{description}</span>
    : <span className="presence-dot" data-presence={status} title={description} role="img" aria-label={description} />
}

export function Avatar({ member, presence = false }: { member?: Member; presence?: boolean }) {
  const photos = useContext(AvatarPhotos)
  const image = member ? photos.get(member.id) : undefined
  const face = presence && member ? 'avatar-face' : 'avatar'
  const portrait = image ? (
    <img className={face} src={avatarJpegPrefix + image} alt="" />
  ) : (
    <span className={face + ' avatar-placeholder'} aria-hidden="true">
      <UserRound />
    </span>
  )
  return presence && member ? <span className="avatar avatar-with-presence">
    {portrait}
    <Presence userId={member.id} />
  </span> : portrait
}
