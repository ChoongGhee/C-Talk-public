import { memo, useEffect, useRef, useState } from 'react'
import { Download, FileText, X } from 'lucide-react'
import { ContextMenu, MenuItem, useContextMenu } from '../ContextMenu'
import { IconButton } from '../ui'
import { errorMessage, type Message } from './bridge'
import {
  fileSize, isPreviewImage, loadAttachmentPreview, maxPreviewSize, saveAttachment,
  type DraftAttachment, type MessageAttachment,
} from './attachmentTransfer'
import { useChat } from './store'

function DraftPreview({ file, name }: { file: File; name: string }) {
  const [preview, setPreview] = useState('')
  useEffect(() => {
    if (!isPreviewImage(file.type) || file.size > maxPreviewSize) return
    const url = URL.createObjectURL(file)
    setPreview(url)
    return () => URL.revokeObjectURL(url)
  }, [file])
  return preview ? <img src={preview} alt={name} /> : <FileText aria-hidden="true" size={20} />
}

export function AttachmentDraftList({ files, sending, locked, remove }: {
  files: DraftAttachment[]; sending: boolean; locked: boolean; remove: (id: string) => void
}) {
  return <ul className="attachment-list" aria-label="첨부할 파일">
    {files.map((item) => <li key={item.id} className="attachment draft-attachment">
      <DraftPreview file={item.file} name={item.name} />
      <div className="attachment-info">
        <b title={item.name}>{item.name}</b>
        <small>{fileSize(item.file.size)}{item.uploaded && ' · 업로드 완료'}</small>
        {sending && !item.uploaded && <progress aria-label={item.name + ' 업로드 진행률'} value={item.progress} max={item.file.size || 1} />}
      </div>
      <IconButton label={item.name + ' 첨부 취소'} disabled={sending || locked} onClick={() => remove(item.id)}><X size={15} /></IconButton>
    </li>)}
  </ul>
}

function AttachmentCard({ roomId, messageId, file }: { roomId: string; messageId: string; file: MessageAttachment }) {
  const online = useChat((state) => state.online)
  const size = Number(file.sizeBytes)
  const canPreview = size <= maxPreviewSize && isPreviewImage(file.mediaType)
  const [preview, setPreview] = useState('')
  const [loadingPreview, setLoadingPreview] = useState(false)
  const [previewError, setPreviewError] = useState(false)
  const [attempt, setAttempt] = useState(0)
  const [downloading, setDownloading] = useState(false)
  const [received, setReceived] = useState(0)
  const [feedback, setFeedback] = useState<{ text: string; error?: boolean }>()
  const menu = useContextMenu<null>()
  const downloadButton = useRef<HTMLButtonElement>(null)
  const image = isPreviewImage(file.mediaType)
  const { attachmentId, mediaType } = file
  useEffect(() => {
    if (!online || !canPreview) return
    let active = true
    let url = ''
    setLoadingPreview(true)
    setPreview('')
    setPreviewError(false)
    void loadAttachmentPreview({ roomId, messageId, attachmentId }).then((bytes) => {
      if (!active) return
      url = URL.createObjectURL(new Blob([bytes], { type: mediaType }))
      setPreview(url)
    }).catch(() => { if (active) setPreviewError(true) })
      .finally(() => { if (active) setLoadingPreview(false) })
    return () => { active = false; if (url) URL.revokeObjectURL(url) }
  }, [roomId, messageId, attachmentId, mediaType, canPreview, online, attempt])

  async function download() {
    if (!online || downloading) return
    setDownloading(true)
    setFeedback(undefined)
    setReceived(0)
    try {
      const name = await saveAttachment({ roomId, messageId, attachmentId }, setReceived)
      setFeedback({ text: '다운로드 폴더에 저장했습니다. ' + name })
    } catch (cause) { setFeedback({ text: errorMessage(cause), error: true }) }
    finally { setDownloading(false) }
  }

  return <li className="attachment posted-attachment"
    onContextMenu={(event) => menu.open(event, null, downloadButton.current ?? event.currentTarget)}
    onKeyDown={(event) => menu.open(event, null, downloadButton.current ?? event.currentTarget)}>
    {canPreview && online && preview && !previewError && <img src={preview} alt={file.name} onError={() => setPreviewError(true)} />}
    <div className="attachment-file">
      <FileText aria-hidden="true" size={19} />
      <div className="attachment-info">
        <b title={file.name}>{file.name}</b>
        <small>{fileSize(size)}</small>
      </div>
      <IconButton ref={downloadButton} label={file.name + ' 다운로드'} disabled={!online || downloading}
        onClick={() => void download()}><Download size={16} /></IconButton>
    </div>
    {canPreview && online && loadingPreview && <small>이미지 불러오는 중…</small>}
    {canPreview && online && previewError && <button type="button" className="subtle" onClick={() => setAttempt(attempt + 1)}>미리보기 다시 시도</button>}
    {downloading && <progress aria-label={file.name + ' 다운로드 진행률'} value={received} max={size || 1} />}
    {feedback && <small role={feedback.error ? 'alert' : 'status'} className={feedback.error ? 'error' : 'muted'}>{feedback.text}</small>}
    {menu.target && <ContextMenu key={menu.target.version} anchor={menu.target.anchor} label={image ? '이미지 메뉴' : '파일 메뉴'}
      close={menu.close}>
      {(dismiss) => <MenuItem disabled={!online || downloading} onClick={() => { dismiss(true); void download() }}>
        <Download size={15} />{image ? '이미지 저장' : '다운로드'}
      </MenuItem>}
    </ContextMenu>}
  </li>
}

export const MessageAttachments = memo(function MessageAttachments({ message }: { message: Message }) {
  if (!message.attachments?.length) return null
  return <ul className="attachment-list" aria-label="메시지 첨부파일">
    {message.attachments.map((file) => <AttachmentCard key={file.attachmentId} roomId={message.roomId} messageId={message.id} file={file} />)}
  </ul>
})
