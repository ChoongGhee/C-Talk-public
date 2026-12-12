import { createContext, useContext } from 'react'
import { UserRound } from 'lucide-react'
import type { Member } from './bridge'
import { useChat } from './store'

export const AvatarPhotos = createContext<ReadonlyMap<string, string>>(new Map())
export const avatarJpegPrefix = 'data:image/jpeg;base64,'

export async function avatarThumbnail(file: File, label = '프로필 사진') {
  if (!['image/jpeg', 'image/png', 'image/webp'].includes(file.type) || file.size > 10 * 1024 * 1024) {
    throw new Error('10 MB 이하의 JPG, PNG 또는 WebP 이미지를 선택하세요.')
  }
  const bitmap = await createImageBitmap(file).catch(() => { throw new Error('이미지 파일을 읽을 수 없습니다.') })
  try {
    if (bitmap.width * bitmap.height > 24 * 1024 * 1024) {
      throw new Error('사진의 해상도는 약 2,500만 화소 이하여야 합니다.')
    }
    const canvas = document.createElement('canvas')
    const size = 96
    canvas.width = canvas.height = size
    const context = canvas.getContext('2d')
    if (!context) throw new Error(`${label}을 준비할 수 없습니다.`)
    const side = Math.min(bitmap.width, bitmap.height)
    context.fillStyle = '#ffffff'
    context.fillRect(0, 0, size, size)
    context.drawImage(bitmap, (bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side, 0, 0, size, size)
    for (const quality of [0.85, 0.7, 0.55, 0.4]) {
      const url = canvas.toDataURL('image/jpeg', quality)
      if (url.startsWith(avatarJpegPrefix) && url.length - avatarJpegPrefix.length <= 6144) {
        return url.slice(avatarJpegPrefix.length)
      }
    }
    throw new Error(`${label}으로 변환할 수 없습니다.`)
  } finally {
    bitmap.close()
  }
}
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
