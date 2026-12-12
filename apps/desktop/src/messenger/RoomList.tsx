import { memo, useCallback, useEffect, useMemo, useState, type DragEvent, type KeyboardEvent, type MouseEvent, type RefObject } from 'react'
import { ArrowLeft, Bell, BellOff, Check, ChevronRight, Ellipsis, FileInput, Folder, FolderPlus, Hash, Layers2, ListFilter, LockKeyhole, LogOut, MessageCircle, Pencil, Plus, Star, Trash2, Users, X } from 'lucide-react'
import { ContextMenu, MenuItem, useContextMenu, type MenuAnchor } from '../ContextMenu'
import { IconButton, Modal, SearchField } from '../ui'
import { avatarJpegPrefix } from './Avatar'
import { errorMessage, type Room } from './bridge'
import { desktopSettings } from './DesktopSettings'
import type { RoomPreview } from './nativeChat'
import {
  insertRoom, orderedFolderRooms, placeRoomInFolder, useRoomOrganization,
  type RoomFolder, type RoomInsertion, type RoomOrganization,
} from './roomOrganization'
import { useChat } from './store'

export function RoomIcon({ room }: { room: Room }) {
  if (room.kind === 'group' && room.cover?.jpeg)
    return <img className="room-icon room-cover-image" src={avatarJpegPrefix + room.cover.jpeg} alt="" draggable={false} />
  const [color, Icon] = room.kind === 'direct' ? ['green', Users]
    : room.id === 'brand' ? ['purple', Hash]
    : room.id === 'product' ? ['blue', Layers2]
    : ['green', LockKeyhole]
  return <span className={'room-icon ' + color}><Icon size={17} strokeWidth={1.9} /></span>
}

const clock = new Intl.DateTimeFormat('ko', { hour: 'numeric', minute: '2-digit' })
const date = new Intl.DateTimeFormat('ko', { month: 'numeric', day: 'numeric' })

