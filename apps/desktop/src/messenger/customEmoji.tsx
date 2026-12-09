import { invoke } from '@tauri-apps/api/core'
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

export type CustomEmoji = { name: string; mediaType: 'image/png' | 'image/gif' | 'image/webp' }
export type CustomContentKind = 'emoji' | 'gif'
export const customEmojiName = /^[a-z0-9][a-z0-9_-]{1,23}$/
export const customEmojiToken = (name: string) => ':ctalk/' + name + ':'
export const customEmojiReaction = 'custom:'
export const customEmojiLimit = 256 * 1024
export const customGifLimit = 4 * 1024 * 1024

const Catalog = createContext<{
  accountId?: string
  catalog: ReadonlyMap<string, CustomEmoji>
  gifCatalog: ReadonlyMap<string, CustomEmoji>
  gifsAvailable: boolean
  available: boolean
  online: boolean
  refresh: () => void
  add: (item: CustomEmoji, kind?: CustomContentKind) => void
  cachedImage: (name: string, kind?: CustomContentKind) => string | undefined
  image: (item: CustomEmoji, kind?: CustomContentKind) => Promise<string>
} | null>(null)

export const useCustomEmoji = () => useContext(Catalog)

export function CustomEmojiProvider({ accountId, online, enabled, children }: { accountId?: string; online: boolean; enabled: boolean; children: ReactNode }) {
  const [catalog, setCatalog] = useState(() => new Map<string, CustomEmoji>())
  const [gifCatalog, setGifCatalog] = useState(() => new Map<string, CustomEmoji>())
  const [gifsAvailable, setGifsAvailable] = useState(false)
  const [available, setAvailable] = useState(false)
  const images = useRef(new Map<string, string | Promise<string>>())
  const lastChecked = useRef(0)
  const timer = useRef<number | undefined>(undefined)
  const pending = useRef(false)
  const refreshQueued = useRef(false)
  const session = useRef(0)

  useEffect(() => () => {
    session.current += 1
    for (const url of images.current.values()) void Promise.resolve(url).then((src) => URL.revokeObjectURL(src), () => {})
    images.current.clear()
  }, [])

  const refresh = useCallback(function refreshCatalog() {
    if (!enabled || !online || timer.current !== undefined) return
    if (pending.current) {
      refreshQueued.current = true
      return
    }
    const observed = session.current
    timer.current = window.setTimeout(() => {
      timer.current = undefined
      pending.current = true
      lastChecked.current = performance.now()
      const read = (kind: CustomContentKind, setSupported: typeof setAvailable, update: typeof setCatalog) =>
        invoke<CustomEmoji[]>('custom_emoji', { kind }).then((items) => {
          if (session.current !== observed) return
          setSupported(true)
          // Preserve a registration that raced the listing response.
          update((previous) => items.every((item) => previous.has(item.name))
            ? previous : new Map([...previous, ...items.map((item) => [item.name, item] as const)]))
        })
      void Promise.allSettled([
        read('emoji', setAvailable, setCatalog), read('gif', setGifsAvailable, setGifCatalog),
      ]).finally(() => {
        pending.current = false
        if (refreshQueued.current && session.current === observed) {
          refreshQueued.current = false
          refreshCatalog()
        }
      })
    }, lastChecked.current ? Math.max(0, 1000 - (performance.now() - lastChecked.current)) : 0)
  }, [enabled, online])

  useEffect(() => {
    refresh()
    return () => {
      window.clearTimeout(timer.current)
      timer.current = undefined
      refreshQueued.current = false
    }
  }, [refresh])

  const image = useCallback((item: CustomEmoji, kind: CustomContentKind = 'emoji') => {
    const key = kind + ':' + item.name
    const current = images.current
    const cached = current.get(key)
    if (cached) return Promise.resolve(cached)
    const request = invoke<ArrayBuffer>('emoji_image', { name: item.name, kind }).then((bytes) => {
      const src = URL.createObjectURL(new Blob([bytes], { type: item.mediaType }))
      if (current.get(key) === request) current.set(key, src)
      return src
    })
    current.set(key, request)
    void request.catch(() => { if (current.get(key) === request) current.delete(key) })
    return request
  }, [])
  const cachedImage = useCallback((name: string, kind: CustomContentKind = 'emoji') => {
    const entry = images.current.get(kind + ':' + name)
    return typeof entry === 'string' ? entry : undefined
  }, [])
  const add = useCallback((item: CustomEmoji, kind: CustomContentKind = 'emoji') =>
    (kind === 'gif' ? setGifCatalog : setCatalog)((current) => new Map(current).set(item.name, item)), [])
  const value = useMemo(() => ({ accountId, catalog, gifCatalog, gifsAvailable, available, online, refresh, image, cachedImage, add }),
    [accountId, catalog, gifCatalog, gifsAvailable, available, online, refresh, image, cachedImage, add])

  return <Catalog.Provider value={value}>{children}</Catalog.Provider>
}

export function CustomEmojiGlyph({ name, fallback = customEmojiToken(name) }: { name: string; fallback?: ReactNode }) {
  const context = useCustomEmoji()
  const item = context?.catalog.get(name)
  const refresh = context?.refresh
  useEffect(() => { if (!item) refresh?.() }, [item, name, refresh])
  return item ? <CatalogImage key={name} item={item} kind="emoji" /> : fallback
}

export function CatalogImage({ item, kind }: { item: CustomEmoji; kind: CustomContentKind }) {
  const context = useCustomEmoji()
  const image = context?.image
  const online = context?.online
  const node = useRef<HTMLSpanElement>(null)
  const [visible, setVisible] = useState(kind === 'emoji')
  const [loaded, setLoaded] = useState('')
  const src = context?.cachedImage(item.name, kind) ?? loaded
  const [failed, setFailed] = useState(false)
  const refreshAfterReconnect = context?.online

  useEffect(() => { setFailed(false) }, [refreshAfterReconnect])
  useEffect(() => {
    if (!node.current || !image || (kind === 'emoji' && (src || !online))) return
    let active = true
    const observer = new IntersectionObserver(([entry]) => {
      if (kind === 'gif') setVisible(entry.isIntersecting)
      if (!entry.isIntersecting || !online || src) return
      if (kind === 'emoji') observer.disconnect()
      void image(item, kind).then((url) => { if (active) setLoaded(url) }, () => {})
    })
    observer.observe(node.current)
    return () => { active = false; observer.disconnect() }
  }, [item, image, kind, online, src])

  return <span className={kind === 'emoji' ? 'custom-emoji-glyph' : 'catalog-gif-preview'}
    title={item.name} ref={node}>
    {visible && src && !failed ? <img src={src} alt={kind === 'emoji' ? customEmojiToken(item.name) : item.name}
      draggable={false} onError={() => setFailed(true)} /> : <span aria-hidden="true">◇</span>}
  </span>
}
