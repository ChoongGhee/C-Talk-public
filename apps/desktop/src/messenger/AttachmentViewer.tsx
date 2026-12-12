import { createContext, useCallback, useContext, useLayoutEffect, useMemo, useState, type ReactNode } from 'react'
import { Modal } from '../ui'
import { errorMessage } from './bridge'
import { prepareAttachmentMedia, releaseAttachmentMedia, type PostedAttachment } from './attachmentTransfer'
import { PreviewCache, type Preview } from './previewCache'

type Media = {
  name: string
  size: number
  video: boolean
  cached?: Preview
  reference: PostedAttachment
}

const Viewer = createContext<(media: Media) => void>(() => {})
const MediaPreviews = createContext<PreviewCache | null>(null)
export const useAttachmentViewer = () => useContext(Viewer)
export const useMediaPreviewCache = () => useContext(MediaPreviews)

export function AttachmentViewerProvider({ children, accountId, roomId }: {
  children: ReactNode; accountId?: string; roomId: string
}) {
  const cache = useMemo(() => new PreviewCache(), [accountId, roomId])
  const [selection, setSelection] = useState<{ media: Media; cache: PreviewCache } | null>(null)
  useLayoutEffect(() => {
    setSelection((previous) => previous?.cache === cache ? previous : null)
    return () => cache.clear()
  }, [cache])
  const open = useCallback((media: Media) => {
    if (media.reference.roomId === roomId) setSelection({ media, cache })
  }, [cache, roomId])
  return <MediaPreviews.Provider value={cache}>
    <Viewer.Provider value={open}>
      {children}
      {selection?.cache === cache && <AttachmentViewer media={selection.media} cache={cache} close={() => setSelection(null)} />}
    </Viewer.Provider>
  </MediaPreviews.Provider>
}

function AttachmentViewer({ media, cache, close }: { media: Media; cache: PreviewCache; close: () => void }) {
  const [src, setSrc] = useState('')
  const [received, setReceived] = useState(0)
  const [error, setError] = useState('')
  useLayoutEffect(() => {
    if (media.cached) {
      const release = cache.retain(media.reference, media.cached)
      if (release) {
        setSrc(media.cached.url)
        return release
      }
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
  }, [cache, media])

  const previewError = '이 미디어를 재생할 수 없습니다. 첨부 카드를 통해 파일을 다운로드할 수 있습니다.'
  return <Modal title={media.name} close={close} className="attachment-viewer">
    {error ? <p role="alert" className="error">{error}</p>
      : !src ? <div className="media-preparing">
        <span>{media.video ? '영상 불러오는 중…' : '이미지 불러오는 중…'}</span>
        <progress aria-label="미디어 불러오기 진행률" value={received} max={media.size || 1} />
      </div>
      : media.video ? <video aria-label={media.name} src={src} controls autoPlay playsInline
        onError={() => setError(previewError)} />
      : <ImageViewerContent src={src} title={media.name} onError={() => setError(previewError)} />}
  </Modal>
}

export function ImageViewerContent({ src, title, onError }: { src: string; title: string; onError: () => void }) {
  const [actual, setActual] = useState(false)
  return <>
    <div className={'image-viewer-content' + (actual ? ' actual' : '')} tabIndex={actual ? 0 : undefined}>
      <img src={src} alt={title} onError={onError} />
    </div>
    <button type="button" className="secondary image-size" aria-pressed={actual}
      onClick={() => setActual(!actual)}>{actual ? '화면에 맞추기' : '원본 크기'}</button>
  </>
}