const RoomRow = memo(function RoomRow({
  room, preview, unread, current, draggable, dragging, insertion, onSelect, onMenu,
}: {
  room: Room
  preview?: RoomPreview
  unread: number
  current: boolean
  draggable: boolean
  dragging: boolean
  insertion?: RoomInsertion['side']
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
    draggable={draggable} data-room-id={room.id} data-dragging={dragging || undefined} data-drop-insertion={insertion}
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

function RoomRowMenu({ room, anchor, close, select, leave, organization }: {
  room: Room
  anchor: MenuAnchor
  close: () => void
  select: (id: string) => void
  leave: (id: string, trigger: HTMLElement) => void
  organization: ReturnType<typeof useRoomOrganization>
}) {
  const native = useChat((state) => state.native)
  const online = useChat((state) => state.online)
  const [notifications, setNotifications] = useState<boolean | null | undefined>()
  const [saving, setSaving] = useState(false)
  const [moving, setMoving] = useState(false)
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

  const { preferences, busy, save } = organization
  const favorite = preferences?.favorites.includes(room.id) ?? false
  const folderId = preferences?.folderByRoom[room.id]

  if (moving && preferences) return <ContextMenu anchor={anchor} label="폴더로 이동" close={close}>
    {(dismiss) => <>
      <MenuItem onClick={() => setMoving(false)}><ArrowLeft size={15} />채팅방 메뉴로 돌아가기</MenuItem>
      {preferences.folders.map((folder) => <MenuItem key={folder.id} disabled={busy || folder.id === folderId}
        aria-label={folder.id === folderId ? folder.name + ' · 현재 폴더' : folder.name}
        onClick={() => {
          dismiss(true)
          void save(placeRoomInFolder(preferences, room.id, folder.id))
        }}>
        {folder.id === folderId ? <Check size={15} /> : <Folder size={15} />}<span>{folder.name}</span>
      </MenuItem>)}
      {folderId && <MenuItem disabled={busy} onClick={() => {
        dismiss(true)
        void save(placeRoomInFolder(preferences, room.id))
      }}><X size={15} />폴더에서 빼기</MenuItem>}
    </>}
  </ContextMenu>

  return <ContextMenu anchor={anchor} label="채팅방 메뉴" close={close}>
    {(dismiss) => <>
      <MenuItem onClick={() => { dismiss(true); select(room.id) }}><MessageCircle size={15} />대화방 열기</MenuItem>
      {preferences && <MenuItem disabled={busy} onClick={() => {
        dismiss(true)
        void save({ ...preferences, favorites: favorite ? preferences.favorites.filter((id) => id !== room.id)
          : [...preferences.favorites, room.id] })
      }}><Star size={15} />{favorite ? '즐겨찾기 해제' : '즐겨찾기 추가'}</MenuItem>}
      {Boolean(preferences?.folders.length) && <MenuItem disabled={busy} onClick={() => setMoving(true)}>
        <Folder size={15} />폴더로 이동
      </MenuItem>}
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

type ListMenu = { kind: 'room' | 'folder'; id: string }
type FolderEditor = { id?: string; name: string; trigger: HTMLElement }

function arrangeRooms(rooms: Room[], previews: Record<string, RoomPreview>, preferences?: RoomOrganization) {
  const byId = new Map(rooms.map((room) => [room.id, room]))
  const resolve = (ids: string[]) => ids.flatMap((id) => {
    const room = byId.get(id)
    return room ? [room] : []
  })
  const favorites = preferences?.favorites ?? []
  const starred = resolve(favorites)
  const placed = new Set(favorites)
  const folders = new Map<string, Room[]>()
  if (preferences) {
    for (const { id } of preferences.folders) {
      const members = orderedFolderRooms(preferences, id).filter((roomId) => !placed.has(roomId))
      folders.set(id, resolve(members))
      for (const roomId of members) placed.add(roomId)
    }
  }
  const others = rooms.filter(({ id }) => !placed.has(id)).map((room) => {
    const message = previews[room.id]?.latestMessage
    const created = Date.parse(message?.createdAt ?? '')
    const edited = Date.parse(message?.editedAt ?? '')
    return { room, activity: Math.max(
      Number.isFinite(created) ? created : -Infinity,
      Number.isFinite(edited) ? edited : -Infinity,
    ) }
  }).sort((a, b) => a.activity === b.activity ? 0 : b.activity - a.activity).map(({ room }) => room)
  return { starred, folders, others }
}

const roomDragType = 'application/x-ctalk-room'
type RoomDrop = { section: string; insertion?: RoomInsertion }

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
  const accountId = useChat((state) => state.native ? state.user?.id : undefined)
  const organization = useRoomOrganization(accountId)
  const { preferences, busy, error, save } = organization
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState(false)
  const [editor, setEditor] = useState<FolderEditor | null>(null)
  const [remove, setRemove] = useState<RoomFolder | null>(null)
  const [dragged, setDragged] = useState<string>()
  const [dropTarget, setDropTarget] = useState<RoomDrop>()
  const menu = useContextMenu<ListMenu>()
  const openMenu = menu.open
  const roomMenu = useCallback((event: MouseEvent<HTMLButtonElement> | KeyboardEvent<HTMLButtonElement>, id: string) => {
    openMenu(event, { kind: 'room', id })
  }, [openMenu])
  const visible = useMemo(() => {
    const term = query.trim().toLocaleLowerCase('ko')
    return rooms.filter((room) => (!filter || unread[room.id] > 0)
      && (previews[room.id]?.peerName ?? room.name).toLocaleLowerCase('ko').includes(term))
  }, [rooms, unread, previews, filter, query])
  const searching = Boolean(query.trim() || filter)
  const sections = useMemo(() => arrangeRooms(visible, previews, searching ? undefined : preferences),
    [visible, previews, searching, preferences])
  const canArrange = Boolean(preferences && !busy && !searching)
  const menuRoom = menu.target?.value.kind === 'room' ? visible.find(({ id }) => id === menu.target?.value.id) : undefined
  const menuFolder = menu.target?.value.kind === 'folder' ? preferences?.folders.find(({ id }) => id === menu.target?.value.id) : undefined
  const rows = (items: Room[], section: string) => items.map((room) => <RoomRow key={room.id} room={room} preview={previews[room.id]}
    unread={unread[room.id] ?? 0} current={!hasPeer && roomId === room.id} onSelect={select} onMenu={roomMenu}
    draggable={canArrange} dragging={dragged === room.id}
    insertion={dropTarget?.section === section && dropTarget.insertion?.roomId === room.id ? dropTarget.insertion.side : undefined} />)

  function startDrag(event: DragEvent<HTMLDivElement>) {
    const row = (event.target as HTMLElement).closest<HTMLButtonElement>('.room-row')
    if (!canArrange || !row?.draggable || !row.dataset.roomId) return
    event.dataTransfer.setData(roomDragType, row.dataset.roomId)
    event.dataTransfer.effectAllowed = 'move'
    setDragged(row.dataset.roomId)
  }

  function targetFor(event: DragEvent<HTMLDivElement>): RoomDrop | undefined {
    if (!canArrange || !dragged || !event.dataTransfer.types.includes(roomDragType)) return
    const target = event.target as HTMLElement
    const section = target.closest<HTMLElement>('[data-room-section]')?.dataset.roomSection
    if (!section) return
    const row = target.closest<HTMLElement>('.room-row')
    if (section === 'general' || !row?.dataset.roomId) return { section }
    const bounds = row.getBoundingClientRect()
    const side = event.clientY < bounds.top + bounds.height / 2 ? 'before' : 'after'
    return { section, insertion: { roomId: row.dataset.roomId, side } }
  }

  function showDrop(event: DragEvent<HTMLDivElement>) {
    const target = targetFor(event)
    if (target) {
      event.preventDefault()
      event.dataTransfer.dropEffect = 'move'
    }
    setDropTarget((current) => current?.section === target?.section
      && current?.insertion?.roomId === target?.insertion?.roomId
      && current?.insertion?.side === target?.insertion?.side ? current : target)
  }

  function clearDrag() {
    setDragged(undefined)
    setDropTarget(undefined)
  }

  function dropRoom(event: DragEvent<HTMLDivElement>) {
    const target = targetFor(event)
    const id = event.dataTransfer.getData(roomDragType)
    clearDrag()
    if (!target || !preferences || id !== dragged) return
    event.preventDefault()
    if (target.insertion?.roomId === id) return
    if (target.section === 'favorites') {
      void save({ ...preferences, favorites: insertRoom(preferences.favorites, id, target.insertion) })
    } else {
      const folderId = preferences.folders.find(({ id: folder }) => folder === target.section)?.id
      if (!folderId && target.section !== 'general') return
      const placed = placeRoomInFolder(preferences, id, folderId, target.insertion)
      void save({ ...placed, favorites: placed.favorites.filter((favorite) => favorite !== id) })
    }
  }

  const dropActive = (section: string) => dropTarget?.section === section && !dropTarget.insertion || undefined

  function closeEditor() {
    editor?.trigger.focus({ preventScroll: true })
    setEditor(null)
  }

  async function saveFolder() {
    const name = editor?.name.trim()
    if (!editor || !preferences || !name || busy) return
    const folders = editor.id
      ? preferences.folders.map((folder) => folder.id === editor.id ? { ...folder, name } : folder)
      : [...preferences.folders, { id: crypto.randomUUID(), name, collapsed: false }]
    if (await save({ ...preferences, folders })) closeEditor()
  }

  const editForm = editor && <form className="room-folder-editor" onSubmit={(event) => {
    event.preventDefault()
    void saveFolder()
  }} onKeyDown={(event) => {
    if (event.key === 'Escape' && !busy) { event.stopPropagation(); closeEditor() }
  }}>
    <input aria-label="폴더 이름" placeholder="폴더 이름" autoFocus maxLength={40} value={editor.name}
      disabled={busy} onChange={(event) => setEditor({ ...editor, name: event.target.value })} />
    <button type="submit" className="icon" aria-label="폴더 이름 저장" title="폴더 이름 저장" disabled={busy || !editor.name.trim()}><Check size={16} /></button>
    <IconButton label="폴더 편집 취소" disabled={busy} onClick={closeEditor}><X size={16} /></IconButton>
  </form>

  async function removeFolder(folder: RoomFolder) {
    if (!preferences) return
    const folderByRoom = Object.fromEntries(Object.entries(preferences.folderByRoom).filter(([, id]) => id !== folder.id))
    const folderOrder = { ...preferences.folderOrder }
    delete folderOrder[folder.id]
    if (await save({ ...preferences, folderByRoom, folderOrder, folders: preferences.folders.filter(({ id }) => id !== folder.id) })) {
      setRemove(null)
      searchRef.current?.focus({ preventScroll: true })
    }
  }

  return <>
    <div className="room-list-controls">
      <div className="room-list-tools">
        <SearchField label="대화방 검색" value={query} onChange={setQuery} inputRef={searchRef} />
        {createGroup && <IconButton label="새 그룹 대화" disabled={!online} onClick={createGroup}>
          <Plus size={17} />
        </IconButton>}
        {accountId && <IconButton label="새 폴더" disabled={!preferences || busy} onClick={(event) => {
          setQuery('')
          setFilter(false)
          setEditor({ name: '', trigger: event.currentTarget })
        }}><FolderPlus size={17} /></IconButton>}
        <IconButton className={'icon' + (filter ? ' selected' : '')} label="읽지 않은 방만 보기"
          aria-pressed={filter} onClick={() => setFilter(!filter)}><ListFilter size={17} /></IconButton>
      </div>
      {importHistory && <button type="button" className="secondary room-history-import" disabled={!online}
        onClick={importHistory}><FileInput size={15} aria-hidden="true" />대화 이력 가져오기</button>}
    </div>
    <div className="room-groups" onDragStart={startDrag} onDragOver={showDrop} onDrop={dropRoom} onDragEnd={clearDrag}
      onDragLeave={(event) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDropTarget(undefined)
      }}>
      {error && !remove && <p className="error" role="alert">{error}</p>}
      {editor && !editor.id && editForm}
      {sections.starred.length > 0 && <section className="room-section" aria-label="즐겨찾기"
        data-room-section="favorites" data-drop-active={dropActive('favorites')}>
        <h3 className="group-title"><Star size={14} />즐겨찾기</h3>{rows(sections.starred, 'favorites')}
      </section>}
      {!searching && preferences?.folders.map((folder) => {
        const roomsInFolder = sections.folders.get(folder.id) ?? []
        const unseen = roomsInFolder.reduce((total, room) => total + (unread[room.id] ?? 0), 0)
        const open = !folder.collapsed
        const folderMenu = (event: MouseEvent<HTMLButtonElement> | KeyboardEvent<HTMLButtonElement>) =>
          openMenu(event, { kind: 'folder', id: folder.id })
        return <section className="room-section" key={folder.id} aria-label={folder.name}
          data-room-section={folder.id} data-drop-active={dropActive(folder.id)}>
          <div className="room-folder-heading">
            <button type="button" className="group-title" aria-expanded={open} aria-controls={'folder-' + folder.id}
              disabled={busy} title={folder.name} onContextMenu={folderMenu} onKeyDown={folderMenu}
              onClick={() => void save({ ...preferences, folders: preferences.folders.map((item) =>
                item.id === folder.id ? { ...item, collapsed: open } : item) })}>
              <ChevronRight className={open ? 'expanded' : undefined} size={13} />
              <Folder size={15} /><span>{folder.name}</span>
              {!open && unseen > 0 && <b className="unread" aria-label={'읽지 않은 메시지 ' + unseen + '개'}>{unseen}</b>}
            </button>
            <IconButton label={folder.name + ' 폴더 메뉴'} disabled={busy} onClick={folderMenu}><Ellipsis size={16} /></IconButton>
          </div>
          {editor?.id === folder.id && editForm}
          <div id={'folder-' + folder.id} hidden={!open} className="room-folder-content">
            {open && (roomsInFolder.length ? rows(roomsInFolder, folder.id) : <p className="room-folder-empty">대화방이 없습니다.</p>)}
          </div>
        </section>
      })}
      {(sections.others.length > 0 || dragged && !searching) && <section className="room-section" aria-label="대화방 목록"
        data-room-section="general" data-drop-active={dropActive('general')}>
        {!searching && (!sections.others.length || sections.starred.length > 0 || Boolean(preferences?.folders.length)) && <h3 className="group-title">대화방</h3>}
        {rows(sections.others, 'general')}
      </section>}
      {!visible.length && <p className="empty" role="status">{query.trim() ? '검색 결과가 없습니다.'
        : filter ? '읽지 않은 대화방이 없습니다.' : '표시할 대화방이 없습니다.'}</p>}
    </div>
    {menu.target && menuRoom && <RoomRowMenu key={menu.target.version} room={menuRoom} anchor={menu.target.anchor}
      close={menu.close} select={select} leave={leave} organization={organization} />}
    {menu.target && menuFolder && <ContextMenu key={menu.target.version} label="폴더 메뉴" anchor={menu.target.anchor} close={menu.close}>
      {(dismiss) => <>
        <MenuItem disabled={busy} onClick={() => {
          if (!menu.target) return
          const trigger = menu.target.anchor.focus
          dismiss()
          setEditor({ id: menuFolder.id, name: menuFolder.name, trigger })
        }}><Pencil size={15} />폴더 이름 변경</MenuItem>
        <MenuItem disabled={busy} className="danger" onClick={() => { dismiss(); setRemove(menuFolder) }}>
          <Trash2 size={15} />폴더 삭제
        </MenuItem>
      </>}
    </ContextMenu>}
    {remove && <Modal title="폴더 삭제" close={() => { if (!busy) setRemove(null) }}>
      <p>{remove.name} 폴더의 분류만 삭제합니다. 즐겨찾기한 방은 상단에 남고 다른 방은 기본 목록으로 돌아갑니다.</p>
      {error && <p className="error" role="alert">{error}</p>}
      <form onSubmit={(event) => { event.preventDefault(); void removeFolder(remove) }}>
        <footer>
          <button type="button" className="secondary" disabled={busy} onClick={() => setRemove(null)}>취소</button>
          <button type="submit" className="primary" disabled={busy}>삭제</button>
        </footer>
      </form>
    </Modal>}
  </>
})
