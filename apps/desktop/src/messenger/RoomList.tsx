import { memo, useEffect, useMemo, useState, type KeyboardEvent, type MouseEvent, type RefObject } from 'react'
import { Bell, BellOff, FileUp, Hash, Layers2, ListFilter, LockKeyhole, LogOut, MessageCircle, Plus, Users } from 'lucide-react'
import { ContextMenu, MenuItem, useContextMenu, type MenuAnchor } from '../ContextMenu'
import { IconButton, SearchField } from '../ui'
import { errorMessage, type Room } from './bridge'
import { desktopSettings } from './DesktopSettings'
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
  room, preview, unread, current, onSelect, onMenu,
}: {
  room: Room
  preview?: RoomPreview
  unread: number
  current: boolean
  onSelect: (roomId: string) => void
  onMenu: (event: MouseEvent<HTMLButtonElement> | KeyboardEvent<HTMLButtonElement>, roomId: string) => void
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
    aria-current={current ? 'true' : undefined} onClick={() => onSelect(room.id)}
    onContextMenu={(event) => onMenu(event, room.id)} onKeyDown={(event) => onMenu(event, room.id)}>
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

function RoomRowMenu({ room, anchor, close, select, leave }: {
  room: Room
  anchor: MenuAnchor
  close: () => void
  select: (id: string) => void
  leave: (id: string, trigger: HTMLElement) => void
}) {
  const native = useChat((state) => state.native)
  const online = useChat((state) => state.online)
  const [notifications, setNotifications] = useState<boolean | null | undefined>()
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const offersNotifications = native && !room.selfChat
  useEffect(() => {
    if (!offersNotifications) return
    let active = true
    void desktopSettings(room.id).then((settings) => {
      if (active) setNotifications(settings.roomNotifications)
    }).catch((cause) => { if (active) setError(errorMessage(cause)) })
    return () => { active = false }
  }, [offersNotifications, room.id])

  async function toggleNotifications(done: () => void) {
    if (typeof notifications !== 'boolean' || saving) return
    setSaving(true)
    setError('')
    try {
      const updated = await desktopSettings(room.id, { roomNotifications: !notifications })
      setNotifications(updated.roomNotifications)
      done()
    } catch (cause) { setError(errorMessage(cause)) }
    finally { setSaving(false) }
  }

  return <ContextMenu anchor={anchor} label="채팅방 메뉴" close={close}>
    {(dismiss) => <>
      <MenuItem onClick={() => { dismiss(true); select(room.id) }}><MessageCircle size={15} />대화방 열기</MenuItem>
      {offersNotifications && notifications !== null && <MenuItem disabled={typeof notifications !== 'boolean' || saving}
        onClick={() => void toggleNotifications(() => dismiss(true))}>
        {notifications === true ? <BellOff size={15} /> : <Bell size={15} />}
        {notifications === undefined ? '대화방 알림' : notifications ? '대화방 알림 끄기' : '대화방 알림 켜기'}
      </MenuItem>}
      {native && room.kind === 'group' && <MenuItem className="danger" disabled={!online}
        onClick={() => { dismiss(); leave(room.id, anchor.focus) }}><LogOut size={15} />대화방 나가기</MenuItem>}
      {error && <small role="status">{error}</small>}
    </>}
  </ContextMenu>
}

export const RoomList = memo(function RoomList({ previews, select, leave, createGroup, importHistory, searchRef, hasPeer }: {
  previews: Record<string, RoomPreview>
  select: (roomId: string) => void
  leave: (roomId: string, trigger: HTMLElement) => void
  createGroup?: () => void
  importHistory?: () => void
  searchRef: RefObject<HTMLInputElement | null>
  hasPeer: boolean
}) {
  const rooms = useChat((state) => state.rooms)
  const roomId = useChat((state) => state.roomId)
  const unread = useChat((state) => state.unread)
  const online = useChat((state) => state.online)
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState(false)
  const menu = useContextMenu<string>()
  const visible = useMemo(() => {
    const term = query.trim().toLocaleLowerCase('ko')
    return rooms.filter((room) => (!filter || unread[room.id] > 0)
      && (previews[room.id]?.peerName ?? room.name).toLocaleLowerCase('ko').includes(term))
  }, [rooms, unread, previews, filter, query])
  const menuRoom = visible.find((room) => room.id === menu.target?.value)
  return <>
    <div className="room-list-tools">
      <SearchField label="대화방 검색" value={query} onChange={setQuery} inputRef={searchRef} />
      {createGroup && <IconButton label="새 그룹 대화" disabled={!online} onClick={createGroup}>
        <Plus size={17} />
      </IconButton>}
      <IconButton className={'icon' + (filter ? ' selected' : '')} label="읽지 않은 방만 보기"
        aria-pressed={filter} onClick={() => setFilter(!filter)}><ListFilter size={17} /></IconButton>
    </div>
    {importHistory && <button type="button" className="secondary room-history-import" disabled={!online}
      onClick={importHistory}><FileUp size={15} />대화 이력 가져오기</button>}
    <div className="room-groups">
      {visible.map((room) => <RoomRow key={room.id} room={room} preview={previews[room.id]}
        unread={unread[room.id] ?? 0} current={!hasPeer && roomId === room.id} onSelect={select} onMenu={menu.open} />)}
      {!visible.length && <p className="empty" role="status">{query.trim() ? '검색 결과가 없습니다.'
        : filter ? '읽지 않은 대화방이 없습니다.' : '표시할 대화방이 없습니다.'}</p>}
    </div>
    {menu.target && menuRoom && <RoomRowMenu key={menu.target.version} room={menuRoom} anchor={menu.target.anchor}
      close={menu.close} select={select} leave={leave} />}
  </>
})
