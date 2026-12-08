import { strict as assert } from 'node:assert'
import { test } from 'node:test'
import { searchMatches } from '../src/messenger/searchMatches.ts'

const highlighted = (text: string, query: string) =>
  searchMatches(text, query).map(({ start, end }) => text.slice(start, end))

test('finds all literal matches and preserves the displayed text', () => {
  assert.deepEqual(highlighted('앞 #Ctalk(한글)% / #ctalk(한글)% 끝', '#ctalk(한글)%'),
    ['#Ctalk(한글)%', '#ctalk(한글)%'])
  assert.deepEqual(highlighted('prefix 한 and 한', '한'), ['한', '한'])
  assert.deepEqual(highlighted('İ😀 한글 İ', '한글'), ['한글'])
  assert.deepEqual(highlighted('ος ΟΣ', 'ος'), ['ος', 'ΟΣ'])
  assert.deepEqual(highlighted('👍🏽👍🏽', '👍🏽'), ['👍🏽', '👍🏽'])
  assert.deepEqual(highlighted('banana', 'ana'), ['anana'])
  assert.deepEqual(highlighted('plain text', ' '), [])
  assert.deepEqual(highlighted('plain text', '.*'), [])
})
