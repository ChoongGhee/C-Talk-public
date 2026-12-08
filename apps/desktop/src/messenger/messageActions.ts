import { trace } from '../diagnostics'
import type { Message } from './bridge'
import { useChat } from './store'

export const canRespondToMessage = (message: Message, native: boolean) =>
  !message.deleted && (!native || message.delivery === 'sent')
  && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(message.id)

export function replyToMessage(message: Message) {
  trace('reply_selected')
  useChat.getState().reply(message.roomId, message)
}
