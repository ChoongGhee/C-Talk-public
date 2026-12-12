import type { DirectoryMember } from './MemberDirectory'

export const historyFormats = {
  dooray_md: 'Dooray Markdown',
  dooray_html: 'Dooray HTML',
  hiworks_txt: 'Hiworks TXT',
  ctalk: 'C:Talk JSON',
}
export type HistoryFormat = keyof typeof historyFormats
export type HistoryAuthor = { key: string; name: string; userId?: string; source?: HistoryFormat }
export type HistoryMessage = {
  authorKey: string; createdAt: string; text: string; system?: boolean
  messageId?: string; messageSeq?: string; replyToMessageId?: string
  reactions?: { reactionId: string; authorKeys: string[] }[]
  attachments?: { attachmentId: string; name: string; mediaType: string; sizeBytes: string }[]
}
export type HistoryDocument = {
  schemaVersion: 1; format: HistoryFormat; roomName: string; roomId?: string
  authors: HistoryAuthor[]; messages: HistoryMessage[]
}
export type HistoryTarget = { kind: 'existing'; roomId: string } | { kind: 'archive'; name: string }
export type HistoryKey = { target: HistoryTarget; fileSha256: string }
export type HistoryResult = { roomId: string; importedCount: number; duplicate: boolean }
export type HistoryPreview = {
  document: HistoryDocument; skipped: number; attachments: number; fileSha256: string
  hints: Map<string, string>
}

const unknownAuthor = '작성자 미확인'
const nameKey = (name: string) => name.trim().normalize('NFC')

export function suggestHistoryAuthors(preview: HistoryPreview, members: readonly DirectoryMember[]) {
  const byId = new Set<string>()
  const byEmail = new Map<string, string | null>()
  const byName = new Map<string, string | null>()
  for (const { userId, displayName, profile } of members) {
    byId.add(userId)
    const email = profile.email?.toLowerCase()
    if (email) byEmail.set(email, byEmail.has(email) ? null : userId)
    const name = nameKey(displayName)
    byName.set(name, byName.has(name) ? null : userId)
  }
  const counts = new Map<string, number>()
  for (const author of preview.document.authors) {
    const name = nameKey(author.name)
    counts.set(name, (counts.get(name) ?? 0) + 1)
  }
  const result = new Map<string, string>()
  for (const author of preview.document.authors) {
    const email = preview.hints.get(author.key)
    const name = nameKey(author.name)
    const id = author.userId && byId.has(author.userId) ? author.userId
      : email && byEmail.has(email) ? byEmail.get(email)
      : name && name !== unknownAuthor && counts.get(name) === 1 ? byName.get(name) : null
    if (id) result.set(author.key, id)
  }
  return result
}

export const historyFileLimit = 16 * 1024 * 1024
const messageLimit = 20_000
const mdHeader = /^###[ \t]+(\d{4}-\d{2}-\d{2}) (\d{2}:\d{2}:\d{2})[ \t]*\|[ \t]*seq=\d+[ \t]*\|[ \t]*([\w-]+)[^\n]*\n(?:- id:[^\n]*\n)?- sender:[ \t]*([^\n]+)\n/gm
const txtHeader = /^\[(\d{4}-\d{2}-\d{2})[ \t]+(오전|오후)[ \t]+(\d{1,2}:\d{2})\][ \t]*([^\n]+)\n/gm
const htmlStart = /^[ \t]*(?:<!doctype\s+html\b|<html\b)/im

export async function openHistoryFile(file: File) {
  if (!file.size || file.size > historyFileLimit) throw new Error('16 MiB 이하의 이력 파일을 선택하세요.')
  const bytes = new Uint8Array(await file.arrayBuffer())
  const digest = await crypto.subtle.digest('SHA-256', bytes)
  const fileSha256 = [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, '0')).join('')
  let body: string
  if (bytes[0] === 0xff && bytes[1] === 0xfe) body = new TextDecoder('utf-16le').decode(bytes)
  else if (bytes[0] === 0xfe && bytes[1] === 0xff) body = new TextDecoder('utf-16be').decode(bytes)
  else {
    try { body = new TextDecoder('utf-8', { fatal: true }).decode(bytes) }
    catch { body = new TextDecoder('euc-kr', { fatal: true }).decode(bytes) }
  }
  return { name: file.name, body: body.replace(/\r\n?/g, '\n'), fileSha256 }
}
type Source = Awaited<ReturnType<typeof openHistoryFile>>

