import { Channel, invoke } from '@tauri-apps/api/core'

export const attachmentLimit = 10
export const maxAttachmentSize = 1024 ** 3 - 1
export const maxPreviewSize = 12 * 1024 ** 2
const chunkSize = 256 * 1024

export type MessageAttachment = { attachmentId: string; name: string; mediaType: string; sizeBytes: string }
export type DraftAttachment = { id: string; file: File; name: string; progress: number; uploaded?: MessageAttachment }
export type PostedAttachment = { roomId: string; messageId: string; attachmentId: string }

export const isPreviewImage = (mediaType: string) => ['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(mediaType)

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

export async function saveAttachment(reference: PostedAttachment, report: (bytes: number) => void) {
  const progress = new Channel<number>(report)
  try { return await invoke<string>('download_attachment', { reference, progress }) }
  finally { progress.onmessage = () => {} }
}
