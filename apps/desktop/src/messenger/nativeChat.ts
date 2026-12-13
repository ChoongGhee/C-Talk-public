import { invoke } from '@tauri-apps/api/core'
import { loggedInvoke } from '../diagnostics'
import type { Member, Mention, Message, NetworkUpdate, PollSnapshot, ReactionSummary } from './bridge'
import type { DirectorySnapshot } from './MemberDirectory'
import { historyFormats, type HistoryFormat } from './historyFiles'
import type { MessageAttachment } from './attachmentTransfer'

export type RoomPreview = {
  roomId: string
  peerUserId: string | null
  peerName: string | null
  latestMessage: { createdAt: string; editedAt?: string | null; kind: 'text' | 'poll' | 'deleted'; text: string | null } | null
}

type Poll = { title: string; options: { optionId: string; label: string }[]; votes: { userId: string; optionId: string }[]
  anonymous?: boolean; multiple?: boolean; participantCount?: number; counts?: Record<string, number>; closedEventSeq: string | null }
type ServerMessage = {
  messageId: string; messageSeq: string; roomId: string; senderId: string
  kind: 'text' | 'poll' | 'deleted'; text: string | null; createdAt: string; editedAt: string | null
  system?: boolean
  importedByline?: { name: string; userId?: string; source?: HistoryFormat }
  replyToMessageId: string | null; mentions: Mention[]
  reactions: { reactionId: string; userIds: string[] }[]; poll: Poll | null
  attachments?: MessageAttachment[]
}
export type ThreadTarget = { kind: 'announcement'; id: string }
export type ThreadPage = {
  roomId: string; membershipId: string; asOfEventSeq: string
  thread: { threadId: string; target: ThreadTarget; headSeq: string; messageCount: string }
  lastReadSeq: string; nextBefore: string | null
  messages: {
    messageId: string; seq: string; senderId: string; senderName: string; text: string | null
    createdAt: string; editedAt: string | null; deletedAt: string | null
  }[]
}
type WireBody = { kind: string; data: Record<string, unknown> }
type InteractionKind = 'poll.choice.set' | 'reaction.set' | 'poll.vote' | 'poll.close'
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
const interactionsInFlight = new Set<string>()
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
    senderId: view.importedByline ? view.importedByline.userId ?? null : view.senderId,
    senderName: view.importedByline
      ? names.get(view.roomId)?.find((m) => m.id === view.importedByline?.userId)?.name
        ?? (view.importedByline.userId && session?.user?.userId === view.importedByline.userId
          ? session.user.displayName : view.importedByline.name)
      : name(view.roomId, view.senderId),
    text: view.kind === 'deleted' ? '삭제된 메시지' : view.text ?? view.poll?.title ?? '',
    sentAt: Date.parse(view.createdAt), delivery: 'sent', replyTo: view.replyToMessageId,
    editedAt: view.editedAt,
    mentions: view.mentions, isPoll: view.kind === 'poll', deleted: view.kind === 'deleted',
    system: view.system,
    attachments: view.attachments,
    imported: view.importedByline && (view.importedByline.source && historyFormats[view.importedByline.source] || '가져온 이력'),
    view: JSON.stringify([view.reactions, view.poll, view.mentions, view.importedByline, view.editedAt, view.attachments]),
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
    text: data.text as string, sentAt: Date.parse(entry.createdAt),
    delivery: entry.delivery, replyTo: data.replyToMessageId as string | null ?? null,
    mentions: data.mentions as Mention[] ?? [], isPoll: false,
  }
}
function page(view: ServerPage) {
  return { items: view.messages.map(message), before: view.nextBeforeMessageSeq, after: view.nextAfterMessageSeq }
}
const sendCommand = (roomId: string | null, kind: string, data: Record<string, unknown>) =>
  loggedInvoke<Pending>('native_command', { roomId, body: { kind, data } })

const isPollChange = (kind: string) => kind === 'poll.choice.set' || kind === 'poll.vote' || kind === 'poll.close'

