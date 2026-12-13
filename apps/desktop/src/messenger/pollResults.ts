import type { PollSnapshot } from './bridge'

export function pollTotals(poll: PollSnapshot) {
  const selections = poll.options.reduce((sum, option) => sum + option.count, 0)
  const participants = poll.multiple ? poll.participantCount : selections
  if (participants == null) throw new Error('투표 참여 인원을 확인할 수 없습니다.')
  return { participants, selections }
}

export function copyPollText(poll: PollSnapshot) {
  const { participants, selections } = pollTotals(poll)
  const lines = ['[투표] ' + poll.title]
  for (const option of poll.options) {
    lines.push('', '- ' + option.label + ': ' + option.count + '표')
    if (!poll.anonymous && option.voters?.length) {
      lines.push('  ' + option.voters.map((voter) => voter.name).join(', '))
    }
  }
  lines.push('', '총 투표 참여 인원: ' + participants + '명')
  if (poll.multiple) lines.push('총 선택 수: ' + selections + '회')
  return lines.join('\n')
}
