import { Channel, invoke, isTauri } from '@tauri-apps/api/core'
import { nativeChat } from './nativeChat'
import { loggedInvoke } from '../diagnostics'
import type { MessageAttachment } from './attachmentTransfer'

let native = false
export function enableNativeBridge() { native = true }

export type Room = {
  id: string
  name: string
  description: string
  memberCount: number
  kind?: 'direct' | 'group'
  selfChat?: boolean
  archived?: boolean
  announcement?: { text: string | null; announcementId?: string; managed?: boolean }
  cover?: { jpeg: string | null }
  multiplePolls?: boolean
  everyoneMentions?: boolean
  importCount?: number
  headEventSeq?: string
  headMessageSeq?: string
  lastReadMessageSeq?: string
  memberReads?: MemberReadCursor[] | null
}
export type MemberReadCursor = { userId: string; membershipId: string; lastReadMessageSeq: string }
export type Member = { id: string; name: string; roomRole?: 'owner' | 'member' }
export type Mention = { userId: string; start: number; end: number }
export const everyoneMentionId = '00000000-0000-0000-0000-000000000000'
export type Message = {
  position: number | string
  id: string
  eventId: string
  roomId: string
  senderId: string | null
  senderName: string
  text: string
  sentAt: number
  editedAt?: string | null
  delivery: 'pending' | 'unknown' | 'sent' | 'failed'
  replyTo: string | null
  mentions: Mention[]
  isPoll: boolean
  deleted?: boolean
  system?: boolean
  imported?: string
  attachments?: MessageAttachment[]
  view?: string
}
export type PollSnapshot = {
  title: string
  anonymous?: boolean
  multiple?: boolean
  participantCount?: number
  selections?: string[]
  options: { id: string; label: string; count: number; voters?: { id: string; name: string }[] }[]
  mine: string | null
  closed: boolean
  canVote: boolean
  canClose: boolean
}
export type Notice = {
  eventId: string
  roomId: string
  senderName: string
  text: string
  category: 'message' | 'mention' | 'reply'
}
export type ReactionSummary = {
  reaction: string
  members: Member[]
}
export type Session = {
  user: Member | null
  online: boolean
}
export type NetworkUpdate = {
  kind: 'network'
  configurationError: string | null
  snapshot: {
    phase: 'signed_out' | 'connecting' | 'ready' | 'reconnecting' | 'ended' | 'blocked'
    certificateChanged?: boolean
    user: { userId: string; displayName: string; role: 'USER' | 'ADMIN' } | null
    rooms: { rooms: { roomId: string; name: string; kind: 'direct' | 'group'; selfChat?: boolean; archived: boolean; importCount?: number; headEventSeq: string; headMessageSeq: string; unreadCount: number; readState: { membershipId: string; lastReadMessageSeq: string };
      memberReads?: MemberReadCursor[] | null; announcement?: Room['announcement']; cover?: Room['cover']; everyoneMentions?: boolean; multiplePolls?: boolean }[] } | null
    reason: string | null
    cacheRevision: number
    directoryRevision: number
    onlineUserIds?: string[]
    awayUserIds?: string[]
  } | null
}
type Page = { items: Message[]; before: number | string | null; after?: string | null }
export type Update =
  | { kind: 'message'; message: Message }
  | { kind: 'reaction'; roomId: string; targetMessageId: string }
  | { kind: 'poll'; roomId: string; targetMessageId: string }
  | { kind: 'notice'; notice: Notice }
  | { kind: 'connection'; online: boolean }
  | { kind: 'resumed' }

export type OpenMessageUpdate = { kind: 'open_message'; roomId: string; messageId: string | null }
type DesktopUpdate = Update | NetworkUpdate | OpenMessageUpdate | { kind: 'client_update'; version: string | null }

export const messenger = {
  available: isTauri,
  checkServer: () => loggedInvoke<void>('check_server', {}, 'check_server_clicked'),
  login: (account: string, password: string) =>
    loggedInvoke<void>('login', { account, password }, 'login_clicked', true),
  changeInitialPassword: (login: string, currentPassword: string, newPassword: string) =>
    loggedInvoke<void>('change_initial_password', { request: { login, currentPassword, newPassword } }),
  logout: () => loggedInvoke<void>('logout', {}, 'logout_clicked'),
  session: () => invoke<Session>('get_session'),
  rooms: () => invoke<Room[]>('get_rooms'),
  members: (roomId: string) => native ? nativeChat.members(roomId) : invoke<Member[]>('get_room_members', { roomId }),
  messages: (roomId: string, before: number | string | null = null): Promise<Page> => native
    ? nativeChat.messages(roomId, before) : invoke<Page>('get_messages', { roomId, before, limit: 50 }),
  message: (roomId: string, id: string) =>
    native ? nativeChat.get(roomId, id) : invoke<Message | null>('get_message', { roomId, id }),
  reactions: (roomId: string, id: string) =>
    native ? nativeChat.reactions(roomId,id) : invoke<ReactionSummary[]>('get_reactions', { roomId, id }),
  toggleReaction: (roomId: string, id: string, reaction: string) =>
    native ? nativeChat.toggle(roomId,id,reaction) : invoke<string>('toggle_reaction', { roomId, id, reaction }),
  createRelayPoll: (roomId: string, title: string, options: string[]) =>
    invoke<Message>('create_poll', { roomId, title, options }),
  poll: (roomId: string, id: string) =>
    native ? nativeChat.poll(roomId,id) : invoke<PollSnapshot>('get_poll', { roomId, id }),
  vote: (roomId: string, id: string, optionId: string | null) =>
    native ? nativeChat.vote(roomId, id, optionId) : invoke<string>('vote_poll', { roomId, id, optionId }),
  closePoll: (roomId: string, id: string) =>
    native ? nativeChat.closePoll(roomId, id) : invoke<string>('close_poll', { roomId, id }),
  send: (
    roomId: string,
    text: string,
    replyTo: string | null,
    mentions: Mention[],
  ) => native ? nativeChat.send(roomId,text,replyTo,mentions) : invoke<Message>('send_message', { roomId, text, replyTo, mentions }),
  subscribe(callback: (update: DesktopUpdate) => void) {
    const token = crypto.randomUUID()
    const channel = new Channel<DesktopUpdate>(callback)
    const ready = loggedInvoke('subscribe_updates', { token, channel })
    return {
      ready,
      close() {
        channel.onmessage = () => {}
        void ready
          .then(() => invoke('unsubscribe_updates', { token }))
          .catch(() => {})
      },
    }
  },
}

export function errorMessage(error: unknown) {
  if (
    error &&
    typeof error === 'object' &&
    'message' in error &&
    typeof error.message === 'string'
  )
    return error.message
  return '메신저에서 요청을 처리하지 못했습니다.'
}
