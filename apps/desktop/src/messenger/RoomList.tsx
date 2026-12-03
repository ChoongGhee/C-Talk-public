import { memo, useMemo, useState, type Ref } from 'react'
import { Hash, Layers2, ListFilter, LockKeyhole, Plus, Search, Users, X } from 'lucide-react'
import type { Room } from './bridge'
import type { RoomPreview } from './nativeChat'
import { useChat } from './store'

export function RoomIcon({ room }: { room: Room }) {
  const [color, Icon] = room.kind === 'direct' ? ['green', Users]
    : room.id === 'brand' ? ['purple', Hash]
    : room.id === 'product' ? ['blue', Layers2]
    : ['green', LockKeyhole]
  return <span className={'room-icon ' + color}><Icon size={17} strokeWidth={1.9} /></span>
}

const clock = new Intl.DateTimeFormat('ko', { hour: 'numeric', minute: '2-digit' })
const date = new Intl.DateTimeFormat('ko', { month: 'numeric', day: 'numeric' })

const RoomRow = memo(function RoomRow({
  room, preview, unread, current, onSelect,
}: {
  room: Room
  preview?: RoomPreview
  unread: number
  current: boolean
  onSelect: (roomId: string) => void
}) {
  const latest = preview?.latestMessage
  const sent = latest ? new Date(latest.createdAt) : null
  const formatted = sent && Number.isFinite(sent.getTime())
    ? (sent.toDateString() === new Date().toDateString() ? clock : date).format(sent)
    : null
  const summary = latest?.kind === 'deleted' ? '삭제된 메시지'
    : latest?.kind === 'poll' ? '투표: ' + (latest.text ?? '')
    : latest?.text
  return <button type="button" className={'room-row' + (current ? ' current' : '')}
    aria-current={current ? 'true' : undefined} onClick={() => onSelect(room.id)}>
    <RoomIcon room={room} />
    <span className="room-row-copy">
      <span className="room-row-name">{preview?.peerName ?? room.name}</span>
      {summary && <span className="room-row-preview">{summary}</span>}
    </span>
    {(formatted || unread > 0) && <span className="room-row-tail">
      {formatted && <time dateTime={latest?.createdAt}>{formatted}</time>}
      {unread > 0 && <b className="unread" aria-label={'읽지 않은 메시지 ' + unread + '개'}>{unread}</b>}
    </span>}
  </button>
})

export const RoomList = memo(function RoomList({ previews, select, createGroup, searchRef, hasPeer }: {
  previews: Record<string, RoomPreview>
  select: (roomId: string) => void
  createGroup?: () => void
  searchRef: Ref<HTMLInputElement>
  hasPeer: boolean
}) {
  const rooms = useChat((state) => state.rooms)
  const roomId = useChat((state) => state.roomId)
  const unread = useChat((state) => state.unread)
  const online = useChat((state) => state.online)
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState(false)
  const visible = useMemo(() => {
    const term = query.trim().toLocaleLowerCase('ko')
    return rooms.filter((room) => (!filter || unread[room.id] > 0)
      && (previews[room.id]?.peerName ?? room.name).toLocaleLowerCase('ko').includes(term))
  }, [rooms, unread, previews, filter, query])
  return <>
    <div className="room-list-tools">
      <label className="room-search">
        <Search size={15} />
        <input ref={searchRef} placeholder="대화방 검색" aria-label="대화방 검색"
          value={query} onChange={(event) => setQuery(event.target.value)} />
        {query && <button type="button" className="clear" aria-label="대화방 검색 지우기"
          onClick={() => setQuery('')}><X size={13} /></button>}
      </label>
      {createGroup && <button type="button" className="icon" disabled={!online} onClick={createGroup}
        title="새 그룹 대화" aria-label="새 그룹 대화"><Plus size={17} /></button>}
      <button type="button" className={'icon' + (filter ? ' selected' : '')} aria-label="읽지 않은 방만 보기"
        title="읽지 않은 방만 보기" aria-pressed={filter} onClick={() => setFilter(!filter)}><ListFilter size={17} /></button>
    </div>
    <div className="room-groups">
      {visible.map((room) => <RoomRow key={room.id} room={room} preview={previews[room.id]}
        unread={unread[room.id] ?? 0} current={!hasPeer && roomId === room.id} onSelect={select} />)}
      {!visible.length && <p className="empty">{query.trim() ? '검색 결과가 없습니다.' : '표시할 대화방이 없습니다.'}</p>}
    </div>
  </>
})
