import { strict as assert } from 'node:assert'
import { test } from 'node:test'
import { isEmojiOnly } from '../src/messenger/emojiText.ts'

test('recognizes emoji sequences as whole graphemes', () => {
  for (const text of ['🚀', '❤️', '🇰🇷', '1️⃣', '2\u20e3', '👍🏽', '👨‍👩‍👧‍👦', '🏳️‍🌈', ' 😀\n👍🏽 🇰🇷 ']) {
    assert.equal(isEmojiOnly(text), true, JSON.stringify(text))
  }
})

test('preserves text, plain symbols, and incomplete emoji sequences', () => {
  for (const text of ['', ' \n\t', '한글 😊', 'https://example.invalid/🚀', '#*123', '©', '☕︎', '🇰',
    '😀‍😃', '\uFE0F', '😀\u200D', '😀🏽', '🚀\u0301', '🚀.']) {
    assert.equal(isEmojiOnly(text), false, JSON.stringify(text))
  }
})
