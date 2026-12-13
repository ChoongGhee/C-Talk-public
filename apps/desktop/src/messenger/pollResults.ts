import type { PollSnapshot } from './bridge'

export function pollTotals(poll: PollSnapshot) {
  const selections = poll.options.reduce((sum, option) => sum + option.count, 0)
  const participants = poll.multiple ? poll.participantCount : selections
  if (participants == null) throw new Error('투표 참여 인원을 확인할 수 없습니다.')
  return { participants, selections }
}
