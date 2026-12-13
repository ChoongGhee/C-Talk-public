import { create } from 'zustand'
import {
  errorMessage,
  messenger,
  type Member,
  type Mention,
  type Message,
  type Notice,
  type NetworkUpdate,
  type Room,
  type Update,
} from './bridge'
import { nativeChat, trackedCommand, type TrackedCommand } from './nativeChat'
import type { DirectoryMember } from './MemberDirectory'
import { attachmentLimit, discardAttachment, isGif, maxAttachmentSize, releaseSelectedAttachments, uploadAttachment, type AttachmentSource, type DraftAttachment } from './attachmentTransfer'

const priority = { pending: 0, unknown: 1, failed: 2, sent: 3 }
function merge(current: Message[], incoming: Message[]) {
  const rows = new Map(current.map((message) => [message.id, message]))
  let changed = false
  for (const message of incoming) {
    const old = rows.get(message.id)
    if (old === message) continue
    if (old?.view !== undefined && old.view === message.view && old.text === message.text
      && old.delivery === message.delivery && old.position === message.position
      && old.senderName === message.senderName && old.deleted === message.deleted) continue
    if (!old || priority[old.delivery] <= priority[message.delivery]) {
      rows.set(message.id, message)
      changed = true
    }
  }
  if (!changed) return current
  const items = Array.from(rows.values())
  const ordered = items.some((row) => row.imported)
  return items.sort((a, b) => {
    if (ordered && a.delivery === 'sent' && b.delivery === 'sent' && a.sentAt !== b.sentAt) return a.sentAt - b.sentAt
    return BigInt(a.position) < BigInt(b.position) ? -1 : BigInt(a.position) > BigInt(b.position) ? 1 : 0
  })
}

export type PeerSelection = { member: DirectoryMember } & (
  { phase: 'checking' | 'new' }
  | { phase: 'syncing'; roomId: string; created: boolean }
  | { phase: 'room'; created: boolean }
  | { phase: 'error'; error: string; retryOnConnect?: boolean }
)
type DirectDraft = { text: string; attempt?: TrackedCommand; sending?: boolean; error?: string }
type AttachmentDraft = { files: DraftAttachment[]; roomId?: string; sending?: boolean; attempt?: TrackedCommand; error?: string }
type GifSend = { name: string; attempt?: TrackedCommand; sending?: boolean; error?: string }
type MessageJump = { stillActive?: () => boolean; takeFocus?: () => boolean; searchTerm?: string }

type Store = {
  user: Member | null
  rooms: Room[]
  roomId: string
  unread: Record<string, number>
  members: Member[]
  rows: Message[]
  before: number | string | null
  after: string | null
  native: boolean
  revision: number
  loading: boolean
  loadingOlder: boolean
  generation: number
  firstIndex: number
  online: boolean
  onlineUsers: ReadonlySet<string>
  awayUsers: ReadonlySet<string>
  peer: PeerSelection | null
  error: string
  drafts: Record<string, string>
  directDrafts: Record<string, DirectDraft>
  attachmentDrafts: Record<string, AttachmentDraft | undefined>
  gifSends: Record<string, GifSend | undefined>
  draftMentions: Record<string, Mention[]>
  notice: Notice | null
  replies: Record<string, Message | undefined>
  historical: boolean
  // Null while following live. Otherwise hold the arrival count from the start of browsing.
  browsingSince: number | null
  arrivals: number
  latestSequence: bigint
  highlight: { id: string; focus?: boolean; searchTerm?: string } | null
  bottomTarget: { messageId: string; waitForAttachments?: boolean } | null
  changes: Record<string, number>
  initialize: () => Promise<void>
  select: (id: string, peer?: Extract<PeerSelection, { phase: 'room' }> | null, reload?: boolean) => Promise<void>
  selectPeer: (member: DirectoryMember, cachedRoomId?: string) => Promise<void>
  draftDirect: (peerId: string, text: string) => void
  sendDirect: (peerId: string) => Promise<void>
  addAttachments: (key: string, files: AttachmentSource[], fromClipboard?: boolean) => string | undefined
  removeAttachment: (key: string, id: string) => void
  sendAttachments: (key: string, roomId: string, text: string) => Promise<void>
  sendGif: (key: string, roomId: string, name?: string) => Promise<void>
  loadOlder: () => Promise<void>
  loadNewer: () => Promise<void>
  network: (snapshot: NetworkUpdate['snapshot']) => void
  refresh: () => Promise<void>
  markRead: (roomId: string, sequence: string) => Promise<boolean>
  update: (update: Update) => void
  draft: (roomId: string, text: string, selected?: Mention) => void
  reply: (roomId: string, target?: Message) => void
  goToMessage: (roomId: string, id: string, options?: MessageJump) => Promise<boolean>
  send: (roomId: string, text: string) => Promise<void>
  createRelayPoll: (
    roomId: string,
    title: string,
    options: string[],
  ) => Promise<void>
}
export const noMentions: Mention[] = []

