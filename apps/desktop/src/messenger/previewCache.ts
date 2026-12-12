import type { PostedAttachment } from './attachmentTransfer'

const byteLimit = 64 * 1024 ** 2
const entryLimit = 64
const parallelLimit = 4
const waiting = new Set<() => void>()
let active = 0

function fetchPreview(load: () => Promise<ArrayBuffer>, signal: AbortSignal) {
  return new Promise<ArrayBuffer>((resolve, reject) => {
    function cancel() {
      waiting.delete(start)
      reject(signal.reason)
    }
    function start() {
      waiting.delete(start)
      signal.removeEventListener('abort', cancel)
      active++
      const run = () => {
        signal.throwIfAborted()
        return load()
      }
      void Promise.resolve().then(run).then(resolve, reject).finally(() => {
        active--
        waiting.values().next().value?.()
      })
    }
    if (active < parallelLimit) start()
    else {
      waiting.add(start)
      signal.addEventListener('abort', cancel, { once: true })
    }
  })
}

export type Preview = {
  url: string
  dimensions?: { width: number; height: number }
}
type Entry = {
  ready: Promise<Preview>
  preview?: Preview
  controller: AbortController
  references: number
  bytes: number
  retired: boolean
}
const keyOf = ({ roomId, messageId, attachmentId }: PostedAttachment) =>
  JSON.stringify([roomId, messageId, attachmentId])

// An instance belongs to one account and room. Map order is least to most recently used.
export class PreviewCache {
  private entries = new Map<string, Entry>()
  private allocated = new Set<Entry>()
  private bytes = 0

  acquire(reference: PostedAttachment, request?: {
    size: number
    mimeType: string
    load: () => Promise<ArrayBuffer>
  }) {
    const key = keyOf(reference)
    let entry = this.entries.get(key)
    if (!entry && request) {
      const { size, mimeType, load } = request
      if (!Number.isSafeInteger(size) || size < 0 || size > byteLimit) return
      for (const [oldKey, old] of this.entries) {
        if (this.bytes + size <= byteLimit && this.allocated.size < entryLimit) break
        if (!old.references) this.retire(oldKey, old)
      }
      if (this.bytes + size > byteLimit || this.allocated.size >= entryLimit) return

      const controller = new AbortController()
      const ready = fetchPreview(load, controller.signal).then((bytes) => {
        controller.signal.throwIfAborted()
        if (bytes.byteLength !== size) throw new Error('Attachment preview size changed')
        const preview: Preview = { url: URL.createObjectURL(new Blob([bytes], { type: mimeType })) }
        created.preview = preview
        return preview
      }).catch((error: unknown) => {
        this.retire(key, created)
        throw error
      })
      const created: Entry = { ready, controller, references: 0, bytes: size, retired: false }
      entry = created
      this.allocated.add(entry)
      this.bytes += size
    }
    if (!entry) return
    this.entries.delete(key)
    this.entries.set(key, entry)
    return { preview: entry.preview, ready: entry.ready, release: this.retainEntry(entry) }
  }

  retain(reference: PostedAttachment, preview: Preview) {
    const entry = this.entries.get(keyOf(reference))
    if (entry?.preview === preview) return this.retainEntry(entry)
  }

  invalidate(reference: PostedAttachment, preview: Preview) {
    const key = keyOf(reference)
    const entry = this.entries.get(key)
    if (entry?.preview === preview) this.retire(key, entry)
  }

  clear() {
    for (const [key, entry] of this.entries) this.retire(key, entry)
  }

  private retainEntry(entry: Entry) {
    entry.references++
    let released = false
    return () => {
      if (released) return
      released = true
      entry.references--
      this.disposeUnused(entry)
    }
  }

  private retire(key: string, entry: Entry) {
    if (this.entries.get(key) === entry) this.entries.delete(key)
    entry.retired = true
    entry.controller.abort()
    this.disposeUnused(entry)
  }

  private disposeUnused(entry: Entry) {
    if (!entry.retired || entry.references || !this.allocated.delete(entry)) return
    this.bytes -= entry.bytes
    if (entry.preview) URL.revokeObjectURL(entry.preview.url)
  }
}
