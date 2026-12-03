import { invoke } from '@tauri-apps/api/core'
import { loggedInvoke } from '../diagnostics'
import type { Member, Mention, Message, NetworkUpdate, PollSnapshot, ReactionSummary } from './bridge'
import type { DirectorySnapshot } from './MemberDirectory'
import { historyFormats, type HistoryFormat } from './historyFiles'

export type RoomPreview = {
  roomId: string
  peerUserId: string | null
  peerName: string | null
  latestMessage: { createdAt: string; kind: 'text' | 'poll' | 'deleted'; text: string | null } | null
}

type Poll = { title: string; options: { optionId: string; label: string }[]; votes: { userId: string; optionId: string }[]; closedEventSeq: string | null }
type ServerMessage = {
  messageId: string; messageSeq: string; roomId: string; senderId: string
  kind: 'text' | 'poll' | 'deleted'; text: string | null; createdAt: string; editedAt: string | null
  system?: boolean
  importedByline?: { name: string; userId?: string; source?: HistoryFormat }
  replyToMessageId: string | null; mentions: Mention[]
  reactions: { reactionId: string; userIds: string[] }[]; poll: Poll | null
}
type WireBody = { kind: string; data: Record<string, unknown> }
export type TrackedCommand = WireBody & { commandId: string; roomId: string | null }
type Receipt = { roomId: string | null; outcome: 'committed' | 'rejected'; error: { code: string } | null }
export const trackedCommand = (roomId: string | null, kind: string, data: Record<string, unknown>): TrackedCommand =>
  ({ roomId, commandId: crypto.randomUUID(), kind, data })
export type Pending = {
  command: WireBody & { commandId: string; roomId: string | null }
  userId: string
  createdAt: string
  delivery: Message['delivery']
  receipt: { messageSeq: string | null; eventId: string | null; error: { code: string } | null } | null
}
type ServerPage = {
  messages: ServerMessage[]
  nextBeforeMessageSeq: string | null
  nextAfterMessageSeq: string | null
}
export type SearchResults = {
  hits: { messageId: string; messageSeq: string; senderId: string; senderName?: string | null;
    createdAt: string; snippet: string }[]
  nextBeforeMessageSeq: string | null
}

let session: NetworkUpdate['snapshot'] = null
const names = new Map<string, Member[]>()
const pendingByRoom = new Map<string, Pending[]>()
export function updateNativeSession(next: NetworkUpdate['snapshot']) {
  if (!next?.user || next.user.userId !== session?.user?.userId) {
    names.clear()
    pendingByRoom.clear()
  } else {
    for (const room of names.keys()) if (!next.rooms?.rooms.some((entry) => entry.roomId === room)) names.delete(room)
    for (const room of pendingByRoom.keys()) if (!next.rooms?.rooms.some((entry) => entry.roomId === room)) pendingByRoom.delete(room)
  }
  session = next
}
function name(roomId: string, userId: string) {
  return names.get(roomId)?.find((member) => member.id === userId)?.name
    ?? (session?.user?.userId === userId ? session.user.displayName : '이전 참여자')
}
function message(view: ServerMessage): Message {
  return {
    id: view.messageId, eventId: '', roomId: view.roomId, position: view.messageSeq,
    senderId: view.importedByline?.userId ?? view.senderId,
    senderName: view.importedByline?.name ?? name(view.roomId, view.senderId),
    text: view.kind === 'deleted' ? '삭제된 메시지' : view.text ?? view.poll?.title ?? '',
    sentAt: Date.parse(view.createdAt), delivery: 'sent', replyTo: view.replyToMessageId,
    editedAt: view.editedAt,
    mentions: view.mentions, isPoll: view.kind === 'poll', deleted: view.kind === 'deleted',
    system: view.system,
    imported: view.importedByline && (view.importedByline.source && historyFormats[view.importedByline.source] || '가져온 이력'),
    view: JSON.stringify([view.reactions,view.poll,view.mentions,view.importedByline,view.editedAt,pendingByRoom.get(view.roomId)?.filter((item) => item.command.data.messageId === view.messageId)]),
  }
}
function optimistic(entry: Pending): Message {
  const { command, userId, receipt } = entry
  const { data } = command
  const roomId = command.roomId!
  return {
    id: data.messageId as string, eventId: receipt?.eventId ?? command.commandId,
    roomId, position: receipt?.messageSeq ?? '9223372036854775808',
    senderId: userId, senderName: name(roomId, userId),
    text: (data.text ?? data.title) as string, sentAt: Date.parse(entry.createdAt),
    delivery: entry.delivery, replyTo: data.replyToMessageId as string | null ?? null,
    mentions: data.mentions as Mention[] ?? [], isPoll: command.kind === 'poll.create',
  }
}
function findPending(roomId: string, id: string, kind: string) {
  return pendingByRoom.get(roomId)?.filter((entry) =>
    entry.command.kind === kind && entry.command.data.messageId === id) ?? []
}
function page(view: ServerPage) {
  return { items: view.messages.map(message), before: view.nextBeforeMessageSeq, after: view.nextAfterMessageSeq }
}
const sendCommand = (roomId: string | null, kind: string, data: Record<string, unknown>) =>
  loggedInvoke<Pending>('native_command', { roomId, body: { kind, data } })

