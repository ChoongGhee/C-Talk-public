import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState, type ReactNode } from 'react'
import { Modal } from '../ui'
import { avatarJpegPrefix } from './Avatar'
import { ImageViewerContent } from './AttachmentViewer'
import { errorMessage } from './bridge'

function ProfileImageDialog({ id, room, thumbnail, title, close }: {
  id: string; room: boolean; thumbnail: string; title: string; close: () => void
}) {
  const [source, setSource] = useState('')
  const [notice, setNotice] = useState('')
  useEffect(() => {
    let active = true
    let url = ''
    void invoke<ArrayBuffer>('profile_image', { id, room }).then((result) => {
      if (!active) return
      const bytes = new Uint8Array(result)
      const separator = bytes.indexOf(0)
      const type = new TextDecoder().decode(bytes.subarray(0, separator))
      if (separator < 1 || !['image/jpeg', 'image/png', 'image/webp'].includes(type)) {
        throw new Error('이미지 형식을 확인할 수 없습니다.')
      }
      url = URL.createObjectURL(new Blob([bytes.subarray(separator + 1)], { type }))
      setSource(url)
    }).catch((cause: unknown) => {
      if (!active) return
      setNotice((cause as { code?: string } | undefined)?.code === 'not_found'
        ? '이 사진에는 원본이 저장되어 있지 않습니다.'
        : '원본을 불러오지 못했습니다. ' + errorMessage(cause))
    })
    return () => {
      active = false
      if (url) URL.revokeObjectURL(url)
    }
  }, [id, room])

  const fallback = notice ? avatarJpegPrefix + thumbnail : undefined
  return <Modal title={title} close={close} className="attachment-viewer">
    {notice && <p role="status">{notice} 현재 썸네일을 표시합니다.</p>}
    {fallback
      ? <div className="image-viewer-content"><img src={fallback} alt={title + ' 썸네일'} /></div>
      : source
        ? <ImageViewerContent src={source} title={title} onError={() => setNotice('원본 이미지를 표시할 수 없습니다.')} />
        : <p role="status">원본 이미지를 불러오는 중입니다…</p>}
  </Modal>
}

export function ProfileImageButton({ id, room = false, thumbnail, title, children }: {
  id: string; room?: boolean; thumbnail: string; title: string; children?: ReactNode
}) {
  const [open, setOpen] = useState(false)
  return <>
    <button className={children ? 'profile-image-trigger' : 'secondary'} type="button" aria-haspopup="dialog"
      aria-label={title + ' 원본 보기'} onClick={() => setOpen(true)}>{children ?? '원본 사진 보기'}</button>
    {open && <ProfileImageDialog id={id} room={room} thumbnail={thumbnail} title={title}
      close={() => setOpen(false)} />}
  </>
}