// Textarea ranges are UTF-16 offsets. Only the send boundary converts them to Unicode scalars.
export function adjustMentions(previous: string, text: string, ranges: Mention[]) {
  if (!ranges.length || previous === text) return ranges
  let start = 0
  let oldEnd = previous.length
  let newEnd = text.length
  while (start < Math.min(oldEnd, newEnd) && previous[start] === text[start])
    start++
  while (
    oldEnd > start &&
    newEnd > start &&
    previous[oldEnd - 1] === text[newEnd - 1]
  ) {
    oldEnd--
    newEnd--
  }
  const shift = newEnd - oldEnd
  return ranges.flatMap((mention) =>
    mention.end <= start
      ? [mention]
      : mention.start >= oldEnd
        ? [
            {
              ...mention,
              start: mention.start + shift,
              end: mention.end + shift,
            },
          ]
        : [],
  )
}

export function wireMentions(text: string, ranges: Mention[]) {
  return ranges.map((range) => ({
    ...range,
    start: Array.from(text.slice(0, range.start)).length,
    end: Array.from(text.slice(0, range.end)).length,
  }))
}

let readThrough: { roomId: string; sequence: bigint } | null = null

function resetTimeline() {
  return {
    members: [], rows: [], before: null, after: null, loading: false, loadingOlder: false,
    error: '', firstIndex: 1000000, historical: false, browsingSince: null,
    arrivals: 0, latestSequence: 0n, highlight: null, bottomTarget: null, changes: {},
  }
}

function oldestMessageSeq(rows: Message[]) {
  return rows.find(({ delivery }) => delivery === 'sent')?.position.toString() ?? null
}

function latestMessages(state: Store, messages: Message[]) {
  let { latestSequence, arrivals } = state
  for (const message of messages) {
    if (message.delivery !== 'sent') continue
    const sequence = BigInt(message.position)
    if (sequence <= state.latestSequence) continue
    if (sequence > latestSequence) latestSequence = sequence
    if (!message.system && !message.imported && !message.deleted && message.senderId !== state.user?.id) arrivals++
  }
  return { latestSequence, arrivals }
}

function mergePage(state: Store, incoming: Message[]) {
  const rows = merge(state.rows, incoming)
  const first = state.rows[0]
  const prepended = first && rows !== state.rows ? rows.findIndex(({ id }) => id === first.id) : 0
  return { rows, firstIndex: state.firstIndex - Math.max(0, prepended) }
}

async function confirmOlder() {
  const { native, roomId, generation, online, rows, loading, loadingOlder, before } = useChat.getState()
  if (!native || !roomId || loading || loadingOlder) return
  const boundary = oldestMessageSeq(rows)
  if (before !== null) useChat.setState({ before: null })
  if (boundary === null || (boundary === '1' && !useChat.getState().rooms.find((r) => r.id === roomId)?.importCount)) return
  try {
    const exists = await nativeChat.hasOlder(roomId, boundary)
    useChat.setState((current) => current.generation === generation && current.online === online
      && !current.loadingOlder && oldestMessageSeq(current.rows) === boundary
      ? { before: exists ? boundary : null } : current)
  } catch {
    // Keep the cursor hidden until a new room window or connection can confirm it.
  }
}

function showPeerRoom(member: DirectoryMember, roomId: string, created: boolean) {
  const state = useChat.getState()
  if (state.rooms.some((room) => room.id === roomId)) {
    return state.select(roomId, { member, phase: 'room', created })
  }
  useChat.setState({ peer: { member, phase: 'syncing', roomId, created } })
}

function setDirectDraft(peerId: string, draft: DirectDraft) {
  useChat.setState((state) => ({ directDrafts: { ...state.directDrafts, [peerId]: draft } }))
}

function setAttachments(key: string, draft: AttachmentDraft | undefined) {
  useChat.setState(({ attachmentDrafts }) => ({ attachmentDrafts: { ...attachmentDrafts, [key]: draft } }))
}

