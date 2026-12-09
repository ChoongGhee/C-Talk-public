import { invoke } from '@tauri-apps/api/core'
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

export type CustomEmoji = { name: string; mediaType: 'image/png' | 'image/gif' | 'image/webp' }
export type CustomContentKind = 'emoji' | 'gif'
export const customEmojiName = /^[a-z0-9][a-z0-9_-]{1,23}$/
export const customEmojiToken = (name: string) => ':ctalk/' + name + ':'
export const customEmojiReaction = 'custom:'
export const customEmojiLimit = 256 * 1024

const Catalog = createContext<{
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

export function CustomEmojiProvider({ online, enabled, children }: { online: boolean; enabled: boolean; children: ReactNode }) {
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
  const value = useMemo(() => ({ catalog, gifCatalog, gifsAvailable, available, online, refresh, image, cachedImage, add }),
    [catalog, gifCatalog, gifsAvailable, available, online, refresh, image, cachedImage, add])

  return <Catalog.Provider value={value}>{children}</Catalog.Provider>
}

export function CustomEmojiGlyph({ name, fallback = customEmojiToken(name) }: { name: string; fallback?: ReactNode }) {
  const context = useCustomEmoji()
  const item = context?.catalog.get(name)
  const refresh = context?.refresh
  const image = context?.image
  const online = context?.online
  const node = useRef<HTMLSpanElement>(null)
  const [loaded, setLoaded] = useState('')
  const src = context?.cachedImage(name) ?? loaded
  const [failed, setFailed] = useState(false)

  useEffect(() => { if (!item) refresh?.() }, [item, name, refresh])
  useEffect(() => {
    if (src || !online || !item || !image || !node.current) return
    let active = true
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return
      observer.disconnect()
      void image(item).then((url) => { if (active) setLoaded(url) }, () => {})
    })
    observer.observe(node.current)
    return () => { active = false; observer.disconnect() }
  }, [item, image, online, src])

  if (!item) return fallback
  return <span className="custom-emoji-glyph" title={name} ref={node}>
    {src && !failed ? <img src={src} alt={customEmojiToken(name)} draggable={false}
      onError={() => setFailed(true)} /> : <span aria-label={name}>◇</span>}
  </span>
}
