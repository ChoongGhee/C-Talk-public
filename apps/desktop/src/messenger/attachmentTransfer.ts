import { Channel, convertFileSrc, invoke } from '@tauri-apps/api/core'
import { create } from 'zustand'

export const attachmentLimit = 10
export const maxAttachmentSize = 1024 ** 3 - 1
export const maxPreviewSize = 12 * 1024 ** 2
const chunkSize = 256 * 1024

export type MessageAttachment = { attachmentId: string; name: string; mediaType: string; sizeBytes: string }
export type DraftAttachment = { id: string; file: File; name: string; progress: number; pastedGif?: boolean; uploaded?: MessageAttachment }
export type PostedAttachment = { roomId: string; messageId: string; attachmentId: string }

export const isPreviewImage = (mediaType: string) => ['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(mediaType)

export function videoType(file: MessageAttachment) {
  const mime = file.mediaType
  if (mime === 'video/mp4' || mime === 'video/webm') return mime
  if (mime !== 'application/octet-stream') return undefined
  if (/\.mp4$/i.test(file.name)) return 'video/mp4'
  if (/\.webm$/i.test(file.name)) return 'video/webm'
}

const videoSupport = new Map<string, boolean>()
export function playableVideoType(file: MessageAttachment) {
  const mime = videoType(file)
  if (!mime) return undefined
  if (!videoSupport.has(mime)) videoSupport.set(mime, Boolean(document.createElement('video').canPlayType(mime)))
  return videoSupport.get(mime) ? mime : undefined
}

export function isVisualAttachment(file: MessageAttachment) {
  return (isPreviewImage(file.mediaType) && Number(file.sizeBytes) <= maxPreviewSize) || Boolean(playableVideoType(file))
}
export const isGif = (file: File) => file.type === 'image/gif'
  || ((!file.type || file.type === 'application/octet-stream') && /\.gif$/i.test(file.name))

export async function nativeClipboardGif() {
  const bytes = await invoke<ArrayBuffer>('clipboard_gif').catch(() => null)
  if (bytes?.byteLength) return new File([bytes], 'clipboard.gif', { type: 'image/gif' })
}

export function clipboardImages(data: DataTransfer): File[] {
  const files = Array.from(data.files)
  const gifParts = Array.from(data.items ?? [])
    .filter((item) => item.kind === 'file' && item.type === 'image/gif')
    .flatMap((item) => { const file = item.getAsFile(); return file ? [file] : [] })
  const gifFiles = files.filter(isGif)
  // WebView may supply a PNG representation beside the original clipboard GIF.
  if (gifFiles.length || gifParts.length) {
    const stills = files.filter((file) => !isGif(file) && file.type.startsWith('image/')
      && !(file.type === 'image/png' && /^(?:image|clipboard)\.png$/i.test(file.name)))
    return [...(gifFiles.length ? gifFiles : gifParts), ...stills]
  }
  return files.filter((file) => file.type.startsWith('image/'))
}

export function fileSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 ** 2) return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / 1024 ** 2).toFixed(1)} MiB`
}

export async function uploadAttachment(roomId: string, item: DraftAttachment, report: (sent: number) => void,
  isCurrent: () => boolean): Promise<MessageAttachment> {
  const transferId = crypto.randomUUID()
  const progress = new Channel<number>()
  const ready = new Promise<null>((resolve) => {
    progress.onmessage = (bytes) => { resolve(null); report(bytes) }
  })
  const completed = invoke<MessageAttachment>('upload_attachment', {
    input: { transferId, roomId, attachmentId: item.id, name: item.name, size: item.file.size }, progress,
  }).then((saved) => ({ saved }), (error: unknown) => ({ error }))
  const result = (value: Awaited<typeof completed>) => {
    if ('error' in value) throw value.error
    return value.saved
  }
  try {
    const initial = await Promise.race([ready, completed])
    if (initial) return result(initial)
    for (let start = 0; start < item.file.size; start += chunkSize) {
      if (!isCurrent()) throw { message: '첨부 전송이 중단되었습니다.' }
      const bytes = await item.file.slice(start, start + chunkSize).arrayBuffer()
      await invoke<void>('attachment_chunk', bytes, { headers: { 'x-ctalk-transfer-id': transferId } })
    }
    return result(await completed)
  } catch (cause) {
    await invoke('cancel_attachment_upload', { transferId }).catch(() => {})
    const settled = await completed
    if ('saved' in settled) return settled.saved
    throw 'message' in Object(settled.error) ? settled.error : cause
  } finally {
    progress.onmessage = () => {}
  }
}

export const discardAttachment = (roomId: string, attachmentId: string) =>
  invoke<void>('discard_attachment', { roomId, attachmentId })

export const loadAttachmentPreview = (reference: PostedAttachment) => invoke<ArrayBuffer>('preview_attachment', { reference })

export const hasDownloadedAttachment = (reference: PostedAttachment) =>
  invoke<boolean>('downloaded_attachment', { reference })

export const openDownloadedAttachment = (reference: PostedAttachment) =>
  invoke<boolean>('open_downloaded_attachment', { reference })

export const useAttachmentDownloads = create<Record<string, number | undefined>>(() => ({}))

export async function downloadWithProgress(key: string, reference: PostedAttachment) {
  if (useAttachmentDownloads.getState()[key] !== undefined) return
  useAttachmentDownloads.setState({ [key]: 0 })
  try { return await saveAttachment(reference, (received) => useAttachmentDownloads.setState({ [key]: received })) }
  finally {
    useAttachmentDownloads.setState((state) => {
      const next = { ...state }
      delete next[key]
      return next
    }, true)
  }
}

export async function saveAttachment(reference: PostedAttachment, report: (bytes: number) => void) {
  const progress = new Channel<number>(report)
  try { return await invoke<string>('download_attachment', { reference, progress }) }
  finally { progress.onmessage = () => {} }
}

export async function prepareAttachmentMedia(id: string, reference: PostedAttachment, report: (bytes: number) => void) {
  const progress = new Channel<number>(report)
  try {
    await invoke('prepare_attachment_media', { id, reference, progress })
    return convertFileSrc(id, 'ctalk-media')
  } finally { progress.onmessage = () => {} }
}

export const releaseAttachmentMedia = (id: string) => invoke<void>('release_attachment_media', { id })