export const useChat = create<Store>((set, get) => ({
  user: null,
  rooms: [],
  roomId: '',
  members: [],
  unread: {},
  rows: [],
  before: null,
  after: null,
  native: false,
  revision: -1,
  loading: false,
  loadingOlder: false,
  generation: 0,
  bottomTarget: null,
  firstIndex: 1000000,
  online: false,
  onlineUsers: new Set(),
  awayUsers: new Set(),
  peer: null,
  error: '',
  drafts: {},
  directDrafts: {},
  attachmentDrafts: {},
  gifSends: {},
  draftMentions: {},
  notice: null,
  replies: {},
  historical: false,
  browsingSince: null,
  arrivals: 0,
  latestSequence: 0n,
  highlight: null,
  changes: {},
  async initialize() {
    if (get().native) return
    try {
      const session = await messenger.session()
      if (!session.user) return
      const rooms = await messenger.rooms()
      set({ user: session.user, rooms })
      const preferred =
        rooms.find((room) => room.id === get().roomId) ?? rooms[0]
      if (preferred) await get().select(preferred.id)
    } catch (error) {
      set({ error: errorMessage(error) })
    }
  },
  network(snapshot) {
    const previous = get()
    const account = snapshot?.user
    const user = account
      ? previous.user?.id === account.userId && previous.user.name === account.displayName
        ? previous.user : { id: account.userId, name: account.displayName }
      : null
    const serverRooms = snapshot?.rooms?.rooms ?? []
    const oldRooms = new Map(previous.rooms.map((room) => [room.id, room]))
    const nextRooms = serverRooms.map((room): Room => {
      const old = oldRooms.get(room.roomId)
      const selfChat = Boolean(room.selfChat)
      const { membershipId, lastReadMessageSeq } = room.readState
      // The server returns the current user's read cursor in the ACK, and broadcasts it to peers only.
      const readers = room.memberReads?.map((reader) => reader.userId === user?.id && reader.membershipId === membershipId
        && BigInt(reader.lastReadMessageSeq) < BigInt(lastReadMessageSeq)
        ? { ...reader, lastReadMessageSeq } : reader) ?? room.memberReads
      const sameReads = old?.memberReads === readers || (old?.memberReads?.length === readers?.length
        && readers?.every((reader, index) => {
          const previous = old?.memberReads?.[index]
          return previous?.membershipId === reader.membershipId && previous.userId === reader.userId
            && previous.lastReadMessageSeq === reader.lastReadMessageSeq
        }))
      if (old?.name === room.name && old.kind === room.kind && old.archived === room.archived
        && old.selfChat === selfChat && sameReads && old.announcement?.text === room.announcement?.text
        && old.announcement?.announcementId === room.announcement?.announcementId
        && old.announcement?.managed === room.announcement?.managed
        && old.cover?.jpeg === room.cover?.jpeg
        && old.everyoneMentions === room.everyoneMentions && old.multiplePolls === room.multiplePolls
        && old.importCount === room.importCount && old.headEventSeq === room.headEventSeq
        && old.headMessageSeq === room.headMessageSeq && old.lastReadMessageSeq === lastReadMessageSeq) return old
      return {
        id: room.roomId, name: room.name, description: selfChat ? '개인 메모' : room.kind === 'direct' ? '개인 대화' : '그룹 대화',
        memberCount: 0, kind: room.kind, selfChat, archived: room.archived, announcement: room.announcement, cover: room.cover,
        everyoneMentions: room.everyoneMentions, multiplePolls: room.multiplePolls,
        importCount: room.importCount, headEventSeq: room.headEventSeq, headMessageSeq: room.headMessageSeq, lastReadMessageSeq, memberReads: sameReads ? old?.memberReads : readers,
      }
    })
    const rooms = nextRooms.length === previous.rooms.length && nextRooms.every((room, index) => room === previous.rooms[index])
      ? previous.rooms : nextRooms
    const online = snapshot?.phase === 'ready'
    const onlineIds = snapshot?.onlineUserIds ?? []
    const onlineUsers = onlineIds.length === previous.onlineUsers.size && onlineIds.every((id) => previous.onlineUsers.has(id))
      ? previous.onlineUsers : new Set(onlineIds)
    const awayIds = snapshot?.awayUserIds ?? []
    const awayUsers = awayIds.length === previous.awayUsers.size && awayIds.every((id) => previous.awayUsers.has(id))
      ? previous.awayUsers : new Set(awayIds)
    const unread = serverRooms.length === Object.keys(previous.unread).length
      && serverRooms.every((room) => previous.unread[room.roomId] === room.unreadCount)
      ? previous.unread : Object.fromEntries(serverRooms.map((room) => [room.roomId, room.unreadCount]))
    const revision = snapshot?.cacheRevision ?? -1
    const accountChanged = user?.id !== previous.user?.id
    const reset = accountChanged || Boolean(previous.roomId && !rooms.some((room) => room.id === previous.roomId))
    const settings = { native: true, user, rooms, unread, online, onlineUsers, awayUsers, revision }
    if (!accountChanged && previous.roomId && !snapshot?.rooms) {
      // Native invalidates the room list until the new membership version is verified.
      set(previous.rooms.length ? { ...settings, ...resetTimeline(), generation: previous.generation + 1 } : settings)
      return
    }
    if (reset) {
      readThrough = null
      set({ ...settings, ...resetTimeline(), roomId: '', peer: null, generation: previous.generation + 1,
        ...(accountChanged ? { drafts: {}, directDrafts: {}, attachmentDrafts: {}, gifSends: {}, draftMentions: {}, replies: {} } : {}) })
    } else {
      set(settings)
      if (previous.roomId && (!previous.rooms.length ||
        previous.rooms.find((r) => r.id === previous.roomId)?.importCount !== rooms.find((r) => r.id === previous.roomId)?.importCount)) {
        const peer = previous.peer?.phase === 'room' ? previous.peer : null
        void get().select(previous.roomId, peer, true)
        return
      }
      if (revision !== previous.revision) void get().refresh()
      if (online !== previous.online) void confirmOlder()
    }
    const { peer, roomId } = get()
    if (peer?.phase === 'syncing' && rooms.some((room) => room.id === peer.roomId))
      void showPeerRoom(peer.member, peer.roomId, peer.created)
    else if (online && !previous.online && peer?.phase === 'error' && peer.retryOnConnect)
      void get().selectPeer(peer.member)
    else if (!roomId && !peer && rooms[0]) void get().select(rooms[0].id)
  },
  async refresh() {
    const {generation, roomId, revision, native, loading} = get()
    if (!native || !roomId || loading) return
    try {
      const members = await messenger.members(roomId)
      const page = await messenger.messages(roomId)
      if (get().generation !== generation || get().revision !== revision) return
      const previous = get()
      const latest = latestMessages(previous, page.items)
      const latestStart = oldestMessageSeq(page.items)
      const visibleTail = previous.rows.reduce((sequence, row) =>
        row.delivery === 'sent' ? String(row.position) : sequence, '')
      const ordered = previous.rooms.find((r) => r.id === roomId)?.importCount
      if (!previous.historical && latestStart !== null && visibleTail && !ordered
        && BigInt(visibleTail) < BigInt(latestStart) - 1n) {
        // Keep a browsed window intact when the synced tail no longer overlaps it.
        if (previous.browsingSince !== null) {
          set({ ...latest, historical: true, after: visibleTail, members })
        } else {
          set({ ...latest, rows: page.items, before: null, after: null, firstIndex: 1000000,
            highlight: null, loadingOlder: false, generation: generation + 1, members })
          void confirmOlder()
        }
        return
      }
      const incoming = previous.historical ? page.items.filter((message) => previous.rows.some((row) => row.id === message.id)) : page.items
      let changes = previous.changes
      for (const row of incoming) {
        const old = previous.rows.find((message) => message.id === row.id)
        if (old?.view !== row.view || old?.text !== row.text || old?.delivery !== row.delivery) {
          if (changes === previous.changes) changes = { ...changes }
          for (const kind of ['message','reaction','poll'])
            changes[kind + ':' + row.id] = (changes[kind + ':' + row.id] ?? 0) + 1
        }
      }
      const roster = members.length === previous.members.length && members.every((member, index) => {
        const old = previous.members[index]
        return old.id === member.id && old.name === member.name && old.roomRole === member.roomRole
      }) ? previous.members : members
      const window = mergePage(previous, incoming)
      const failed = nativeChat.failures(roomId).at(-1)
      const error = failed ? '서버에서 요청을 거부했습니다. ' + (failed.receipt?.error?.code ?? '') : previous.error
      if (latest.latestSequence !== previous.latestSequence || window.rows !== previous.rows || roster !== previous.members
        || changes !== previous.changes || error !== previous.error) {
        set({ members: roster, ...window, ...latest, changes, error })
        if (oldestMessageSeq(window.rows) !== oldestMessageSeq(previous.rows)) void confirmOlder()
      }
    } catch (error) {
      if (get().generation === generation && get().revision === revision)
        set({ error: errorMessage(error) })
    }
  },
  async markRead(roomId, position) {
    const {native,online,historical,roomId: activeRoom,rooms} = get()
    if (!native || !online || historical || roomId !== activeRoom
      || document.hidden || !document.hasFocus()) return true
    const room = rooms.find((item) => item.id === roomId)
    const sequence = BigInt(position)
    if (!room || room.selfChat || sequence <= BigInt(room.lastReadMessageSeq ?? '0')
      || sequence > BigInt(room.headMessageSeq ?? '0')) return true
    if (readThrough?.roomId === roomId && readThrough.sequence >= sequence) return true
    const attempt = { roomId, sequence }
    readThrough = attempt
    try {
      const receipt = await nativeChat.track(trackedCommand(roomId, 'read.advance', { lastReadMessageSeq: position }), false)
      if (receipt?.outcome === 'committed') return true
    } catch {
      // Recheck the currently visible position before retrying a transient failure.
    }
    if (readThrough !== attempt) return true
    readThrough = null
    return false
  },
  async select(roomId, peer = null, reload = false) {
    const { generation, unread, revision, directDrafts, drafts } = get()
    const peerId = peer?.member.userId
    const directDraft = peerId ? directDrafts[peerId] : undefined
    const draftPatch = peerId && directDraft?.text && !directDraft.attempt ? {
      drafts: { ...drafts, [roomId]: [drafts[roomId], directDraft.text].filter(Boolean).join('\n') },
      directDrafts: { ...directDrafts, [peerId]: { text: '' } },
    } : {}
    if (!reload && get().roomId === roomId && !get().historical && !get().error) {
      set({ peer, ...draftPatch })
      return
    }
    const request = generation + 1
    set({
      ...resetTimeline(),
      ...draftPatch,
      roomId,
      peer,
      generation: request,
      loading: true,
      unread: get().native ? unread : { ...unread, [roomId]: 0 },
    })
    // Native messages and members are independent local reads.
    void messenger.members(roomId).then((members) => {
      if (get().generation !== request) return
      set((state) => ({
        members,
        rows: state.native ? state.rows.map((row) => {
          const name = members.find((member) => member.id === row.senderId)?.name
          return name && name !== row.senderName ? { ...row, senderName: name } : row
        }) : state.rows,
      }))
    }).catch((error) => {
      if (get().generation === request) set({ error: errorMessage(error) })
    })
    try {
      const page = await messenger.messages(roomId)
      if (get().generation !== request) return
      set((state) => ({
        rows: merge(state.rows, page.items),
        latestSequence: latestMessages(state, page.items).latestSequence,
        before: page.before,
        loading: false,
      }))
      void confirmOlder()
    } catch (error) {
      if (get().generation === request)
        set({ loading: false, error: errorMessage(error) })
    } finally {
      if (get().generation === request && get().revision !== revision) void get().refresh()
    }
  },
  async selectPeer(member, cachedRoomId) {
    const self = member.userId === get().user?.id
    const knownRoomId = self ? get().rooms.find((room) => room.selfChat)?.id : cachedRoomId
    if (knownRoomId && get().rooms.some((room) => room.id === knownRoomId)) {
      await showPeerRoom(member, knownRoomId, false)
      return
    }
    const selected = get().peer
    if (selected?.member.userId === member.userId && selected.phase === 'checking') return
    const generation = get().generation + 1
    set({ ...resetTimeline(), generation, roomId: '', peer: { member, phase: 'checking' } })
    const current = () => get().generation === generation && get().peer?.phase === 'checking'
    try {
      const previews = !self && get().rooms.length ? await nativeChat.roomPreviews().catch(() => []) : []
      if (!current()) return
      const cached = previews.find((entry) => entry.peerUserId === member.userId
        && get().rooms.some((room) => room.id === entry.roomId))
      if (cached) {
        await showPeerRoom(member, cached.roomId, false)
        return
      }
      if (!get().online) {
        set({ peer: { member, phase: 'error', retryOnConnect: true, error: '서버에 연결되면 대화방을 다시 확인합니다.' } })
        return
      }
      const result = await nativeChat.directRoom(member.userId)
      if (!current()) return
      if (result) await showPeerRoom(member, result.roomId, false)
      else if (!self) set({ peer: { member, phase: 'new' } })
      else {
        const receipt = await nativeChat.track(trackedCommand(null, 'room.create', {
          kind: 'direct', memberIds: [member.userId],
        }), false)
        if (!current()) return
        const roomId = receipt?.outcome === 'committed' ? receipt.roomId : get().rooms.find((room) => room.selfChat)?.id
        if (roomId) await showPeerRoom(member, roomId, true)
        else set({ peer: { member, phase: 'error', retryOnConnect: !get().online,
          error: '나와의 대화방을 확인할 수 없습니다.' } })
      }
    } catch (cause) {
      if (current()) set({ peer: { member, phase: 'error', retryOnConnect: !get().online, error: errorMessage(cause) } })
    }
  },
  draftDirect(peerId, text) {
    if (!get().directDrafts[peerId]?.attempt) setDirectDraft(peerId, { text })
  },
  async sendDirect(peerId) {
    const { directDrafts, online, peer } = get()
    const draft = directDrafts[peerId]
    const text = draft?.text.trim()
    if (!online || peer?.member.userId !== peerId || peer.phase !== 'new'
      || !draft || draft.sending || !text || new TextEncoder().encode(text).length > 4096) return
    const command = draft.attempt ?? trackedCommand(null, 'message.direct.create', {
      peerUserId: peerId, messageId: crypto.randomUUID(), text,
    })
    setDirectDraft(peerId, { text: draft.text, attempt: command, sending: true })
    const current = () => get().directDrafts[peerId]?.attempt === command
    try {
      const receipt = await nativeChat.track(command, Boolean(draft.attempt))
      if (!current()) return
      if (receipt?.outcome === 'rejected') {
        setDirectDraft(peerId, { text: draft.text, error: '메시지 전송이 거부되었습니다. ' + (receipt.error?.code ?? '') })
      } else if (receipt?.roomId) {
        setDirectDraft(peerId, { text: '' })
        const selected = get().peer
        if (selected?.member.userId === peerId && selected.phase !== 'room')
          void showPeerRoom(selected.member, receipt.roomId, true)
      } else setDirectDraft(peerId, { text: draft.text, attempt: command })
    } catch (cause) {
      if (current()) setDirectDraft(peerId, { text: draft.text, attempt: command, error: errorMessage(cause) })
    }
  },
  addAttachments(key, incoming, fromClipboard) {
    if (!incoming.length) return
    const previous = get().attachmentDrafts[key] ?? { files: [] }
    if (!get().native || !key || previous.sending || previous.attempt) {
      releaseSelectedAttachments(incoming)
      return
    }
    let error = ''
    const files = [...previous.files]
    const added = new Set<AttachmentSource>()
    for (const file of incoming) {
      if (added.has(file)) continue
      const gif = isGif(file)
      const name = file.name.trim() || (gif ? 'clipboard.gif' : 'clipboard.png')
      if (file.size > maxAttachmentSize || new TextEncoder().encode(name).length > 255) {
        error = '첨부는 파일당 1 GiB 미만이며 이름은 255바이트 이하여야 합니다.'
        continue
      }
      if (files.length >= attachmentLimit) { error = '메시지에 파일을 최대 10개 첨부할 수 있습니다.'; break }
      files.push({ id: crypto.randomUUID(), file, name, progress: 0, pastedGif: fromClipboard && gif })
      added.add(file)
    }
    if (added.size) setAttachments(key, { ...previous, files })
    releaseSelectedAttachments(incoming.filter((file) => !added.has(file)))
    return error || undefined
  },
  removeAttachment(key, id) {
    const draft = get().attachmentDrafts[key]
    if (!draft || draft.sending || draft.attempt) return
    const removed = draft.files.find((file) => file.id === id)
    if (removed) releaseSelectedAttachments([removed.file])
    const files = draft.files.filter((file) => file.id !== id)
    setAttachments(key, files.length ? { ...draft, files } : undefined)
    if (draft.roomId) void discardAttachment(draft.roomId, id).catch(() => {})
  },
  async sendAttachments(key, roomId, text) {
    const state = get()
    const initial = state.attachmentDrafts[key]
    const accountId = state.user?.id
    const peer = !roomId && state.peer?.phase === 'new' ? state.peer.member : undefined
    if (!state.native || !state.online || !accountId || !initial?.files.length || initial.sending
      || (!roomId && !peer)) return

    const reply = state.replies[roomId]
    const mentions = wireMentions(text, state.draftMentions[roomId] ?? noMentions)
    let draft: AttachmentDraft = { ...initial, sending: true, error: undefined }
    setAttachments(key, draft)
    const current = () => get().user?.id === accountId && get().attachmentDrafts[key]?.files[0]?.id === initial.files[0].id
    const update = (change: Partial<AttachmentDraft>) => {
      draft = { ...draft, ...change }
      if (current()) setAttachments(key, draft)
    }
    const updateFile = (id: string, change: Partial<DraftAttachment>) => {
      if (current()) update({ files: draft.files.map((file) => file.id === id ? { ...file, ...change } : file) })
    }
    try {
      let target = draft.roomId ?? roomId
      if (!target && peer) {
        const created = await nativeChat.track(trackedCommand(null, 'room.create', {
          kind: 'direct', memberIds: [peer.userId],
        }), false)
        if (created?.outcome !== 'committed' || !created.roomId) throw { message: '첨부를 보낼 대화방을 확인할 수 없습니다.' }
        target = created.roomId
      }
      if (!current()) return
      update({ roomId: target })
      if (!draft.attempt) {
        for (const file of draft.files) {
          if (file.uploaded) continue
          updateFile(file.id, { progress: 0 })
          const uploaded = await uploadAttachment(target, file, (progress) => updateFile(file.id, { progress }), current)
          if (!current()) return
          updateFile(file.id, { uploaded, progress: file.file.size })
        }
      }
      const command = draft.attempt ?? trackedCommand(target, 'message.create', {
        messageId: crypto.randomUUID(), text, replyToMessageId: reply?.id ?? null, mentions,
        attachmentIds: draft.files.map(({ id }) => id),
      })
      const retry = Boolean(draft.attempt)
      update({ attempt: command })
      const receipt = await nativeChat.track(command, retry)
      if (!current()) return
      if (receipt?.outcome === 'rejected') {
        update({ attempt: undefined, sending: false, error: '파일 메시지가 거부되었습니다. ' + (receipt.error?.code ?? '') })
        return
      }
      if (receipt?.outcome !== 'committed') {
        update({ sending: false, error: '전송 결과를 확인하지 못했습니다. 다시 시도하면 같은 요청을 확인합니다.' })
        return
      }

      setAttachments(key, undefined)
      releaseSelectedAttachments(draft.files.map(({ file }) => file))
      const selected = get()
      if (roomId && selected.drafts[roomId] === text) selected.draft(roomId, '')
      if (reply && selected.replies[roomId] === reply) selected.reply(roomId)
      if (peer && selected.directDrafts[peer.userId]?.text === text) setDirectDraft(peer.userId, { text: '' })
      if (peer && selected.peer?.member.userId === peer.userId && !selected.roomId)
        await showPeerRoom(peer, target, true)
      else if (selected.roomId === target && selected.generation === state.generation) {
        if (selected.historical) void selected.select(target, selected.peer?.phase === 'room' ? selected.peer : null)
        // The cache can project the attachment after the command receipt arrives.
        set({ bottomTarget: { messageId: command.data.messageId as string, waitForAttachments: true } })
      }
    } catch (cause) {
      update({ sending: false, error: errorMessage(cause) })
    }
  },
  async sendGif(key, roomId, name) {
    const state = get()
    const account = state.user?.id
    const peer = !roomId && state.peer?.phase === 'new' ? state.peer.member : undefined
    const previous = state.gifSends[key]
    const retry = name === undefined
    const chosen = name ?? previous?.name
    if (!state.native || !state.online || !account || (!roomId && !peer) || !chosen
      || previous?.sending || (retry ? !previous?.attempt : Boolean(previous?.attempt))) return

    const createMessage = (target: string) => trackedCommand(target, 'message.gif.create', {
      name: chosen, messageId: crypto.randomUUID(), replyToMessageId: state.replies[target]?.id ?? null,
    })
    let attempt = previous?.attempt ?? (peer
      ? trackedCommand(null, 'room.create', { kind: 'direct', memberIds: [peer.userId] })
      : createMessage(roomId))
    const current = () => get().user?.id === account
    const update = (next?: GifSend) => {
      if (current()) set(({ gifSends }) => ({ gifSends: { ...gifSends, [key]: next } }))
    }
    update({ name: chosen, attempt, sending: true })
    try {
      let receipt = await nativeChat.track(attempt, retry)
      if (!current()) return
      if (attempt.kind === 'room.create' && receipt?.outcome === 'committed' && receipt.roomId) {
        const target = receipt.roomId
        // The room inventory can arrive just after the room-creation ACK.
        const targetReady = () => get().online && get().rooms.some(({ id }) => id === target)
        if (!targetReady()) {
          await new Promise<void>((resolve) => {
            const finish = () => { clearTimeout(timer); unsubscribe(); resolve() }
            const unsubscribe = useChat.subscribe(() => {
              if (!current() || targetReady()) finish()
            })
            const timer = window.setTimeout(finish, 2500)
          })
        }
        if (!current()) return
        if (!targetReady()) throw new Error('대화방 동기화 후 다시 시도해 주세요.')
        attempt = createMessage(target)
        update({ name: chosen, attempt, sending: true })
        receipt = await nativeChat.track(attempt, false)
      }
      if (!current()) return
      if (receipt?.outcome === 'rejected') {
        update({ name: chosen, error: 'GIF 전송이 거부되었습니다. ' + (receipt.error?.code ?? '') })
        return
      }
      const target = receipt?.roomId
      if (receipt?.outcome !== 'committed' || !target || attempt.kind !== 'message.gif.create') {
        update({ name: chosen, attempt, error: 'GIF 전송 결과를 확인하지 못했습니다.' })
        return
      }
      update()
      const selected = get()
      if (peer) {
        const draft = selected.directDrafts[peer.userId]?.text
        if (draft && selected.drafts[target] === undefined) {
          selected.draft(target, draft)
          setDirectDraft(peer.userId, { text: '' })
        }
        if (!selected.roomId && selected.peer?.member.userId === peer.userId) await showPeerRoom(peer, target, true)
      } else if (selected.roomId === target && selected.generation === state.generation) {
        if (selected.historical) void selected.select(target, selected.peer?.phase === 'room' ? selected.peer : null)
        set({ bottomTarget: { messageId: attempt.data.messageId as string, waitForAttachments: true } })
      }
    } catch (cause) {
      update({ name: chosen, attempt, error: errorMessage(cause) })
    }
  },
  async loadOlder() {
    const { roomId, generation, before, loadingOlder, native, online } = get()
    if (before === null || loadingOlder) return
    set({ loadingOlder: true, error: '' })
    try {
      const page = await messenger.messages(roomId, before)
      if (get().generation !== generation) return
      const current = get()
      const window = mergePage(current, page.items)
      const pageStart = String(page.items[0]?.position ?? before)
      const verify = native && (!online || online !== current.online || oldestMessageSeq(window.rows) !== pageStart)
      set({ ...window, before: verify ? null : page.before, loadingOlder: false })
      if (verify) void confirmOlder()
    } catch (error) {
      const current = get()
      if (current.generation === generation) {
        set({ loadingOlder: false, error: errorMessage(error) })
        if (native && (online !== current.online || oldestMessageSeq(current.rows) !== String(before))) void confirmOlder()
      }
    }
  },
  async loadNewer() {
    const {after,roomId,generation,loadingOlder} = get()
    if (!after || loadingOlder) return
    set({ loadingOlder: true, error: '' })
    try {
      const page = await nativeChat.newer(roomId, after)
      if (get().generation !== generation) return
      set((state) => ({ rows: merge(state.rows,page.items), after: page.after, loadingOlder: false }))
    } catch (error) {
      if (get().generation === generation) set({ loadingOlder: false, error: errorMessage(error) })
    }
  },
  update(update) {
    if (update.kind === 'connection') {
      if (!get().native) set({ online: update.online })
    } else if (update.kind === 'resumed') {
      if (get().native) void get().refresh()
      else void get().initialize()
    } else if (update.kind === 'notice') {
      set({ notice: update.notice })
    } else if (update.kind === 'reaction' || update.kind === 'poll') {
      if (update.roomId !== get().roomId) return
      const key = update.kind + ':' + update.targetMessageId
      set(({ changes }) => ({
        changes: { ...changes, [key]: (changes[key] ?? 0) + 1 },
      }))
    } else {
      const state = get()
      const { roomId, user, before, rows, unread, historical, changes } = state
      const message = update.message
      if (message.roomId === roomId) {
        const key = 'message:' + message.id
        const visible = historical
          ? rows.some((row) => row.id === message.id)
          : before === null || BigInt(message.position) >= BigInt(before)
        set({
          ...latestMessages(state, [message]),
          changes: { ...changes, [key]: (changes[key] ?? 0) + 1 },
          rows: visible ? merge(rows, [message]) : rows,
        })
      } else if (user && message.senderId !== user.id) {
        set({
          unread: {
            ...unread,
            [message.roomId]: (unread[message.roomId] ?? 0) + 1,
          },
        })
      }
    }
  },
  draft(roomId, text, selected) {
    set((state) => {
      let ranges = adjustMentions(
        state.drafts[roomId] ?? '',
        text,
        state.draftMentions[roomId] ?? noMentions,
      )
      if (selected) {
        ranges = ranges
          .filter(
            (range) =>
              range.end <= selected.start || range.start >= selected.end,
          )
          .concat(selected)
          .sort((a, b) => a.start - b.start)
      }
      return {
        drafts: { ...state.drafts, [roomId]: text },
        draftMentions: { ...state.draftMentions, [roomId]: ranges },
      }
    })
  },
  reply(roomId, target) {
    set((state) => ({ replies: { ...state.replies, [roomId]: target } }))
  },
  async goToMessage(roomId, id, { stillActive = () => true, takeFocus, searchTerm } = {}) {
    if (get().roomId !== roomId || !stillActive()) return false
    const { generation, rows } = get()
    if (rows.some((row) => row.id === id)) {
      const focus = takeFocus?.()
      set((state) => ({ highlight: { id, focus, searchTerm }, bottomTarget: null,
        browsingSince: state.browsingSince ?? state.arrivals }))
      return true
    }
    const target = get().native ? null : await messenger.message(roomId, id)
    if ((!get().native && !target) || get().generation !== generation) return false
    const page = get().native ? await nativeChat.context(roomId,id) : await messenger.messages(roomId, Number(target!.position) + 1)
    if (
      get().generation !== generation ||
      !stillActive() ||
      !page.items.some((row) => row.id === id)
    )
      return false
    set({
      generation: generation + 1,
      rows: page.items,
      before: page.before,
      after: page.after ?? null,
      firstIndex: 1000000,
      loadingOlder: false,
      loading: false,
      historical: true,
      browsingSince: get().browsingSince ?? get().arrivals,
      highlight: { id, focus: takeFocus?.(), searchTerm },
      bottomTarget: null,
    })
    return true
  },
  async send(roomId, text) {
    const stateBeforeSend = get()
    const target = stateBeforeSend.replies[roomId]
    const ranges = stateBeforeSend.draftMentions[roomId] ?? noMentions
    const pending = await messenger.send(
      roomId,
      text,
      target?.id ?? null,
      wireMentions(text, ranges),
    )
    const state = get()
    if (state.roomId === roomId) {
      if (state.historical && state.generation === stateBeforeSend.generation)
        void state.select(roomId, state.peer?.phase === 'room' ? state.peer : null)
      if (!get().historical) {
        set({ rows: merge(get().rows, [pending]),
          ...(state.generation === stateBeforeSend.generation ? { bottomTarget: { messageId: pending.id } } : {}) })
      }
    }
    if (state.drafts[roomId] === text) state.draft(roomId, '')
    if (state.replies[roomId] === target) state.reply(roomId)
  },
  async createRelayPoll(roomId, title, options) {
    const pending = await messenger.createRelayPoll(roomId, title, options)
    const state = get()
    if (state.roomId !== roomId) return
    if (state.historical) void state.select(roomId, state.peer?.phase === 'room' ? state.peer : null)
    else set({ rows: merge(state.rows, [pending]), bottomTarget: { messageId: pending.id } })
  },
}))
