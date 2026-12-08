import type { MemberReadCursor, Message } from './bridge'
import { PeopleList, PeoplePopover } from './PeoplePopover'
import { useChat } from './store'

type ReceiptMessage = Pick<Message, 'roomId' | 'position'> & { senderId: string }

export function readParticipants(cursors: MemberReadCursor[], senderId: string, position: Message['position']) {
  const sequence = BigInt(position)
  const unread: MemberReadCursor[] = []
  let readCount = 0
  for (const cursor of cursors) {
    if (cursor.userId === senderId) continue
    if (BigInt(cursor.lastReadMessageSeq) < sequence) unread.push(cursor)
    else readCount += 1
  }
  return { unread, readCount }
}

function ReceiptDetails({ roomId, position, senderId }: ReceiptMessage) {
  const members = useChat((state) => state.roomId === roomId ? state.members : undefined)
  const cursors = useChat((state) => state.rooms.find((room) => room.id === roomId)?.memberReads)
  if (!cursors) return null
  const { readCount, unread } = readParticipants(cursors, senderId, position)
  return <>
    <p>읽은 사람 <strong>{readCount}명</strong></p>
    <strong>읽지 않은 사람</strong>
    {unread.length ? <PeopleList members={unread.map(({ userId }) =>
      members?.find(({ id }) => id === userId) ?? { id: userId, name: '이름을 확인할 수 없는 참여자' })} />
      : <p>모두 읽었습니다.</p>}
  </>
}

export function ReadReceipt({ label, ...message }: ReceiptMessage & { label: string | number }) {
  return <PeoplePopover className="read-receipt" label="읽지 않은 사람" button={{
    className: 'message-read',
    'data-read-status': label,
    'aria-label': typeof label === 'number' ? '읽지 않은 참여자 ' + label + '명' : label,
    children: label,
  }}>
    <ReceiptDetails {...message} />
  </PeoplePopover>
}
