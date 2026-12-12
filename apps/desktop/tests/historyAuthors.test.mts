import { strict as assert } from 'node:assert'
import { test } from 'node:test'
import { suggestHistoryAuthors, type HistoryPreview } from '../src/messenger/historyFiles.ts'
import type { DirectoryMember } from '../src/messenger/MemberDirectory.tsx'

function member(userId: string, displayName: string, email: string | null = null): DirectoryMember {
  return { userId, displayName, role: 'USER', profile: { email, organizationId: null, jobGrade: null, position: null, bio: null } }
}

test('matches unique names and keeps ambiguous or unmatched authors unlinked', () => {
  const preview: HistoryPreview = {
    document: { schemaVersion: 1, format: 'hiworks_txt', roomName: 'fixture', messages: [], authors: [
      { key: 'own', name: ' 한나 ' },
      { key: 'ambiguous', name: '동명이인' },
      { key: 'one', name: '두 원본' },
      { key: 'two', name: '두 원본' },
      { key: 'missing', name: '이전 사용자' },
      { key: 'explicit', name: '동명이인', userId: 'peer-1' },
      { key: 'hint', name: '동명이인' },
    ] },
    hints: new Map([['own', 'old@example.test'], ['hint', 'second@example.test']]), skipped: 0, attachments: 0, fileSha256: '',
  }
  const suggestions = suggestHistoryAuthors(preview, [member('self', '한나'), member('peer-1', '동명이인'),
    member('peer-2', '동명이인', 'second@example.test'), member('peer-3', '두 원본')])
  assert.deepEqual([...suggestions], [['own', 'self'], ['explicit', 'peer-1'], ['hint', 'peer-2']])
})