async function submitInteraction(roomId: string, id: string, kind: InteractionKind, choice: string | null = null, active = false) {
  const userId = session?.user?.userId
  if (!userId) throw new Error('서버에 연결된 계정이 없습니다.')
  const reaction = kind === 'reaction.set'
  const key = [userId, roomId, id, reaction ? 'reaction:' + choice : 'poll'].join('/')
  if (interactionsInFlight.has(key)) return
  interactionsInFlight.add(key)
  try {
    const pending = (await invoke<Pending[]>('native_pending', { roomId })).find((entry) =>
      entry.userId === userId && entry.delivery !== 'failed' && entry.command.data.messageId === id
      && (reaction ? entry.command.kind === kind && entry.command.data.reactionId === choice : isPollChange(entry.command.kind)))
    if (pending?.delivery === 'sent') return
    if (pending && (pending.command.kind !== kind || (kind !== 'poll.close' && !reaction && pending.command.data.optionId !== choice))) {
      throw new Error('이전 투표 요청과 같은 동작을 다시 선택해 결과를 확인해 주세요.')
    }
    let command = pending?.command
    if (!command) {
      if (reaction) {
        const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
        if (!found) throw new Error('메시지를 찾을 수 없습니다.')
        const active = found.reactions.some((entry) => entry.reactionId === choice && entry.userIds.includes(userId))
        command = trackedCommand(roomId, kind, { messageId: id, reactionId: choice, active: !active })
      } else {
        command = trackedCommand(roomId, kind, kind === 'poll.choice.set' ? { messageId: id, optionId: choice, active }
          : kind === 'poll.vote' ? { messageId: id, optionId: choice } : { messageId: id })
      }
    }
    if (session?.user?.userId !== userId) throw new Error('로그인 계정이 변경되었습니다.')
    const receipt = await nativeChat.track(command, Boolean(pending))
    if (!receipt) throw new Error('요청 결과를 확인하지 못했습니다. 같은 동작을 다시 선택해 주세요.')
    if (receipt.outcome === 'rejected') {
      const message = reaction ? '반응을 변경하지 못했습니다.' : '투표를 변경하지 못했습니다.'
      throw new Error(message + (receipt.error ? ' ' + receipt.error.code : ''))
    }
    return reaction ? command.data.active === true : undefined
  } finally {
    interactionsInFlight.delete(key)
  }
}

