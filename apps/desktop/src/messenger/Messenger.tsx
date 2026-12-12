import { ProfileImageButton } from './ProfileImage'
import { invoke } from '@tauri-apps/api/core'
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react'
import {
  Bot,
  FileInput,
  FileOutput,
  History,
  LogOut,
  Megaphone,
  Pencil,
  Search,
  Settings,
  UserRoundPlus,
  Users,
  X,
} from 'lucide-react'
import { IconButton } from '../ui'
import { messenger, errorMessage, type Member, type Message, type NetworkUpdate } from './bridge'
import { Avatar, AvatarPhotos, Presence } from './Avatar'
import { useChat } from './store'
import { Timeline } from './Timeline'
import { Composer } from './Composer'
import { ConnectionPanel } from './ConnectionPanel'
import { trace } from '../diagnostics'
import { MessageSearch } from './NativeDialogs'
import { RoomCreate, RoomInfoEditor, RoomInvite, RoomLeave, RoomMembers } from './GroupDialog'
import { SettingsView } from './SettingsView'
import { DesktopPreferencesProvider } from './DesktopSettings'
import { MemberDirectory, MemberProfileDialog, type DirectoryMember, type DirectorySnapshot } from './MemberDirectory'
import { RoomIcon, RoomList } from './RoomList'
import { RoomAnnouncementEditor, RoomAnnouncementHistory } from './RoomAnnouncements'
import { RoomPanel, roomPanelId, type RoomTool } from './RoomPanel'
import { nativeChat, type RoomPreview, type TrackedCommand } from './nativeChat'
import { HistoryExport, HistoryImport } from './HistoryDialogs'
import { CustomEmojiProvider } from './customEmoji'
import { AttachmentViewerProvider } from './AttachmentViewer'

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
  const viewingLatest = useChat((state) => !state.loading && !state.historical && state.browsingSince === null)
  const peer = useChat((state) => state.peer)
  const revision = network?.snapshot?.cacheRevision
  const directoryRevision = network?.snapshot?.directoryRevision
  const room = rooms.find((item) => item.id === roomId)
  const group = native && room?.kind === 'group' ? room : null
  const canManageRoom = Boolean(group && !group.archived
    && members.some((member) => member.id === user?.id && member.roomRole === 'owner'))
  const [tab, setTab] = useState<SidebarTab>('rooms')
  const [directory, setDirectory] = useState<DirectorySnapshot | null>(null)
  const [profileId, setProfileId] = useState<string | null>(null)
  const profiles = useMemo(() => new Map(directory?.members.map((member) => [member.userId, member])), [directory])
  const profile = profileId ? profiles.get(profileId) : undefined
  const avatarPhotos = useMemo(() => new Map(directory?.members.flatMap(({ userId, avatarJpeg }) =>
    avatarJpeg ? [[userId, avatarJpeg] as const] : [])), [directory])
  const [directoryRead, setDirectoryRead] = useState(false)
  const [previews, setPreviews] = useState<Record<string, RoomPreview>>({})
  const previewsRef = useRef(previews)
  const hasPeer = Boolean(peer && !roomId)
  const memberId = peer?.member.userId ?? (room?.selfChat ? user?.id
    : room?.kind === 'direct' ? previews[room.id]?.peerUserId ?? members.find((member) => member.id !== user?.id)?.id
      : null) ?? null
  const selfConversation = room?.selfChat || Boolean(peer && peer.member.userId === user?.id)
  const roomTitle = selfConversation ? '나와 대화하기'
    : peer?.member.displayName ?? (room ? previews[room.id]?.peerName ?? room.name : '대화방')
  const composerKey = peer ? 'peer:' + peer.member.userId : roomId
  const [commandResponse, setCommandResponse] = useState<{ conversation: string; content: ReactNode } | null>(null)
  const canImport = native && Boolean(network?.snapshot?.user)
  const [panel, setPanel] = useState<'create' | 'import' | 'export' | null>(null)
  const [importRoomId, setImportRoomId] = useState<string>()
  const [settingsOpen, setSettingsOpen] = useState(false)
  const settingsButton = useRef<HTMLButtonElement>(null)
  const [loggingOut, setLoggingOut] = useState(false)
  const [logoutError, setLogoutError] = useState('')
  const [roomTool, setRoomTool] = useState<{ roomId: string; kind: RoomTool; announcementId?: string } | null>(null)
  const activeTool = room && roomTool?.roomId === room.id && (roomTool.kind !== 'invite' || canManageRoom)
    ? roomTool.kind : null
  const [editingRoom, setEditingRoom] = useState<string | null>(null)
  const canPostAnnouncement = Boolean(native && room && !room.archived
    && (room.announcement?.managed || (room.announcement && canManageRoom)))
  const [editingAnnouncement, setEditingAnnouncement] = useState<{ roomId: string; source?: Message } | null>(null)
  const announceMessage = useCallback((source: Message) => setEditingAnnouncement({ roomId: source.roomId, source }), [])
  const announcementButton = useRef<HTMLButtonElement>(null)
  const [leaving, setLeaving] = useState<{ roomId: string; trigger: HTMLElement } | null>(null)
  const leavingRoom = native && leaving ? rooms.find((item) => item.id === leaving.roomId && item.kind === 'group') : undefined
  const roomAttempts = useRef(new Map<string, TrackedCommand>())
  const conversation = useRef<HTMLElement>(null)
  const toolElement = useRef<HTMLElement>(null)
  const toolTrigger = useRef<HTMLElement | null>(null)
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
  const notificationAccount = native ? user?.id : undefined
  const notificationRoom = viewingLatest && !settingsOpen && !panel && !activeTool && !profileId ? visibleRoomId : undefined
  useEffect(() => {
    if (notificationAccount) void invoke('set_viewed_notification_room', {
      accountId: notificationAccount, roomId: notificationRoom,
    }).catch(() => {})
  }, [notificationAccount, notificationRoom, online])
  function openHistoryImport(roomId?: string) {
    setImportRoomId(roomId)
    setPanel('import')
  }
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
  useEffect(() => {
    setCommandResponse((current) => current?.conversation === composerKey ? current : null)
  }, [composerKey])
  const selectRoom = useCallback((id: string, confirmReaction = false) => {
    trace('room_selected')
    setSettingsOpen(false)
    const opening = settingsOpen && id === useChat.getState().roomId
      ? Promise.resolve() : useChat.getState().select(id)
    if (confirmReaction && notificationAccount) {
      void opening.then(() => {
        const current = useChat.getState()
        if (current.roomId !== id || current.loading || current.historical || current.browsingSince !== null) return
        return invoke('set_viewed_notification_room', {
          accountId: notificationAccount, roomId: id, confirmed: true,
        })
      }).catch(() => {})
    }
  }, [notificationAccount, settingsOpen])
  const selectRoomFromList = useCallback((id: string) => selectRoom(id, true), [selectRoom])
  useEffect(() => {
    if (!pendingRoom || !rooms.some((item) => item.id === pendingRoom)) return
    setPendingRoom(null)
    setTab('rooms')
    selectRoom(pendingRoom)
  }, [pendingRoom, rooms, selectRoom])
  useEffect(() => {
    setRoomTool((current) => current?.roomId === roomId ? current : null)
    setEditingAnnouncement((current) => current?.roomId === roomId ? current : null)
    setEditingRoom((current) => current === roomId ? current : null)
    setLeaving((current) => current?.roomId === roomId ? current : null)
  }, [roomId])
  function closeRoomTool(restoreFocus = true) {
    if (roomId !== useChat.getState().roomId) return
    const hadFocus = toolElement.current?.contains(document.activeElement)
    setRoomTool((current) => current?.roomId === roomId ? null : current)
    if (restoreFocus && hadFocus) toolTrigger.current?.focus({ preventScroll: true })
  }
  function openRoomTool(kind: RoomTool, trigger?: HTMLElement, announcementId?: string) {
    if (!room) return
    if (trigger && activeTool === kind && kind !== 'announcements') {
      closeRoomTool()
      return
    }
    if (activeTool === kind && kind !== 'announcements') {
      toolElement.current?.querySelector('input')?.focus({ preventScroll: true })
      return
    }
    if (kind === 'search' && useChat.getState().highlight?.searchTerm) useChat.setState({ highlight: null })
    toolTrigger.current = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null)
    setRoomTool({ roomId: room.id, kind, announcementId })
  }
  const openRoomSearch = room && native && online ? () => openRoomTool('search') : undefined
  function closeLeave() {
    if (!leaving) return
    const { trigger } = leaving
    setLeaving(null)
    requestAnimationFrame(() => {
      if (trigger.isConnected) trigger.focus({ preventScroll: true })
    })
  }
  const leaveRoom = useCallback((id: string, trigger: HTMLElement) => {
    const state = useChat.getState()
    if (state.native && state.online && state.rooms.some((item) => item.id === id && item.kind === 'group'))
      setLeaving({ roomId: id, trigger })
  }, [])
  const selectMember = useCallback((member: DirectoryMember) => {
    trace('room_selected')
    setSettingsOpen(false)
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
          && old.latestMessage?.createdAt === last?.createdAt && old.latestMessage?.editedAt === last?.editedAt
          && old.latestMessage?.kind === last?.kind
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
    if (!user) {
      setPanel(null)
      setSettingsOpen(false)
    }
  }, [user?.id])

  function returnToChat() {
    setSettingsOpen(false)
    settingsButton.current?.focus({ preventScroll: true })
  }

  async function logout() {
    if (loggingOut) return
    setLoggingOut(true)
    setLogoutError('')
    try { await messenger.logout() }
    catch (cause) { setLogoutError(errorMessage(cause)) }
    finally { setLoggingOut(false) }
  }

  const limit = (value: number) =>
    Math.max(195, Math.min(365, window.innerWidth - 500, value))

  return (
    <CustomEmojiProvider key={user?.id} accountId={user?.id} online={online} enabled={native}><AttachmentViewerProvider accountId={user?.id} roomId={roomId}><AvatarPhotos.Provider value={avatarPhotos}><DesktopPreferencesProvider accountId={native ? user?.id : undefined}><main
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
          <RoomList previews={previews} select={selectRoomFromList} leave={leaveRoom} createGroup={native ? createGroup : undefined}
            importHistory={canImport ? () => openHistoryImport() : undefined}
            searchRef={roomSearch} hasPeer={hasPeer} />
        </div>
        {native && <div id="sidebar-members" className="sidebar-tabpanel" role="tabpanel"
          aria-labelledby="sidebar-tab-members" hidden={tab !== 'members'}>
          <MemberDirectory directory={directory} status={directory ? 'ready' : directoryRead && online ? 'unavailable' : 'loading'}
            selfId={user?.id} selectedUserId={memberId} onSelect={selectMember} onProfile={setProfileId} searchRef={memberSearch} />
        </div>}
        <footer className="side-footer">
          <div className="side-footer-actions">
            <span className={'online-dot ' + (online ? '' : 'offline')} />
            <span className="side-connection" role={native ? 'status' : undefined}>{online ? '연결됨' : '연결 대기'}</span>
            <IconButton ref={settingsButton} label="환경설정" aria-pressed={settingsOpen}
              onClick={() => {
                trace('menu_selected')
                if (settingsOpen) returnToChat()
                else setSettingsOpen(true)
              }}><Settings /></IconButton>
            {native && <IconButton label="로그아웃" disabled={loggingOut} aria-busy={loggingOut}
              onClick={() => void logout()}><LogOut /></IconButton>}
          </div>
          {logoutError && <p className="error" role="alert">{logoutError}</p>}
        </footer>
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
      <section className="conversation" ref={conversation} inert={settingsOpen}>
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
            {memberId ? <Avatar member={{ id: memberId, name: memberId === user?.id ? user.name : roomTitle }} presence={native} />
              : group?.cover?.jpeg
                ? <ProfileImageButton key={group.id} id={group.id} room thumbnail={group.cover.jpeg}
                    title={group.name + ' 대표 이미지'}><RoomIcon room={group} /></ProfileImageButton>
                : room && <RoomIcon room={room} />}
            <div className="head-titles">
              <h2>{roomTitle}</h2>
              <p>{room?.description ?? (peer ? '개인 대화' : '')}
                {native && memberId && <> · <Presence userId={memberId} label /></>}</p>
            </div>
            {canManageRoom && <IconButton label="채팅방 정보 편집" disabled={!online}
              aria-haspopup="dialog" onClick={() => setEditingRoom(roomId)}><Pencil size={16} /></IconButton>}
            {canPostAnnouncement && room && <IconButton ref={announcementButton}
              label={room.announcement?.managed || !room.announcement?.text ? '새 공지 작성' : '공지 수정'} disabled={!online}
              aria-expanded={editingAnnouncement?.roomId === room.id}
              onClick={() => setEditingAnnouncement((current) => current?.roomId === room.id ? null : { roomId: room.id })}>
                <Megaphone size={17} />
              </IconButton>}
            {native && room?.announcement?.managed && <IconButton label="공지 이력"
              aria-expanded={activeTool === 'announcements'} aria-controls={roomPanelId}
              onClick={(event) => openRoomTool('announcements', event.currentTarget)}><History size={17} /></IconButton>}
            {room && native && (
              <IconButton label="메시지 검색" disabled={!openRoomSearch}
                aria-expanded={activeTool === 'search'} aria-controls={roomPanelId}
                onClick={(event) => openRoomTool('search', event.currentTarget)}><Search size={17} /></IconButton>
            )}
            {room && native && (
              <IconButton label="대화 이력 내보내기" disabled={!online}
                onClick={() => setPanel('export')}><FileOutput size={17} /></IconButton>
            )}
            {room && canImport && !room.archived && (
              <IconButton label="이 방에 대화 이력 가져오기" disabled={!online}
                onClick={() => openHistoryImport(room.id)}><FileInput size={17} /></IconButton>
            )}
            {room && <div className="room-members-actions">
              <button type="button" className="members" title="참여자 보기" aria-label="참여자 보기"
                aria-expanded={activeTool === 'members'} aria-controls={roomPanelId}
                onClick={(event) => openRoomTool('members', event.currentTarget)}>
                <span className="stack">
                  {members.slice(0, 3).map((member) => <Avatar member={member} key={member.id} />)}
                </span>
                <Users size={15} />
                {native ? members.length : room.memberCount}
              </button>
              {canManageRoom && <IconButton label="멤버 초대" disabled={!online}
                aria-expanded={activeTool === 'invite'} aria-controls={roomPanelId}
                onClick={(event) => openRoomTool('invite', event.currentTarget)}><UserRoundPlus size={17} /></IconButton>}
            </div>}
            {group && <IconButton className="icon room-leave" label="대화방 나가기" disabled={!online}
              aria-haspopup="dialog"
              onClick={(event) => leaveRoom(group.id, event.currentTarget)}><LogOut size={17} /></IconButton>}
          </header>
        )}
        {room?.announcement && (canPostAnnouncement && editingAnnouncement?.roomId === room.id
          ? <RoomAnnouncementEditor key={room.id + ':' + (editingAnnouncement.source?.id ?? '')} room={room}
              attempts={roomAttempts.current} source={editingAnnouncement.source} close={() => {
              setEditingAnnouncement(null)
              announcementButton.current?.focus({ preventScroll: true })
            }} />
          : room.announcement.text && <aside className="room-announcement" aria-label="채팅방 공지">
              <strong><Megaphone size={15} />공지</strong>
              <p>{room.announcement.text}</p>
              {room.announcement.managed && <button type="button" className="secondary"
                onClick={(event) => openRoomTool('announcements', event.currentTarget, room.announcement?.announcementId)}>공지 보기</button>}
            </aside>)}
        {error && (
          <p className="error timeline-status" role="alert">
            {error}
          </p>
        )}
        <div className={'room-body' + (activeTool ? ' has-tool' : '')}>
          <div className="room-history" data-attachment-drop={room ? '' : undefined}>
            {room ? <Timeline key={generation} tool={activeTool} profiles={profiles} onProfile={setProfileId} onAnnounce={announceMessage} /> : roomId ? (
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
            <div className="command-output" aria-live="polite" aria-atomic="true">
              {composerKey && commandResponse?.conversation === composerKey && (
                <aside className="command-response" aria-label="C:Talk 봇">
                  <span className="command-avatar" aria-hidden="true"><Bot size={17} /></span>
                  <div className="command-response-content">
                    <header>
                      <b>C:Talk 봇</b>
                      <small className="muted">나에게만 표시</small>
                      <IconButton label="명령 안내 닫기" onClick={() => setCommandResponse(null)}><X size={14} /></IconButton>
                    </header>
                    {commandResponse.content}
                  </div>
                </aside>
              )}
            </div>
          </div>
          {room && activeTool && <RoomPanel key={activeTool} panelRef={toolElement} close={() => closeRoomTool()}
            title={activeTool === 'members' ? '대화 참여자 · ' + members.length
              : activeTool === 'invite' ? '멤버 초대' : activeTool === 'announcements' ? '공지 이력' : '대화방에서 메시지 검색'}>
            {activeTool === 'members'
              ? <RoomMembers key={room.id} room={native ? room : undefined} members={members}
                  canRemove={canManageRoom} attempts={roomAttempts.current}
                  startGroup={(member) => { closeRoomTool(false); setGroupPeer(member); setPanel('create') }} />
              : activeTool === 'invite'
                ? <RoomInvite key={room.id} room={room} members={members} directory={directory}
                  attempts={roomAttempts.current} close={() => closeRoomTool()}
                  invited={() => setRoomTool((current) => current?.roomId === room.id && current.kind === 'invite'
                    ? { roomId: room.id, kind: 'members' } : current)} />
                : activeTool === 'announcements'
                  ? <RoomAnnouncementHistory key={room.id} room={room} selectedId={roomTool?.announcementId}
                      select={(announcementId) => setRoomTool((current) => current?.roomId === room.id
                        && current.kind === 'announcements' ? { ...current, announcementId } : current)}
                      attempts={roomAttempts.current}
                      close={() => closeRoomTool(false)} />
                  : <MessageSearch key={room.id} roomId={room.id} directory={directory}
                  close={() => closeRoomTool(false)} />}
          </RoomPanel>}
        </div>
        {composerKey && <Composer key={composerKey} conversation={conversation} room={room} onSearch={openRoomSearch} directory={directory}
          onCommandResponse={(content) => setCommandResponse({ conversation: composerKey, content })} />}
      </section>
      {settingsOpen && <SettingsView user={user} native={native} roomId={room?.selfChat ? undefined : room?.id} close={returnToChat}
        importHistory={canImport ? () => openHistoryImport() : undefined} online={online} />}
      {leavingRoom && <RoomLeave key={leavingRoom.id} room={leavingRoom}
        attempts={roomAttempts.current} close={closeLeave} />}
      {canManageRoom && room && editingRoom === room.id && <RoomInfoEditor key={room.id}
        room={room} attempts={roomAttempts.current} close={() => setEditingRoom(null)} />}
      {native && panel === 'create' && <RoomCreate directory={directory} peer={groupPeer}
        open={setPendingRoom} close={() => setPanel(null)} />}
      {canImport && panel === 'import' && <HistoryImport rooms={rooms} directory={directory} selfId={user?.id} destinationRoomId={importRoomId} close={() => setPanel(null)}
        open={(id) => { setPendingRoom(id); setPanel(null) }} />}
      {native && room && panel === 'export' && <HistoryExport key={room.id} room={room} close={() => setPanel(null)} />}
      {profile && <MemberProfileDialog member={profile} directory={directory} selfId={user?.id}
        onSelect={selectMember} close={() => setProfileId(null)} />}
    </main></DesktopPreferencesProvider></AvatarPhotos.Provider></AttachmentViewerProvider></CustomEmojiProvider>
  )
}
