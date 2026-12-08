import { useState, type MouseEvent, type ReactNode } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { everyoneMentionId, type Message } from './bridge'
import { searchMatches } from './searchMatches'
import { CustomEmojiGlyph, customEmojiName, customEmojiToken } from './customEmoji'

const opening = new Map([[')', '('], [']', '['], ['}', '{']])
const httpLink = String.raw`\bhttps?:\/\/[^\s<>"'“”‘’]+`

function linkEnd(candidate: string) {
  let end = candidate.length
  const counts = new Map<string, number>()
  for (const char of candidate) counts.set(char, (counts.get(char) ?? 0) + 1)
  while (end > 0) {
    const char = candidate[end - 1]
    const start = opening.get(char)
    if (start && counts.get(char)! > (counts.get(start) ?? 0)) {
      counts.set(char, counts.get(char)! - 1)
    } else if (!/[.,!?;:…。、！？；：，]/u.test(char)) {
      break
    }
    end -= 1
  }
  return end
}

export function firstMessageLink(text: string) {
  for (const match of text.matchAll(new RegExp(httpLink, 'giu'))) {
    try { return new URL(match[0].slice(0, linkEnd(match[0]))).href }
    catch { /* Continue to the next well-formed link. */ }
  }
}

function searchRenderer(text: string, query?: string) {
  const ranges = query ? searchMatches(text, query) : []
  let match = 0
  // The body, links and mentions render their slices in text order.
  return (start: number, end: number): ReactNode => {
    if (start === end || !ranges[match] || ranges[match].start >= end) return text.slice(start, end)
    const parts: ReactNode[] = []
    let offset = start
    while (ranges[match] && ranges[match].start < end) {
      const from = Math.max(start, ranges[match].start)
      const through = Math.min(end, ranges[match].end)
      parts.push(text.slice(offset, from), <mark className="search-match" key={from}>{text.slice(from, through)}</mark>)
      offset = through
      if (ranges[match].end > end) break
      match += 1
    }
    parts.push(text.slice(offset, end))
    return parts
  }
}

export function SearchMarkedText({ text, searchTerm }: { text: string; searchTerm?: string }) {
  return searchRenderer(text, searchTerm)(0, text.length)
}

function links(text: string, base: number, render: ReturnType<typeof searchRenderer>,
  open: (event: MouseEvent<HTMLAnchorElement>, url: string) => void) {
  const parts = []
  let offset = 0
  for (const match of text.matchAll(new RegExp('(' + httpLink + String.raw`)|:ctalk\/([a-z0-9][a-z0-9_-]{1,23}):`, 'giu'))) {
    const start = match.index
    if (match[2] && customEmojiName.test(match[2]) && match[0] === customEmojiToken(match[2])) {
      const end = start + match[0].length
      parts.push(render(base + offset, base + start))
      const fallback = render(base + start, base + end)
      const glyph = <CustomEmojiGlyph key={match[0] + start} name={match[2]} fallback={fallback} />
      parts.push(typeof fallback === 'string' ? glyph : <mark key={start} className="search-match">{glyph}</mark>)
      offset = end
      continue
    }
    const label = match[0].slice(0, linkEnd(match[0]))
    let url: URL
    try { url = new URL(label) }
    catch { continue }
    parts.push(render(base + offset, base + start), (
      <a key={start} href={url.href} onClick={(event) => open(event, url.href)}
        onAuxClick={(event) => { if (event.button === 1) open(event, url.href) }}>
        {render(base + start, base + start + label.length)}
      </a>
    ))
    offset = start + label.length
  }
  return [...parts, render(base + offset, base + text.length)]
}

export function MessageText({ message, userId, searchTerm }: { message: Message; userId?: string; searchTerm?: string }) {
  const [error, setError] = useState(false)
  function open(event: MouseEvent<HTMLAnchorElement>, url: string) {
    event.preventDefault()
    setError(false)
    void invoke('open_message_link', { url }).catch(() => setError(true))
  }
  const chars = message.mentions.length ? Array.from(message.text) : null
  const render = searchRenderer(message.text, searchTerm)
  let offset = 0
  let base = 0
  return <>
    <span className="message-text">
      {chars && message.mentions.map((mention) => {
        const prefix = chars.slice(offset, mention.start).join('')
        const before = links(prefix, base, render, open)
        const start = base + prefix.length
        base = start + chars.slice(mention.start, mention.end).join('').length
        const mine = mention.userId === userId || (mention.userId === everyoneMentionId && message.senderId !== userId)
        offset = mention.end
        return <span key={mention.start}>
          {before}
          <mark className={mine ? 'mentioned-me' : undefined}
            title={mine ? '나를 멘션했습니다' : undefined}>{render(start, base)}</mark>
        </span>
      })}
      {links(message.text.slice(base), base, render, open)}
    </span>
    {error && <small className="error message-link-error" role="alert">기본 브라우저에서 링크를 열 수 없습니다.</small>}
  </>
}
