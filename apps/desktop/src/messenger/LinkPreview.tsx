import { invoke } from '@tauri-apps/api/core'
import { ExternalLink } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { firstMessageLink } from './MessageText'

type Preview = { title: string; description: string; image?: string }
type PreviewPage = { html: string; url: string }

const previews = new Map<string, { expires: number; value: Promise<Preview | undefined> }>()
const ttl = 15 * 60 * 1000

function clean(text: string | null | undefined, limit: number) {
  return (text ?? '').replace(/\s+/gu, ' ').trim().slice(0, limit)
}

async function load(url: string): Promise<Preview | undefined> {
  const page = await invoke<PreviewPage | null>('link_preview_page', { url })
  if (!page) return
  const template = document.createElement('template')
  // Template content stays inert. Only bounded text and a separately validated image are rendered.
  template.innerHTML = page.html
  const meta = (key: string) => template.content.querySelector(
    'meta[property="' + key + '"],meta[name="' + key + '"]',
  )?.getAttribute('content')
  const title = clean(meta('og:title') || meta('twitter:title') || template.content.querySelector('title')?.textContent, 160)
  const description = clean(meta('og:description') || meta('twitter:description') || meta('description'), 240)
  const thumbnail = meta('og:image:secure_url') || meta('og:image') || meta('twitter:image')
  let image: string | undefined
  if (thumbnail) {
    try {
      image = (await invoke<string | null>('link_preview_image', { url: new URL(thumbnail, page.url).href })) ?? undefined
    } catch { /* The title and link remain usable without the image. */ }
  }
  if (!title && !image && !description) return
  return { title: title || clean(meta('og:site_name'), 160) || new URL(page.url).hostname, description, image }
}

function get(url: string) {
  const now = Date.now()
  const cached = previews.get(url)
  if (cached && cached.expires > now) return cached.value
  previews.delete(url)
  if (previews.size >= 48) previews.delete(previews.keys().next().value!)
  const value = load(url).catch(() => undefined)
  previews.set(url, { value, expires: now + ttl })
  return value
}

export function LinkPreview({ text }: { text: string }) {
  const url = firstMessageLink(text)
  return url ? <PreviewCard key={url} url={url} /> : null
}

function PreviewCard({ url }: { url: string }) {
  const anchor = useRef<HTMLSpanElement>(null)
  const [preview, setPreview] = useState<Preview>()
  const [error, setError] = useState(false)
  useEffect(() => {
    const target = anchor.current
    if (!target) return
    let active = true
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return
      observer.disconnect()
      const normalized = new URL(url)
      normalized.hash = ''
      void get(normalized.href).then((found) => { if (active) setPreview(found) })
    })
    observer.observe(target)
    return () => { active = false; observer.disconnect() }
  }, [url])
  return <>
    <span className="link-preview-anchor" aria-hidden="true" ref={anchor} />
    {preview && <button className="link-preview-card" type="button" onClick={() => {
      setError(false)
      void invoke('open_message_link', { url }).catch(() => setError(true))
    }}>
      {preview.image && <img className="link-preview-image" src={preview.image} alt="" />}
      <span>
        <small>{new URL(url).hostname} <ExternalLink size={11} aria-hidden="true" /></small>
        <b>{preview.title}</b>
        {preview.description && <span>{preview.description}</span>}
      </span>
    </button>}
    {error && <small className="error" role="alert">기본 브라우저에서 링크를 열 수 없습니다.</small>}
  </>
}
