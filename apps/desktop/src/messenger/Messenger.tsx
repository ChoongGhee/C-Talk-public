import { useCallback, useEffect, useRef, useState, type CSSProperties } from 'react'
import {
  Activity,
  Download,
  Search,
  Settings2,
  Users,
} from 'lucide-react'
import { DiagnosticsButton, Modal } from '../ui'
import { messenger, errorMessage, type Member, type NetworkUpdate } from './bridge'
import { Avatar } from './Avatar'
import { useChat } from './store'
import { Timeline } from './Timeline'
import { Composer } from './Composer'
import { QuickReactionsSettings } from './reactions'
import { ConnectionPanel } from './ConnectionPanel'
import { trace } from '../diagnostics'
import { MessageSearch } from './NativeDialogs'
import { RoomCreate, RoomMembers } from './GroupDialog'
import { DesktopSettings } from './DesktopSettings'
import { MemberDirectory, type DirectoryMember, type DirectorySnapshot } from './MemberDirectory'
import { RoomIcon, RoomList } from './RoomList'
import { nativeChat, type RoomPreview } from './nativeChat'
import { HistoryExport, HistoryImport } from './HistoryDialogs'

const sidebarTabs = [{ id: 'rooms', label: '채팅방' }, { id: 'members', label: '멤버' }] as const
type SidebarTab = typeof sidebarTabs[number]['id']

export function Messenger({ network }: { network: NetworkUpdate | null }) {
  if (network && !network.snapshot?.user) return <ConnectionPanel network={network} />
  return <MessengerWorkspace key={network?.snapshot?.user?.userId ?? 'relay'} network={network} />
}

