import { useEffect, useRef, useState, type FormEvent } from 'react'
import { Modal } from '../ui'
import { errorMessage } from './bridge'
import type { DirectorySnapshot } from './MemberDirectory'
import { nativeChat, type SearchResults } from './nativeChat'
import { useChat } from './store'

const searchDate = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'short', timeStyle: 'short' })

export function MessageSearch({ roomId, directory, close }: {
  roomId: string
  directory: DirectorySnapshot | null
  close: () => void
}) {
  const [query, setQuery] = useState('')
  const [searched, setSearched] = useState('')
  const [hits, setHits] = useState<SearchResults['hits']>([])
  const [next, setNext] = useState<string | null>(null)
  const [busy, setBusy] = useState<'search' | 'jump' | null>(null)
  const [error, setError] = useState('')
  const operation = useRef(0)
  const members = useChat((state) => state.members)
  useEffect(() => () => { operation.current += 1 }, [])

  async function search(text: string, before: string | null) {
    if (!text || busy) return
    const request = ++operation.current
    const current = () => operation.current === request && useChat.getState().roomId === roomId
    setBusy('search')
    setError('')
    try {
      const result = await nativeChat.search(roomId, text, before)
      if (!current()) return
      setSearched(text)
      setHits((current) => before ? [...current,...result.hits] : result.hits)
      setNext(result.nextBeforeMessageSeq)
    } catch (cause) {
      if (current()) setError(errorMessage(cause))
    } finally {
      if (current()) setBusy(null)
    }
  }
  function dismiss() {
    operation.current += 1
    close()
  }
  async function jump(id: string) {
    if (busy) return
    const request = ++operation.current
    const current = () => operation.current === request && useChat.getState().roomId === roomId
    setBusy('jump')
    setError('')
    try {
      if (await useChat.getState().goToMessage(roomId, id, current)) dismiss()
      else if (current()) setError('메시지 위치를 찾을 수 없습니다.')
    } catch (cause) {
      if (current()) setError(errorMessage(cause))
    } finally {
      if (current()) setBusy(null)
    }
  }
  return (
    <Modal title="대화방에서 메시지 검색" close={dismiss}>
      <div className="native-dialog">
        <form className="native-search" onSubmit={(event) => { event.preventDefault(); void search(query.trim(),null) }}>
          <input aria-label="메시지 검색어" value={query} disabled={busy === 'jump'} onChange={(event) => {
            operation.current += 1
            setQuery(event.target.value)
            setSearched('')
            setHits([])
            setNext(null)
            setBusy(null)
            setError('')
          }} maxLength={128} required />
          <button className="primary" disabled={Boolean(busy) || !query.trim()}>검색</button>
        </form>
        {error && <p role="alert">{error}</p>}
        {busy && <p role="status">{busy === 'jump' ? '메시지 위치를 여는 중입니다.' : '대화방에서 검색 중입니다.'}</p>}
        {searched && !busy && !hits.length && <p className="muted">검색 결과가 없습니다.</p>}
        <ol className="native-results">
          {hits.map((hit) => {
            const name = hit.senderName ?? members.find((member) => member.id === hit.senderId)?.name
              ?? directory?.members.find((member) => member.userId === hit.senderId)?.displayName ?? '이전 참여자'
            const date = Date.parse(hit.createdAt)
            return <li key={hit.messageId}><button disabled={Boolean(busy)} onClick={() => void jump(hit.messageId)}>
              <span className="search-hit-meta"><b>{name}</b>
                {Number.isFinite(date) && <time dateTime={hit.createdAt}>{searchDate.format(date)}</time>}</span>
              <span>{hit.snippet}</span>
            </button></li>
          })}
        </ol>
        {next && <button disabled={Boolean(busy)} onClick={() => void search(searched,next)}>더 보기</button>}
      </div>
    </Modal>
  )
}
