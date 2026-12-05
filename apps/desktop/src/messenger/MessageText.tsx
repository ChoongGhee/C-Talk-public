import { useState, type MouseEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import type { Message } from './bridge'

const opening = new Map([[')', '('], [']', '['], ['}', '{']])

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

function links(text: string, open: (event: MouseEvent<HTMLAnchorElement>, url: string) => void) {
  const parts = []
  let offset = 0
  for (const match of text.matchAll(/\bhttps?:\/\/[^\s<>"'“”‘’]+/giu)) {
    const label = match[0].slice(0, linkEnd(match[0]))
    let url: URL
    try { url = new URL(label) }
    catch { continue }
    const start = match.index
    parts.push(text.slice(offset, start), (
      <a key={start} href={url.href} onClick={(event) => open(event, url.href)}
        onAuxClick={(event) => { if (event.button === 1) open(event, url.href) }}>
        {label}
      </a>
    ))
    offset = start + label.length
  }
  return [...parts, text.slice(offset)]
}

export function MessageText({ message, userId }: { message: Message; userId?: string }) {
  const [error, setError] = useState(false)
  function open(event: MouseEvent<HTMLAnchorElement>, url: string) {
    event.preventDefault()
    setError(false)
    void invoke('open_message_link', { url }).catch(() => setError(true))
  }
  const chars = message.mentions.length ? Array.from(message.text) : null
  let offset = 0
  return <>
    <span className="message-text">
      {chars && message.mentions.map((mention) => {
        const prefix = chars.slice(offset, mention.start).join('')
        const mine = mention.userId === userId
        offset = mention.end
        return <span key={mention.start}>
          {links(prefix, open)}
          <mark className={mine ? 'mentioned-me' : undefined}
            title={mine ? '나를 멘션했습니다' : undefined}>{chars.slice(mention.start, mention.end).join('')}</mark>
        </span>
      })}
      {links(chars ? chars.slice(offset).join('') : message.text, open)}
    </span>
    {error && <small className="error message-link-error" role="alert">기본 브라우저에서 링크를 열 수 없습니다.</small>}
  </>
}