export const nativeChat = {
  command: sendCommand,
  threadPage: (roomId: string, target: ThreadTarget, before: string | null = null, cached = false) =>
    invoke<ThreadPage | null>('native_thread_page', { roomId, target, before, cached }),
  track: (command: TrackedCommand, retry: boolean) =>
    loggedInvoke<Receipt | null>('native_tracked_command', { command, retry }),
  pendingPoll: async (roomId: string, title: string, labels: string[], anonymous: boolean, multiple: boolean) => {
    const entries = await invoke<Pending[]>('native_pending', { roomId })
    return entries.find(({ command, delivery }) => {
      if (delivery === 'failed' || command.kind !== (multiple ? 'poll.create.multiple' : anonymous ? 'poll.create.anonymous' : 'poll.create')
        || (multiple && command.data.anonymous !== anonymous)
        || command.data.title !== title) return false
      const options = command.data.options as Poll['options']
      return options.length === labels.length && options.every(({ label }, index) => label === labels[index])
    })?.command
  },
  cachedDirectory: () => invoke<DirectorySnapshot | null>('native_cached_directory'),
  directRoom: (peerUserId: string) => invoke<{ roomId: string } | null>('native_direct_room', { peerUserId }),
  roomPreviews: () => loggedInvoke<RoomPreview[]>('native_room_previews'),
  members: async (roomId: string) => {
    const members = await invoke<{ userId: string; displayName: string; roomRole: 'owner' | 'member' }[]>('native_members', { roomId })
    const view = members.map(({ userId, displayName, roomRole }) => ({ id: userId, name: displayName, roomRole }))
    names.set(roomId, view)
    return view
  },
  hasOlder: (roomId: string, before: string) => invoke<boolean>('has_older_messages', { roomId, before }),
  messages: async (roomId: string, before: number | string | null) => {
    if (before !== null && session?.phase === 'ready')
      return page(await invoke<ServerPage>('get_history_page', { roomId, before: String(before) }))
    const messages = await loggedInvoke<ServerMessage[]>('get_cached_messages', { roomId, before: before === null ? null : String(before) })
    let pending: Pending[] = []
    if (before === null) {
      pending = await invoke<Pending[]>('native_pending', { roomId })
      pendingByRoom.set(roomId, pending)
    }
    let start = 0
    const ordered = session?.rooms?.rooms.find((r) => r.roomId === roomId)?.importCount
    if (ordered) {
      // The newest 50 rows form the time-ordered snapshot. Older search windows can be disjoint.
      start = Math.max(0, messages.length - 50)
    } else if (before === null) {
      // The cache may also contain a separate window opened by history search.
      start = Math.max(0, messages.length - 1)
      while (start > 0 && BigInt(messages[start - 1].messageSeq) + 1n === BigInt(messages[start].messageSeq)) start -= 1
    }
    const items = messages.slice(start).map(message)
    if (before === null) {
      for (const entry of pending) {
        if (entry.command.kind === 'message.create'
          && !items.some((item) => item.id === entry.command.data.messageId)) items.push(optimistic(entry))
      }
    }
    return { items, before: null }
  },
  get: async (roomId: string, id: string) => {
    const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
    return found && message(found)
  },
  send: async (roomId: string, text: string, replyToMessageId: string | null, mentions: Mention[]) =>
    optimistic(await sendCommand(roomId, 'message.create', { messageId: crypto.randomUUID(), text, replyToMessageId, mentions, attachmentIds: [] })),
  reactions: async (roomId: string, id: string): Promise<ReactionSummary[]> => {
    const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
    return found?.reactions.map((entry) => ({
      reaction: entry.reactionId,
      members: entry.userIds.map((userId) => ({ id: userId, name: name(roomId, userId) })),
    })) ?? []
  },
  toggle: (roomId: string, id: string, reactionId: string) => submitInteraction(roomId, id, 'reaction.set', reactionId),
  vote: (roomId: string, id: string, optionId: string | null) => submitInteraction(roomId, id, 'poll.vote', optionId),
  setChoice: (roomId: string, id: string, option: string | null, active: boolean) =>
    submitInteraction(roomId, id, 'poll.choice.set', option, active),
  closePoll: (roomId: string, id: string) => submitInteraction(roomId, id, 'poll.close'),
  poll: async (roomId: string, id: string): Promise<PollSnapshot> => {
    const found = await invoke<ServerMessage | null>('native_message', { roomId, id })
    const poll = found?.poll
    if (!poll || (poll.multiple && poll.participantCount == null)) throw { message: '투표 정보를 불러올 수 없습니다.' }
    const own = session?.user?.userId
    const ready = session?.phase === 'ready'
    const selections = !poll.multiple ? undefined : poll.anonymous
      ? (ready ? await invoke<string[]>('native_own_poll_votes', { roomId, id }) : [])
      : poll.votes.filter((vote) => vote.userId === own).map((vote) => vote.optionId)
    const mine = poll.multiple ? null : poll.anonymous
      ? (ready ? await invoke<string | null>('native_own_poll_vote', { roomId, id }).catch(() => null) : null)
      : poll.votes.find((vote) => vote.userId === own)?.optionId ?? null
    return {
      multiple: poll.multiple, participantCount: poll.participantCount, selections,
      title: poll.title, closed: poll.closedEventSeq !== null, anonymous: poll.anonymous,
      options: poll.options.map(({ optionId, label }) => {
        const voters = poll.anonymous ? undefined : poll.votes.filter((vote) => vote.optionId === optionId)
          .map(({ userId }) => ({ id: userId, name: name(roomId, userId) }))
        return { id: optionId, label, voters, count: voters?.length ?? poll.counts?.[optionId] ?? 0 }
      }),
      mine,
      canVote: ready && poll.closedEventSeq === null,
      canClose: ready && found?.senderId === own && poll.closedEventSeq === null,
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
    entry.delivery === 'failed' && !entry.command.kind.startsWith('thread.') && entry.command.kind !== 'message.create' && entry.command.kind !== 'poll.create'
    && entry.command.kind !== 'poll.create.multiple' && entry.command.kind !== 'poll.create.anonymous' && entry.command.kind !== 'reaction.set' && !isPollChange(entry.command.kind)),
}
