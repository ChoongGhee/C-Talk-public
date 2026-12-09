import { memo, useEffect, useMemo, useRef, useState } from 'react'
import { Download, FileText, FolderOpen, Play, Video, X } from 'lucide-react'
import { ContextMenu, MenuItem, useContextMenu } from '../ContextMenu'
import { IconButton } from '../ui'
import { errorMessage, type Message } from './bridge'
import {
  attachmentDraftPreview, downloadWithProgress, fileSize, hasDownloadedAttachment, isGif, isPreviewImage, loadAttachmentPreview,
  maxPreviewSize, openDownloadedAttachment, playableVideoType, useAttachmentDownloads,
  type AttachmentSource, type DraftAttachment, type MessageAttachment,
} from './attachmentTransfer'
import { useChat } from './store'
import { useAttachmentViewer } from './AttachmentViewer'

function DraftPreview({ file, name }: { file: AttachmentSource; name: string }) {
  const [preview, setPreview] = useState('')
  useEffect(() => {
    if ((!isPreviewImage(file.type) && !isGif(file)) || file.size > maxPreviewSize) return
    let current = true
    let url: string | undefined
    void attachmentDraftPreview(file).then((blob) => {
      if (!current) return
      url = URL.createObjectURL(blob)
      setPreview(url)
    }).catch(() => {})
    return () => { current = false; if (url) URL.revokeObjectURL(url) }
  }, [file])
  return preview ? <img src={preview} alt={name} /> : <FileText aria-hidden="true" size={20} />
}

export function AttachmentDraftList({ files, sending, locked, failed, remove }: {
  files: DraftAttachment[]; sending: boolean; locked: boolean; failed: boolean; remove: (id: string) => void
}) {
  return <ul className="attachment-list" aria-label="첨부할 파일">
    {files.map((item) => <li key={item.id} className="attachment draft-attachment">
      <span className="attachment-draft-preview" data-dimmed={item.pastedGif && !failed && !item.uploaded || undefined}>
        <DraftPreview file={item.file} name={item.name} />
      </span>
      <div className="attachment-info">
        <b title={item.name}>{item.name}</b>
        <small>{fileSize(item.file.size)}{item.uploaded && ' · 업로드 완료'}</small>
        {sending && !item.uploaded && <progress aria-label={item.name + ' 업로드 진행률'} value={item.progress} max={item.file.size || 1} />}
      </div>
      <IconButton label={item.name + ' 첨부 취소'} disabled={sending || locked} onClick={() => remove(item.id)}><X size={15} /></IconButton>
    </li>)}
  </ul>
}