export const nativeChat = {
  command: sendCommand,
  track: (command: TrackedCommand, retry: boolean) =>
    loggedInvoke<Receipt | null>('native_tracked_command', { command, retry }),
  cachedDirectory: () => invoke<DirectorySnapshot | null>('native_cached_directory'),
  directRoom: (peerUserId: string) => invoke<{ roomId: string } | null>('native_direct_room', { peerUserId }),
  roomPreviews: () => loggedInvoke<RoomPreview[]>('native_room_previews'),
  members: async (roomId: string) => {
    const members = await invoke<{ userId: string; displayName: string; roomRole: 'owner' | 'member' }[]>('native_members', { roomId })
    const view = members.map(({ userId, displayName, roomRole }) => ({ id: userId, name: displayName, roomRole }))
    names.set(roomId, view)
    return view
  },
  messages: async (roomId: string, before: number | string | null) => {
    if (before !== null && session?.phase === 'ready')
      return page(await invoke<ServerPage>('get_history_page', { roomId, before: String(before) }))
    const messages = await loggedInvoke<ServerMessage[]>('get_cached_messages', { roomId, before: before === null ? null : String(before) })
    let pending: Pending[] = []
    const first = messages[0]?.messageSeq
    if (before === null) {
      pending = await invoke<Pending[]>('native_pending', { roomId })
      pendingByRoom.set(roomId, pending)
    }
    const items = messages.map(message)
    if (before === null) {
      for (const entry of pending) {
        if ((entry.command.kind === 'message.create' || entry.command.kind === 'poll.create')
          && !items.some((item) => item.id === entry.command.data.messageId)) items.push(optimistic(entry))
      }
    }
    return { items, before: first && first !== '1' ? first : null }
  },
  get: async (roomId: string, id: string) => {
    const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
    return found && message(found)
  },
  send: async (roomId: string, text: string, replyToMessageId: string | null, mentions: Mention[]) =>
    optimistic(await sendCommand(roomId, 'message.create', { messageId: crypto.randomUUID(), text, replyToMessageId, mentions, attachmentIds: [] })),
  createPoll: async (roomId: string, title: string, options: string[]) =>
    optimistic(await sendCommand(roomId, 'poll.create', {
      messageId: crypto.randomUUID(), title, options: options.map((label) => ({ optionId: crypto.randomUUID(), label })),
    })),
  reactions: async (roomId: string, id: string): Promise<ReactionSummary[]> => {
    const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
    const groups = new Map(found?.reactions.map((entry) => [entry.reactionId, {
      reaction: entry.reactionId, members: entry.userIds.map((id) => ({ id, name: name(roomId, id) })), ownDelivery: null as ReactionSummary['ownDelivery'],
    }]))
    for (const change of findPending(roomId, id, 'reaction.set')) {
      const { reactionId, active } = change.command.data as { reactionId: string; active: boolean }
      const group = groups.get(reactionId) ?? { reaction: reactionId, members: [], ownDelivery: null }
      group.ownDelivery = change.delivery === 'failed' ? 'failed' : 'pending'
      if (change.delivery !== 'failed') {
        group.members = group.members.filter((member) => member.id !== change.userId)
        if (active) group.members.push({ id: change.userId, name: name(roomId, change.userId) })
      }
      groups.set(reactionId, group)
    }
    return Array.from(groups.values())
  },
  toggle: async (roomId: string, id: string, reactionId: string) => {
    const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
    const own = session?.user?.userId
    const pending = findPending(roomId,id,'reaction.set').reverse().find((entry) => entry.delivery !== 'failed' && entry.command.data.reactionId === reactionId)
    const active = pending ? Boolean(pending.command.data.active) : Boolean(own && found?.reactions.some((entry) => entry.reactionId === reactionId && entry.userIds.includes(own)))
    return (await sendCommand(roomId, 'reaction.set', { messageId: id, reactionId, active: !active })).command.commandId
  },
  poll: async (roomId: string, id: string): Promise<PollSnapshot> => {
    const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
    const pendingPoll = findPending(roomId, id, 'poll.create').at(-1)
    const poll = found?.poll ?? (pendingPoll ? {
      title: pendingPoll.command.data.title as string,
      options: pendingPoll.command.data.options as Poll['options'],
      votes: [], closedEventSeq: null,
    } : null)
    if (!poll) throw { message: '투표 정보를 불러올 수 없습니다.' }
    const own = session?.user?.userId
    const pending = (pendingByRoom.get(roomId) ?? []).slice().reverse().find((entry) =>
      entry.command.data.messageId === id && (entry.command.kind === 'poll.vote' || entry.command.kind === 'poll.close'))
    return {
      title: poll.title, closed: poll.closedEventSeq !== null,
      options: poll.options.map(({ optionId, label }) => ({ id: optionId, label, count: poll.votes.filter((vote) => vote.optionId === optionId).length })),
      mine: poll.votes.find((vote) => vote.userId === own)?.optionId ?? null,
      canVote: session?.phase === 'ready' && Boolean(found) && poll.closedEventSeq === null,
      canClose: session?.phase === 'ready' && found?.senderId === own && poll.closedEventSeq === null,
      ownDelivery: pending ? pending.delivery === 'failed' ? 'failed' : 'pending' : null,
    }
  },
  search: (roomId: string, text: string, before: string | null) =>
    invoke<SearchResults>('native_search', { roomId, text, before }),
  context: async (roomId: string, id: string) =>
    page(await invoke<ServerPage>('native_context', { roomId, id })),
  newer: async (roomId: string, after: string) =>
    page(await invoke<ServerPage>('native_newer', { roomId, after })),
  directory: () => invoke<{ userId: string; displayName: string }[]>('native_directory'),
  failures: (roomId: string) => (pendingByRoom.get(roomId) ?? []).filter((entry) =>
    entry.delivery === 'failed' && entry.command.kind !== 'message.create' && entry.command.kind !== 'poll.create'),
}
