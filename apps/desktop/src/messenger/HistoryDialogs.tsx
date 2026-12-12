import { invoke } from '@tauri-apps/api/core'
import { useEffect, useMemo, useRef, useState } from 'react'
import { Modal } from '../ui'
import { pickMessengerFile } from './filePicker'
import { errorMessage, type Room } from './bridge'
import type { DirectorySnapshot } from './MemberDirectory'
import {
  detectHistory, historyFileLimit, historyFormats, openHistoryFile, parseHistory, suggestHistoryAuthors,
  type HistoryDocument, type HistoryFormat, type HistoryKey, type HistoryPreview, type HistoryResult, type HistoryTarget,
} from './historyFiles'
import './history.css'

type Source = Awaited<ReturnType<typeof openHistoryFile>>
const formats = Object.entries(historyFormats) as [HistoryFormat, string][]
const pageSize = 25
const dateLabel = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'medium', timeStyle: 'short' })

function failure(cause: unknown) {
  return cause instanceof Error ? cause.message : errorMessage(cause)
}

export function HistoryImport({ rooms, directory, selfId, destinationRoomId, close, open }: {
  rooms: Room[]; directory: DirectorySnapshot | null; selfId?: string; destinationRoomId?: string
  close: () => void; open: (id: string) => void
}) {
  const read = useRef(0)
  const [source, setSource] = useState<Source>()
  const [available, setAvailable] = useState<HistoryFormat[]>([])
  const [format, setFormat] = useState<HistoryFormat | ''>('')
  const [preview, setPreview] = useState<HistoryPreview>()
  const [targetRoom, setTargetRoom] = useState<string | null>(null)
  const [archiveName, setArchiveName] = useState('')
  const [mapping, setMapping] = useState<Record<string, string>>({})
  const [authorPage, setAuthorPage] = useState(0)
  const [pageBusy, setPageBusy] = useState(false)
  const [error, setError] = useState('')
  const [verified, setVerified] = useState<string>()
  const [result, setResult] = useState<HistoryResult>()
  const members = directory?.members
  useEffect(() => () => { read.current += 1 }, [])
  const initialMap = useMemo(() => preview && members ? suggestHistoryAuthors(preview, members) : undefined, [preview, members])
  const mappedUser = (key: string) => Object.hasOwn(mapping, key) ? mapping[key] : initialMap?.get(key)
  const target = useMemo<HistoryTarget | null>(() => {
    if (targetRoom === null) return null
    const name = archiveName.trim()
    if (targetRoom) return rooms.some(({ id, archived }) => id === targetRoom && !archived)
      ? { kind: 'existing', roomId: targetRoom } : null
    return name && Array.from(name).length <= 80 ? { kind: 'archive', name } : null
  }, [targetRoom, archiveName, rooms])
  const key = useMemo<HistoryKey | null>(() => preview && target ?
    { target, fileSha256: preview.fileSha256 } : null, [preview, target])
  const keyId = key && JSON.stringify(key)
  const [duplicate, setDuplicate] = useState<HistoryResult | null>()

  function prepare(file: Source, next: HistoryFormat) {
    setFormat(next)
    setAuthorPage(0)
    setMapping({})
    setError('')
    setVerified(undefined)
    setDuplicate(undefined)
    try {
      const parsed = parseHistory(file, next)
      setPreview(parsed)
      const candidateRoomId = destinationRoomId ?? parsed.document.roomId
      const matchingRoom = rooms.find((room) => !room.archived && room.id === candidateRoomId)
      setTargetRoom(matchingRoom?.id ?? null)
      setArchiveName(Array.from(parsed.document.roomName).slice(0, 80).join(''))
    } catch (cause) {
      setPreview(undefined)
      setError(failure(cause))
    }
  }

  async function choose() {
    const generation = ++read.current
    setPageBusy(true)
    setError('')
    try {
      const file = await pickMessengerFile('history')
      if (!file || read.current !== generation) return
      setSource(undefined)
      setAvailable([])
      setPreview(undefined)
      setFormat('')
      const input = await openHistoryFile(file)
      if (read.current !== generation) return
      const matches = detectHistory(input)
      setSource(input)
      setAvailable(matches)
      if (matches.length === 1) prepare(input, matches[0])
      if (!matches.length) setError('지원하는 대화 이력 형식을 찾지 못했습니다.')
    } catch (cause) {
      if (read.current === generation) setError(failure(cause))
    } finally { if (read.current === generation) setPageBusy(false) }
  }

  async function check() {
    if (!key || !keyId) return
    setPageBusy(true)
    setError('')
    try {
      setDuplicate(await invoke<HistoryResult | null>('native_history_check', { key }))
      setVerified(keyId)
    } catch (cause) { setError(failure(cause)) }
    finally { setPageBusy(false) }
  }

  async function save() {
    if (!key || !preview || verified !== keyId || duplicate) return
    setPageBusy(true)
    setError('')
    const document = {
      ...preview.document,
      authors: preview.document.authors.map(({ key, name, source }) =>
        ({ key, name, source, userId: mappedUser(key) || undefined })),
    }
    try {
      const request = { key, document, inviteUserIds: canInvite ? invitees.map((member) => member.userId) : [] }
      if (new Blob([JSON.stringify(request)]).size > historyFileLimit)
        throw new Error('변환된 대화 이력이 16 MiB를 초과합니다.')
      setResult(await invoke<HistoryResult>('native_history_import', { request }))
    } catch (cause) {
      setError(failure(cause))
      setVerified(undefined)
    } finally { setPageBusy(false) }
  }

  const authors = preview?.document.authors ?? []
  const destination = rooms.find((room) => room.id === targetRoom)
  const [roster, setRoster] = useState<{ id: string; entries: { userId: string; roomRole: string }[] }>()
  useEffect(() => {
    if (!targetRoom) return
    let active = true
    setRoster(undefined)
    invoke<NonNullable<typeof roster>['entries']>('native_members', { roomId: targetRoom })
      .then((entries) => { if (active) setRoster({ id: targetRoom, entries }) })
      .catch((cause) => { if (active) setError(failure(cause)) })
    return () => { active = false }
  }, [targetRoom])
  const current = roster?.id === targetRoom ? roster.entries : undefined
  const canInvite = targetRoom === '' || (destination?.kind === 'group'
    && current?.some((m) => m.userId === selfId && m.roomRole === 'owner') === true)
  const writers = useMemo(() => new Set(preview?.document.messages.filter((m) => !m.system)
    .map((m) => m.authorKey)), [preview])
  const mapped = new Set(authors.filter((author) => writers.has(author.key)).map(({ key }) => mappedUser(key)))
  const invitees = members?.filter((member) => mapped.has(member.userId) && member.userId !== selfId
    && !current?.some((m) => m.userId === member.userId)) ?? []
  const unmapped = authors.filter(({ key }) => !mappedUser(key)).length
  const checked = verified === keyId
  const receipt = result ?? (checked ? duplicate : null)
  const period = useMemo(() => {
    if (!preview) return null
    const timestamps = preview.document.messages.map(({ createdAt }) => Date.parse(createdAt))
    return dateLabel.formatRange(Math.min(...timestamps), Math.max(...timestamps))
  }, [preview])

  return <Modal title="대화 이력 가져오기" close={() => { if (!pageBusy) close() }}>
    <div className="history-form">
      {receipt ? <>
        <p role="status">{receipt.duplicate
          ? '이 방에 이미 가져온 파일입니다.'
          : receipt.importedCount === 0 ? '새로 추가할 메시지가 없습니다.'
            : `메시지 ${receipt.importedCount}건을 추가했습니다. 기존 이력과 겹치는 ${Math.max(0, (preview?.document.messages.length ?? receipt.importedCount) - receipt.importedCount)}건을 건너뛰었습니다.`}</p>
        <button type="button" className="primary" onClick={() => open(receipt.roomId)}>채팅방 열기</button>
      </> : <>
        <div className="history-actions">
          <button type="button" className="secondary" disabled={pageBusy} onClick={() => void choose()}>이력 파일 선택</button>
          {source && <span className="muted">{source.name}</span>}
        </div>
        {source && available.length > 0 && <label>파일 형식
          <select aria-label="파일 형식" value={format} disabled={pageBusy} onChange={(event) => {
            if (event.target.value) prepare(source, event.target.value as HistoryFormat)
          }}>
            <option value="" disabled>형식을 선택하세요</option>
            {formats.filter(([id]) => available.includes(id)).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
          </select>
        </label>}
        {available.length > 1 && !format && <p>여러 형식이 감지됐습니다. 가져올 형식을 선택하세요.</p>}
        {preview && <>
          <div className="history-summary" aria-label="이력 미리보기">
            <strong>{preview.document.roomName}</strong>
            <span>{period}</span>
            <span>메시지 {preview.document.messages.length}건 · 작성자 {authors.length}명 · 미매핑 {unmapped}명 · 제외 {preview.skipped}건</span>
            <span>{preview.attachments ? `첨부가 표시된 항목 ${preview.attachments}건 · 원본 파일은 가져오지 않습니다.` : '감지된 첨부 없음'}</span>
          </div>
          <details>
            <summary>발신자 매핑</summary>
            <p>본인 계정에 연결한 메시지는 오른쪽에, 미매핑 메시지는 원본 이름으로 표시됩니다. 동명이인은 계정을 직접 확인해 선택하세요.</p>
            {authors.slice(authorPage * pageSize, (authorPage + 1) * pageSize).map(({ key, name }) =>
              <label className="history-mapping" key={key}>
                <span>{name} <small>{key}</small></span>
                <select value={mappedUser(key) ?? ''}
                  aria-label={`발신자 ${name} ${key}`} disabled={pageBusy || !members?.length}
                  onChange={(event) => setMapping({ ...mapping, [key]: event.target.value })}>
                  <option value="">원본 이름 유지</option>
                  {members?.map((member) => <option key={member.userId} value={member.userId}>
                    {member.displayName}{member.userId === selfId ? ' (나)' : ''} · {member.profile.email ?? member.userId.slice(0, 8)}
                  </option>)}
                </select>
              </label>)}
            {authors.length > pageSize && <div className="history-actions">
              <button type="button" disabled={!authorPage} onClick={() => setAuthorPage(authorPage - 1)}>이전</button>
              <button type="button" disabled={(authorPage + 1) * pageSize >= authors.length}
                onClick={() => setAuthorPage(authorPage + 1)}>다음</button>
            </div>}
          </details>
          <label>대상 채팅방
            <select aria-label="대상 채팅방" value={targetRoom ?? 'unselected'} disabled={pageBusy} onChange={(event) => setTargetRoom(event.target.value)}>
              <option value="unselected" disabled>대상 채팅방을 선택하세요</option>
              <option value="">새 이관용 그룹 채팅방</option>
              {rooms.filter((room) => !room.archived).map((room) => <option key={room.id} value={room.id}>
                {rooms.some((other) => other.id !== room.id && !other.archived && other.name === room.name)
                  ? `${room.name} · ${room.memberCount}명 · ${room.id.slice(-8)}` : room.name}
              </option>)}
            </select>
          </label>
          <p className="muted">{preview.document.format === 'hiworks_txt'
            ? '하이웍스 이력을 합칠 대상 C:Talk 방을 확인하세요. 이어진 파일도 같은 방을 선택하세요.'
            : !destinationRoomId && preview.document.roomId && rooms.some((room) => !room.archived && room.id === preview.document.roomId)
            ? '원본과 같은 방 ID를 찾았습니다. 가져오기 전에 대상 채팅방을 확인하세요.'
            : '같은 대화의 이어진 파일이라면 이전에 가져온 채팅방을 선택하세요.'}</p>
          {targetRoom === '' && <label>새 채팅방 이름<input aria-label="새 채팅방 이름" value={archiveName}
            disabled={pageBusy} onChange={(event) => setArchiveName(event.target.value)} /></label>}
          {target && (!targetRoom || current) && invitees.length > 0 && <p role="status">
            {canInvite ? '가져오면 다음 사용자가 초대되어 기존 대화도 볼 수 있습니다. 제외하려면 발신자 매핑에서 원본 이름 유지를 선택하세요.'
              : '개인 대화 또는 초대 권한이 없는 방입니다. 다음 사용자는 작성자만 연결하고 초대하지 않습니다.'}
            {' '}{invitees.map((m) => m.displayName).join(', ')}
          </p>}
          {checked && duplicate === null && <p role="status">새로 추가할 메시지는 가져오기에서 확인합니다.</p>}
          <div className="history-actions">
            <button type="button" disabled={pageBusy || !key || checked} onClick={() => void check()}>중복 확인</button>
            <button type="button" className="primary" disabled={pageBusy || !key || !checked || !members || Boolean(targetRoom && !current)} onClick={() => void save()}>가져오기</button>
          </div>
        </>}
      </>}
      {pageBusy && <p role="status">이력을 처리하고 있습니다.</p>}
      {error && <p className="error" role="alert">{error}</p>}
    </div>
  </Modal>
}

type ExportFormat = 'json' | 'md' | 'html' | 'txt'
const escapeHtml = (text: string) => text.replace(/[&<>"']/g, (char) => ({
  '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
})[char]!)
const escapeMarkdown = (text: string) => text.replace(/[^\S\n]+/g, ' ').replace(/[\\`*_{}[\]()#+.!|<>]/g, '\\$&')

export function serializeHistory(history: HistoryDocument, format: ExportFormat) {
  if (format === 'json') return JSON.stringify(history, null, 2)
  const authors = new Map(history.authors.map((author) => [author.key, author]))
  const people = history.authors.map(({ key, name }) => `${name} (${key})`)
  const records = history.messages.map((entry) => {
    const label = entry.system ? ' · 시스템' : ''
    const additional = [
      entry.replyToMessageId ? `답장 원문: ${entry.replyToMessageId}` : '',
      ...entry.reactions?.map(({ reactionId, authorKeys }) =>
        `반응 ${reactionId}: ${authorKeys.map((key) => authors.get(key)?.name ?? key).join(', ')}`) ?? [],
      ...entry.attachments?.map(({ name, sizeBytes }) => `첨부: ${name} (${sizeBytes} bytes)`) ?? [],
    ].filter(Boolean)
    const author = authors.get(entry.authorKey)
    return {
      heading: `[${entry.createdAt}] ${author?.name ?? '작성자 미확인'}${label}${author?.source ? ' · ' + historyFormats[author.source] : ''}`,
      meta: [entry.messageSeq && `순번 ${entry.messageSeq}`, entry.messageId].filter(Boolean).join(' · '),
      content: [entry.text, ...additional].join('\n'),
    }
  })
  if (format === 'html') return [
    '<!doctype html><html lang="ko"><meta charset="utf-8">',
    `<title>${escapeHtml(history.roomName)}</title><h1>${escapeHtml(history.roomName)}</h1>`,
    `<p>참여자·작성자: ${escapeHtml(people.join(', '))}</p>`,
    ...records.map(({ heading, meta, content }) =>
      `<article><h2>${escapeHtml(heading)}</h2><small>${escapeHtml(meta)}</small><pre>${escapeHtml(content)}</pre></article>`),
    '</html>',
  ].join('\n')
  if (format === 'md') return [
    '# ' + escapeMarkdown(history.roomName), '참여자·작성자: ' + escapeMarkdown(people.join(', ')),
    ...records.map(({ heading, meta, content }) => [
      '## ' + escapeMarkdown(heading), escapeMarkdown(meta), content.split('\n').map((line) => '    ' + line).join('\n'),
    ].join('\n\n')),
  ].join('\n\n')
  return [history.roomName, '참여자·작성자: ' + people.join(', '),
    ...records.map(({ heading, meta, content }) => [heading, meta, content].join('\n'))].join('\n\n')
}

export function HistoryExport({ room, close }: { room: Room; close: () => void }) {
  const [format, setFormat] = useState<ExportFormat>('json')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  async function save() {
    setBusy(true)
    setError('')
    try {
      const history = await invoke<HistoryDocument>('native_history_export', { roomId: room.id })
      const types = { json: 'application/json', md: 'text/markdown', html: 'text/html', txt: 'text/plain' }
      const url = URL.createObjectURL(new Blob([serializeHistory(history, format)], { type: types[format] + ';charset=utf-8' }))
      const link = document.createElement('a')
      link.href = url
      link.download = (history.roomName.replace(/[\\/:*?"<>|\u0000-\u001f]/g, '_').slice(0, 60) || 'C-Talk') + '.' + format
      document.body.appendChild(link)
      link.click()
      link.remove()
      window.setTimeout(() => URL.revokeObjectURL(url), 60_000)
      close()
    } catch (cause) { setError(failure(cause)) }
    finally { setBusy(false) }
  }
  return <Modal title="대화 이력 내보내기" close={() => { if (!busy) close() }}>
    <div className="history-form">
      <strong>{room.name}</strong>
      <label>파일 형식<select aria-label="파일 형식" value={format} disabled={busy}
        onChange={(event) => setFormat(event.target.value as ExportFormat)}>
        <option value="json">C:Talk JSON · 다시 가져오기 지원</option>
        <option value="md">Markdown</option>
        <option value="html">HTML</option>
        <option value="txt">텍스트</option>
      </select></label>
      {error && <p className="error" role="alert">{error}</p>}
      <button type="button" className="primary" disabled={busy} onClick={() => void save()}>{busy ? '내보내는 중…' : '파일 내보내기'}</button>
    </div>
  </Modal>
}
