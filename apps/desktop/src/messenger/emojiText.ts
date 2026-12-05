function createEmojiMatcher() {
  try {
    return {
      segmenter: new Intl.Segmenter(undefined, { granularity: 'grapheme' }),
      // Include keycaps from clients that omit the emoji presentation selector.
      emoji: new RegExp('^(?:\\p{RGI_Emoji}|[#*0-9]\\u20E3)$', 'v'),
    }
  } catch {
    return null
  }
}

const matcher = createEmojiMatcher()

export function isEmojiOnly(text: string) {
  const content = text.trim()
  if (!matcher || !content) return false
  for (const { segment } of matcher.segmenter.segment(content)) {
    if (segment.trim() && !matcher.emoji.test(segment)) return false
  }
  return true
}