function AttachmentCard({ roomId, messageId, file, visual }: {
  roomId: string; messageId: string; file: MessageAttachment; visual: boolean
}) {
  const online = useChat((state) => state.online)
  const userId = useChat((state) => state.user?.id)
  const openViewer = useAttachmentViewer()
  const size = Number(file.sizeBytes)
  const image = isPreviewImage(file.mediaType)
  const videoMime = playableVideoType(file)
  const video = Boolean(videoMime)
  const canPreview = size <= maxPreviewSize && (image || video)
  const [preview, setPreview] = useState<{ url: string; blob: Blob }>()
  const [previewError, setPreviewError] = useState(false)
  const [attempt, setAttempt] = useState(0)
  const [downloaded, setDownloaded] = useState(false)
  const [feedback, setFeedback] = useState<{ text: string; error?: boolean }>()
  const menu = useContextMenu<null>()
  const downloadButton = useRef<HTMLButtonElement>(null)
  const { attachmentId, mediaType } = file
  const reference = useMemo(() => ({ roomId, messageId, attachmentId }), [roomId, messageId, attachmentId])
  const downloadKey = userId + ':' + roomId + ':' + messageId + ':' + attachmentId
  const received = useAttachmentDownloads((state) => state[downloadKey])
  const downloading = received !== undefined

  useEffect(() => {
    if (downloading) return
    let current = true
    const check = () => void hasDownloadedAttachment(reference).then((saved) => {
      if (current) setDownloaded(saved)
    }).catch(() => {})
    check()
    window.addEventListener('focus', check)
    return () => { current = false; window.removeEventListener('focus', check) }
  }, [downloading, reference, userId])

  useEffect(() => {
    if (!online || !canPreview) return
    let active = true
    let url = ''
    setPreview(undefined)
    setPreviewError(false)
    void loadAttachmentPreview(reference).then((bytes) => {
      if (!active) return
      const blob = new Blob([bytes], { type: videoMime ?? mediaType })
      url = URL.createObjectURL(blob)
      setPreview({ url, blob })
    }).catch(() => { if (active) setPreviewError(true) })
    return () => { active = false; if (url) URL.revokeObjectURL(url) }
  }, [reference, mediaType, videoMime, canPreview, online, attempt])

  async function fileAction() {
    if (downloading || (!downloaded && !online)) return
    setFeedback(undefined)
    try {
      if (downloaded) {
        if (await openDownloadedAttachment(reference)) return
        setDownloaded(false)
        setFeedback({ text: '파일을 찾을 수 없습니다. 다시 다운로드해 주세요.', error: true })
      } else {
        const name = await downloadWithProgress(downloadKey, reference)
        if (!name) return
        setDownloaded(true)
        setFeedback({ text: '다운로드 폴더에 저장했습니다. ' + name })
      }
    } catch (cause) { setFeedback({ text: errorMessage(cause), error: true }) }
  }

  function showMedia() {
    openViewer({ name: file.name, size, video, cached: previewError ? undefined : preview?.blob, reference })
  }

  const fileActionLabel = downloaded ? '파일 열기' : '다운로드'
  const fileActionDisabled = downloading || (!downloaded && !online)
  const ActionIcon = downloaded ? FolderOpen : Download
  const action = <IconButton ref={downloadButton} className={visual ? 'icon media-file-action' : 'icon'}
    label={file.name + ' ' + fileActionLabel} disabled={fileActionDisabled}
    onClick={() => void fileAction()}><ActionIcon size={16} /></IconButton>
  return <li className={'attachment posted-attachment' + (visual ? ' attachment-visual' : '')}
    onContextMenu={(event) => menu.open(event, null, downloadButton.current ?? event.currentTarget)}
    onKeyDown={(event) => menu.open(event, null, downloadButton.current ?? event.currentTarget)}>
    {image && canPreview && <div className="attachment-preview">
      {!online ? <small>연결 후 미리보기를 볼 수 있습니다.</small>
        : previewError ? <button type="button" className="subtle" onClick={() => setAttempt(attempt + 1)}>미리보기 다시 시도</button>
        : preview ? <button type="button" className="attachment-image-button" aria-label={file.name + ' 확대'} onClick={showMedia}>
          <img src={preview.url} alt={file.name} onError={() => setPreviewError(true)} />
        </button>
        : <small>이미지 불러오는 중…</small>}
    </div>}
    {video && <div className="attachment-preview attachment-video-preview">
      {preview && online && !previewError ? <video src={preview.url} preload="auto" muted playsInline aria-hidden="true"
        onError={() => setPreviewError(true)} /> : <Video size={30} aria-hidden="true" />}
      <button type="button" className="media-play" aria-label={file.name + ' 영상 재생'} disabled={!online} onClick={showMedia}>
        <Play size={19} aria-hidden="true" />
      </button>
    </div>}
    {visual ? action : <div className="attachment-file">
      <FileText aria-hidden="true" size={19} />
      <div className="attachment-info">
        <b title={file.name}>{file.name}</b>
        <small>{fileSize(size)}</small>
      </div>
      {action}
    </div>}
    {downloading && <progress aria-label={file.name + ' 다운로드 진행률'} value={received} max={size || 1} />}
    {feedback && <small role={feedback.error ? 'alert' : 'status'} className={feedback.error ? 'error' : 'muted'}>{feedback.text}</small>}
    {menu.target && <ContextMenu key={menu.target.version} anchor={menu.target.anchor} label={image ? '이미지 메뉴' : '파일 메뉴'}
      close={menu.close}>
      {(dismiss) => <MenuItem disabled={fileActionDisabled} onClick={() => { dismiss(true); void fileAction() }}>
        <ActionIcon size={15} />{image && !downloaded ? '이미지 저장' : fileActionLabel}
      </MenuItem>}
    </ContextMenu>}
  </li>
}

export const MessageAttachments = memo(function MessageAttachments({ message, files = message.attachments, visual = false }: {
  message: Message; files?: MessageAttachment[]; visual?: boolean
}) {
  if (!files?.length) return null
  return <ul className="attachment-list" aria-label="메시지 첨부파일">
    {files.map((file) => <AttachmentCard key={file.attachmentId} roomId={message.roomId} messageId={message.id} file={file} visual={visual} />)}
  </ul>
})