function sections(body: string) {
  const start = body.search(htmlStart)
  const end = start < 0 ? -1 : body.slice(start).search(/<\/html\s*>/i)
  const suffix = end < 0 ? -1 : body.indexOf('>', start + end) + 1
  return {
    md: start < 0 ? body : body.slice(0, start),
    html: start < 0 ? body : body.slice(start, suffix < 0 ? undefined : suffix),
    txt: suffix < 0 ? body : body.slice(suffix),
  }
}

export function detectHistory({ body }: Source): HistoryFormat[] {
  if (/^\s*\{/.test(body)) return ['ctalk']
  const source = sections(body)
  const available: HistoryFormat[] = []
  if (!source.md.matchAll(mdHeader).next().done) available.push('dooray_md')
  if (/\bdata-logid\s*=/.test(source.html)) available.push('dooray_html')
  if (!source.txt.matchAll(txtHeader).next().done) available.push('hiworks_txt')
  return available
}

function dateTime(date: string, time: string, period?: string) {
  const [hour, minute, second = 0] = time.split(':').map(Number)
  if (minute > 59 || second > 59 || (period ? hour < 1 || hour > 12 : hour > 23)) return null
  const hh = period ? hour % 12 + (period === '오후' ? 12 : 0) : hour
  const dateOnly = new Date(date)
  if (!Number.isFinite(+dateOnly) || dateOnly.toISOString().slice(0, 10) !== date) return null
  const clock = [hh, minute, second].map((value) => String(value).padStart(2, '0')).join(':')
  return new Date(date + 'T' + clock + '+09:00').toISOString()
}

function stripSeparator(text: string) {
  return stripBlankEdges(text.replace(/\n(?:[ \t]*\n)*[ \t]*---[ \t\n]*$/, ''))
}

function stripBlankEdges(text: string) {
  return text.replace(/^(?:[ \t]*\n)+|(?:\n[ \t]*)+$/g, '')
}

type Add = (name: string, createdAt: string | null, body: string, system?: boolean, hint?: string) => void

function markdown(source: string, add: Add) {
  const entries = Array.from(source.matchAll(mdHeader))
  const end = source.search(/^\s*(?:1[-.]2\s+|2[.)]\s*하이웍스)/m)
  let attachments = 0
  for (const [i, entry] of entries.entries()) {
    const [, day, time, kind, sender] = entry
    const limit = entries[i + 1]?.index ?? (end > entry.index ? end : source.length)
    let text = stripSeparator(source.slice(entry.index + entry[0].length, limit))
    const email = sender.match(/\(([^()\s]+@[^()\s]+)\)\s*$/)?.[1]
    const name = sender.split(' / ')[0].replace(/\s*\([^()\s]+@[^()\s]+\)\s*$/, '').trim()
    if (kind === 'type1') {
      try {
        const label: Record<string, string> = {
          createChannel: '대화방이 생성됐습니다.', changeChannelTitle: '대화방 이름이 변경됐습니다.',
          joinMember: '참여자가 입장했습니다.', leaveMember: '참여자가 퇴장했습니다.',
        }
        const event = JSON.parse(text)
        text = Object.hasOwn(label, event.type) ? label[event.type] : ''
      } catch { /* A readable system line can be kept as text. */ }
    }
    if (/^type\d+$/.test(kind) && kind !== 'type1' && /^(?:\{|\[)/.test(text.trimStart())) {
      try {
        const payload = JSON.parse(text)
        text = typeof payload?.text === 'string' ? payload.text : ''
      } catch { /* Keep readable text when the body is not a JSON record. */ }
    }
    if (/\battach(?:ment|file)\b|첨부파일|\]\([^)]*\/files\//i.test(text)) attachments += 1
    add(name, dateTime(day, time), text, kind === 'type1' || kind === 'system', email)
  }
  return attachments
}

function plainHtml(node: Element | null) {
  if (!node) return ''
  const pieces: string[] = []
  function collect(child: Node) {
    if (child.nodeType === Node.TEXT_NODE) { pieces.push(child.textContent ?? ''); return }
    if (!(child instanceof Element)) return
    if (child.tagName === 'BR') { pieces.push('\n'); return }
    child.childNodes.forEach(collect)
    if (['DIV', 'P', 'PRE', 'LI'].includes(child.tagName)) pieces.push('\n')
  }
  node.childNodes.forEach(collect)
  return stripBlankEdges(pieces.join(''))
}

function doorayHtml(source: string, add: Add) {
  const template = document.createElement('template')
  template.innerHTML = source
  const root = template.content
  root.querySelectorAll('script,style,link,iframe,object,embed,template,noscript').forEach((node) => node.remove())
  let day = '', author = '', group = 0, attachments = 0
  const messages = Array.from(root.querySelectorAll('.RMJ3J,[data-logid]')).flatMap((row) => {
    if (!row.hasAttribute('data-logid')) {
      day = row.textContent?.match(/\d{4}\.\d{1,2}\.\d{1,2}/)?.[0].split('.').map((segment) => segment.padStart(2, '0')).join('-') ?? ''
      author = ''
      group += 1
      return []
    }
    const name = row.querySelector('.E2pwH')?.textContent?.trim()
    if (name && name !== author) { author = name; group += 1 }
    const stamp = row.querySelector('.k2R2n')?.textContent?.match(/(오전|오후)\s+(\d{1,2}:\d{2})/)
    const at = stamp && day ? dateTime(day, stamp[2], stamp[1]) : null
    if (row.querySelector('a[download], a[href*="/files/"]') || /첨부파일/.test(row.textContent ?? '')) attachments += 1
    return [{ group, author, at, text: plainHtml(row.querySelector('.jtTxOY')) }]
  })
  let next: string | null = null
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const row = messages[i]
    if (row.group !== messages[i + 1]?.group) next = null
    if (row.at) next = row.at
    else row.at = next
  }
  let prior: string | null = null
  for (const [i, row] of messages.entries()) {
    if (row.group !== messages[i - 1]?.group) prior = null
    prior = row.at ?? prior
    add(row.author, prior, row.text)
  }
  const title = root.querySelector('title')?.textContent?.trim()
  return { attachments, title }
}

function hiworks(source: string, add: Add) {
  const entries = Array.from(source.matchAll(txtHeader))
  let attachments = 0
  for (const [i, entry] of entries.entries()) {
    const [, day, period, time, name] = entry
    const start = entry.index + entry[0].length
    const text = stripBlankEdges(source.slice(start, entries[i + 1]?.index))
    if (/첨부파일|\[파일\]/.test(text)) attachments += 1
    add(name, dateTime(day, time, period), text)
  }
  return attachments
}

function ctalkDocument(text: string): HistoryDocument {
  const value = JSON.parse(text) as HistoryDocument | null
  if (value?.schemaVersion !== 1 || value.format !== 'ctalk' || typeof value.roomName !== 'string'
    || !Array.isArray(value.authors) || !Array.isArray(value.messages)
    || !value.authors.every((entry) => typeof entry?.key === 'string' && typeof entry.name === 'string')
    || !value.messages.every((entry) => typeof entry?.authorKey === 'string' && typeof entry.text === 'string'
      && typeof entry.createdAt === 'string' && Number.isFinite(Date.parse(entry.createdAt)))) {
    throw new Error('지원하는 C:Talk JSON 파일인지 확인하세요.')
  }
  return value
}

export function parseHistory(source: Source, format: HistoryFormat): HistoryPreview {
  const hints = new Map<string, string>()
  let skipped = 0
  let attachments = 0
  const archive: HistoryDocument = {
    schemaVersion: 1, format, roomName: source.name.replace(/\.[^.]+$/, ''), authors: [], messages: [],
  }
  const byIdentity = new Map<string, string>()
  const add: Add = (name, createdAt, text, system, hint) => {
    if (!createdAt || !text.trim()) { skipped += 1; return }
    name = name.trim() || unknownAuthor
    const identity = hint?.toLowerCase() || name
    let authorKey = byIdentity.get(identity)
    if (!authorKey) {
      authorKey = 'a' + (archive.authors.length + 1)
      byIdentity.set(identity, authorKey)
      archive.authors.push({ key: authorKey, name })
      if (hint) hints.set(authorKey, hint.toLowerCase())
    }
    archive.messages.push({ authorKey, createdAt, text, system })
  }
  const parts = sections(source.body)
  let document = archive
  if (format === 'dooray_md') {
    archive.roomName = parts.md.match(/^#\s+(Dooray Channel[^\n]*)/m)?.[1].trim() || archive.roomName
    attachments = markdown(parts.md, add)
  } else if (format === 'dooray_html') {
    const parsed = doorayHtml(parts.html, add)
    archive.roomName = parsed.title || archive.roomName
    attachments = parsed.attachments
  } else if (format === 'hiworks_txt') {
    attachments = hiworks(parts.txt, add)
  } else {
    document = ctalkDocument(source.body)
    attachments = document.messages.reduce((count, entry) => count + (entry.attachments?.length ?? 0), 0)
  }
  if (!document.messages.length) throw new Error('가져올 수 있는 대화 기록이 없습니다.')
  if (document.messages.length > messageLimit || document.authors.length > messageLimit)
    throw new Error('한 번에 메시지 20,000건까지 가져올 수 있습니다.')
  return { document, skipped, attachments, fileSha256: source.fileSha256, hints }
}