function MessengerWorkspace({ network }: { network: NetworkUpdate | null }) {
  const rooms = useChat((state) => state.rooms)
  const roomId = useChat((state) => state.roomId)
  const members = useChat((state) => state.members)
  const online = useChat((state) => state.online)
  const notice = useChat((state) => state.notice)
  const user = useChat((state) => state.user)
  const native = useChat((state) => state.native)
  const error = useChat((state) => state.error)
  const generation = useChat((state) => state.generation)
  const peer = useChat((state) => state.peer)
  const revision = network?.snapshot?.cacheRevision
  const directoryRevision = network?.snapshot?.directoryRevision
  const room = rooms.find((item) => item.id === roomId)
  const [tab, setTab] = useState<SidebarTab>('rooms')
  const [directory, setDirectory] = useState<DirectorySnapshot | null>(null)
  const [directoryRead, setDirectoryRead] = useState(false)
  const [previews, setPreviews] = useState<Record<string, RoomPreview>>({})
  const previewsRef = useRef(previews)
  const hasPeer = Boolean(peer && !roomId)
  const memberId = peer?.member.userId ?? (room?.selfChat ? user?.id : room && previews[room.id]?.peerUserId) ?? null
  const selfConversation = room?.selfChat || Boolean(peer && peer.member.userId === user?.id)
  const composerKey = peer ? 'peer:' + peer.member.userId : roomId
  const canImport = native && network?.snapshot?.user?.role === 'ADMIN'
  const [panel, setPanel] = useState<'members' | 'settings' | 'create' | 'import' | 'export' | null>(null)
  const [searchRoom, setSearchRoom] = useState<string | null>(null)
  const openRoomSearch = room && native && online ? () => setSearchRoom(room.id) : undefined
  const [pendingRoom, setPendingRoom] = useState<string | null>(null)
  const [groupPeer, setGroupPeer] = useState<Member>()
  const [width, setWidth] = useState(264)
  const roomSearch = useRef<HTMLInputElement>(null)
  const memberSearch = useRef<HTMLInputElement>(null)
  const createGroup = useCallback(() => {
    setGroupPeer(undefined)
    setPanel('create')
  }, [])
  const hasAccount = Boolean(network?.snapshot?.user ?? user)
  const visibleRoomId = room?.id
  useEffect(() => {
    if (!hasAccount) return
    trace('main_mounted')
    return () => trace('view_unmounted')
  }, [hasAccount])
  useEffect(() => {
    if (!visibleRoomId) return
    trace('room_mounted')
    return () => trace('view_unmounted')
  }, [visibleRoomId])
  const selectRoom = useCallback((id: string) => {
    trace('room_selected')
    void useChat.getState().select(id)
  }, [])
  useEffect(() => {
    if (!pendingRoom || !rooms.some((item) => item.id === pendingRoom)) return
    setPendingRoom(null)
    setTab('rooms')
    selectRoom(pendingRoom)
  }, [pendingRoom, rooms, selectRoom])
  useEffect(() => {
    if (searchRoom && searchRoom !== roomId) setSearchRoom(null)
  }, [roomId, searchRoom])
  const selectMember = useCallback((member: DirectoryMember) => {
    trace('room_selected')
    const cached = Object.values(previewsRef.current).find((item) => item.peerUserId === member.userId)
    void useChat.getState().selectPeer(member, cached?.roomId)
  }, [])
  useEffect(() => {
    if (peer?.phase === 'room' && peer.created) setTab('rooms')
  }, [peer])
  useEffect(() => {
    if (directoryRevision === undefined) return
    let live = true
    void nativeChat.cachedDirectory().then((snapshot) => {
      if (live) { setDirectory(snapshot); setDirectoryRead(true) }
    }).catch(() => { if (live) setDirectoryRead(true) })
    return () => { live = false }
  }, [directoryRevision])
  useEffect(() => {
    if (revision === undefined) return
    let live = true
    void nativeChat.roomPreviews().then((items) => {
      if (!live) return
      const previous = previewsRef.current
      const next = Object.fromEntries(items.map((item) => {
        const old = previous[item.roomId]
        const last = item.latestMessage
        return [item.roomId, old && old.peerUserId === item.peerUserId && old.peerName === item.peerName
          && old.latestMessage?.createdAt === last?.createdAt && old.latestMessage?.kind === last?.kind
          && old.latestMessage?.text === last?.text ? old : item]
      }))
      if (Object.keys(previous).length === items.length && items.every((item) => next[item.roomId] === previous[item.roomId])) return
      previewsRef.current = next
      setPreviews(next)
    }).catch(() => {})
    return () => { live = false }
  }, [revision])
  useEffect(() => {
    if (!notice) return
    const timer = window.setTimeout(
      () =>
        useChat.setState((state) =>
          state.notice === notice ? { notice: null } : state,
        ),
      4200,
    )
    return () => window.clearTimeout(timer)
  }, [notice])

  useEffect(() => {
    const shortcut = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        const search = tab === 'members' ? memberSearch : roomSearch
        search.current?.focus()
      }
    }
    window.addEventListener('keydown', shortcut)
    return () => {
      window.removeEventListener('keydown', shortcut)
    }
  }, [tab])

  useEffect(() => {
    if (!user) setPanel(null)
  }, [user?.id])

  const limit = (value: number) =>
    Math.max(195, Math.min(365, window.innerWidth - 500, value))

  return (
    <main
      className="messenger"
      style={{ '--side-width': width + 'px' } as CSSProperties}
    >
      <aside className="sidebar" aria-label="메신저 목록">
        <div className="workspace">
          <span className="studio-mark">
            C<span>.</span>
          </span>
          <div>
            <strong>C:Talk</strong>
            <small>{user?.name ?? '연결 대기'}</small>
          </div>
        </div>
        {native && <div className="sidebar-tabs" role="tablist" aria-label="메신저 목록" onKeyDown={(event) => {
          const next = event.key === 'Home' ? 'rooms' : event.key === 'End' ? 'members'
            : event.key === 'ArrowLeft' || event.key === 'ArrowRight'
              ? (tab === 'rooms' ? 'members' : 'rooms') : null
          if (!next) return
          event.preventDefault()
          setTab(next)
          document.getElementById('sidebar-tab-' + next)?.focus()
        }}>
          {sidebarTabs.map(({ id, label }) => <button key={id} type="button" role="tab"
            id={'sidebar-tab-' + id} aria-controls={'sidebar-' + id} aria-selected={tab === id}
            tabIndex={tab === id ? 0 : -1} onClick={() => setTab(id)}>{label}</button>)}
        </div>}
        <div id="sidebar-rooms" className="sidebar-tabpanel" role={native ? 'tabpanel' : undefined}
          aria-labelledby={native ? 'sidebar-tab-rooms' : undefined} hidden={tab !== 'rooms'}>
          <RoomList previews={previews} select={selectRoom} createGroup={native ? createGroup : undefined}
            searchRef={roomSearch} hasPeer={hasPeer} />
        </div>
        {native && <div id="sidebar-members" className="sidebar-tabpanel" role="tabpanel"
          aria-labelledby="sidebar-tab-members" hidden={tab !== 'members'}>
          <MemberDirectory directory={directory} status={directory ? 'ready' : directoryRead && online ? 'unavailable' : 'loading'}
            selfId={user?.id} selectedUserId={memberId} onSelect={selectMember} searchRef={memberSearch} />
        </div>}
        <button className="side-footer" aria-label="환경설정" title="환경설정"
          onClick={() => { trace('menu_selected'); setPanel('settings') }}>
          <span className={'online-dot ' + (online ? '' : 'offline')} />
          <span role={native ? 'status' : undefined}>{online ? '연결됨' : '연결 대기'}</span>
          <Settings2 size={15} />
        </button>
      </aside>
      <div
        className="splitter"
        role="separator"
        aria-label="방 목록 너비"
        aria-orientation="vertical"
        tabIndex={0}
        aria-valuenow={width}
        aria-valuemin={195}
        aria-valuemax={365}
        onPointerDown={(event) =>
          event.currentTarget.setPointerCapture(event.pointerId)
        }
        onPointerMove={(event) => {
          if (event.currentTarget.hasPointerCapture(event.pointerId))
            setWidth(limit(event.clientX - 68))
        }}
        onPointerUp={(event) =>
          event.currentTarget.releasePointerCapture(event.pointerId)
        }
        onKeyDown={(event) => {
          if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') {
            event.preventDefault()
            setWidth(limit(width + (event.key === 'ArrowRight' ? 12 : -12)))
          }
        }}
      />
      <section className="conversation">
        {notice && (
          <aside
            className="local-notice"
            role="status"
            data-notice={notice.category}
            data-event-id={notice.eventId}
          >
            <b>
              {notice.category === 'mention'
                ? '나를 멘션했습니다'
                : notice.category === 'reply'
                  ? '내 메시지에 답장했습니다'
                  : '새 메시지'}
            </b>
            <span>
              {notice.senderName} · {notice.text}
            </span>
          </aside>
        )}
        {composerKey && (
          <header className="room-head">
            {peer ? <Avatar member={{ id: peer.member.userId, name: peer.member.displayName }} />
              : room && <RoomIcon room={room} />}
            <div className="head-titles">
              <h2>{selfConversation ? '나와 대화하기'
                : peer?.member.displayName ?? (room ? previews[room.id]?.peerName ?? room.name : '대화방')}</h2>
              <p>{room?.description ?? (peer ? '개인 대화' : '')}</p>
            </div>
            {room && native && (
              <button className="icon" title="메시지 검색" aria-label="메시지 검색" disabled={!openRoomSearch}
                onClick={openRoomSearch}><Search size={17} /></button>
            )}
            {room && native && (
              <button className="icon" title="대화 이력 내보내기" aria-label="대화 이력 내보내기" disabled={!online}
                onClick={() => setPanel('export')}><Download size={17} /></button>
            )}
            {room && <button
              className="members"
              title="참여자 보기"
              aria-label="참여자 보기"
              disabled={native && !members.length}
              onClick={() => setPanel('members')}
            >
              <span className="stack">
                {members.slice(0, 3).map((member) => (
                  <Avatar member={member} key={member.id} />
                ))}
              </span>
              <Users size={15} />
              {native ? members.length : room.memberCount}
            </button>}
          </header>
        )}
        {error && (
          <p className="error timeline-status" role="alert">
            {error}
          </p>
        )}
        {room ? <Timeline key={generation} /> : roomId ? (
          <p className="empty timeline-empty timeline" role="status">대화방을 동기화하는 중입니다.</p>
        ) : peer ? (
          <div className="empty timeline-empty timeline">
            {peer.phase === 'error' ? <div>
              <p role="alert">{peer.error}</p>
              <button type="button" disabled={!online} onClick={() => selectMember(peer.member)}>다시 확인</button>
            </div> : <p role="status">{peer.phase === 'syncing' ? '대화방을 동기화하는 중입니다.'
              : peer.phase === 'checking' ? '대화방을 확인하는 중입니다.' : '아직 대화 기록이 없습니다.'}</p>}
          </div>
        ) : <p className="empty timeline-empty timeline">
          {online ? '대화방이나 멤버를 선택하세요.' : '대화방을 불러오는 중입니다.'}
        </p>}
        {composerKey && <Composer key={composerKey} room={room} onSearch={openRoomSearch} />}
      </section>
      {panel === 'members' && <RoomMembers key={room?.id} room={native ? room : undefined}
        members={members} directory={directory} close={() => setPanel(null)}
        startGroup={(member) => { setGroupPeer(member); setPanel('create') }} />}
      {panel === 'settings' && (
        <Modal title="C:Talk 설정" close={() => setPanel(null)}>
          <div className="settings-meta">
            <Activity size={17} />
            {online ? '연결됨' : '연결 대기'}
          </div>
          <QuickReactionsSettings />
          {native && <DesktopSettings key={room?.id ?? ''} roomId={room?.id} />}
          <DiagnosticsButton />
          {canImport && <button type="button" disabled={!online} onClick={() => setPanel('import')}>대화 이력 가져오기</button>}
          {user && (
            <div className="person">
              <Avatar member={user} />
              <b>{user.name}</b>
              <small>계정 {user.id.toUpperCase()}</small>
            </div>
          )}
          {native && <button className="primary" onClick={() => {
            void messenger.logout().catch((cause) => useChat.setState({ error: errorMessage(cause) }))
          }}>로그아웃</button>}
        </Modal>
      )}
      {native && panel === 'create' && <RoomCreate directory={directory} peer={groupPeer}
        open={setPendingRoom} close={() => setPanel(null)} />}
      {native && room && searchRoom === room.id && <MessageSearch key={room.id} roomId={room.id} directory={directory}
        close={() => setSearchRoom((current) => current === room.id ? null : current)} />}
      {canImport && panel === 'import' && <HistoryImport rooms={rooms} directory={directory} close={() => setPanel(null)}
        open={(id) => { setPendingRoom(id); setPanel(null) }} />}
      {native && room && panel === 'export' && <HistoryExport key={room.id} room={room} close={() => setPanel(null)} />}
    </main>
  )
}
