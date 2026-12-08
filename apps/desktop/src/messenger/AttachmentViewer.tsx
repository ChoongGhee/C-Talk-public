import { createContext, useContext, useEffect, useState, type ReactNode } from 'react'
import { Modal } from '../ui'
import { errorMessage } from './bridge'
import { prepareAttachmentMedia, releaseAttachmentMedia, type PostedAttachment } from './attachmentTransfer'

type Media = {
  name: string
  size: number
  video: boolean
  cached?: Blob
  reference: PostedAttachment
}

const Viewer = createContext<(media: Media) => void>(() => {})
export const useAttachmentViewer = () => useContext(Viewer)

export function AttachmentViewerProvider({ children }: { children: ReactNode }) {
  const [media, setMedia] = useState<Media | null>(null)
  return <Viewer.Provider value={setMedia}>
    {children}
    {media && <AttachmentViewer media={media} close={() => setMedia(null)} />}
  </Viewer.Provider>
}

function AttachmentViewer({ media, close }: { media: Media; close: () => void }) {
  const [src, setSrc] = useState('')
  const [received, setReceived] = useState(0)
  const [error, setError] = useState('')
  const [actual, setActual] = useState(false)
  useEffect(() => {
    if (media.cached) {
      const url = URL.createObjectURL(media.cached)
      setSrc(url)
      return () => URL.revokeObjectURL(url)
    }
    const id = crypto.randomUUID()
    let active = true
    const release = () => void releaseAttachmentMedia(id).catch(() => {})
    void prepareAttachmentMedia(id, media.reference, (bytes) => {
      if (active) setReceived(bytes)
    }).then((url) => {
      if (active) setSrc(url)
      else release()
    }, (cause) => { if (active) setError(errorMessage(cause)) })
    return () => { active = false; release() }
  }, [media])

  const previewError = '이 미디어를 재생할 수 없습니다. 첨부 카드를 통해 파일을 다운로드할 수 있습니다.'
  return <Modal title={media.name} close={close} className="attachment-viewer">
    {error ? <p role="alert" className="error">{error}</p>
      : !src ? <div className="media-preparing">
        <span>영상 불러오는 중…</span>
        <progress aria-label="영상 불러오기 진행률" value={received} max={media.size || 1} />
      </div>
      : media.video ? <video aria-label={media.name} src={src} controls autoPlay playsInline
        onError={() => setError(previewError)} />
      : <>
        <div className={'image-viewer-content' + (actual ? ' actual' : '')} tabIndex={actual ? 0 : undefined}>
          <img src={src} alt={media.name} onError={() => setError(previewError)} />
        </div>
        <button type="button" className="secondary image-size" aria-pressed={actual}
          onClick={() => setActual(!actual)}>{actual ? '화면에 맞추기' : '원본 크기'}</button>
      </>}
  </Modal>
}
