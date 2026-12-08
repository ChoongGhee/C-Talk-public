const graphemes = new Intl.Segmenter(undefined, { granularity: 'grapheme' })
const searchKey = (text: string) => text.normalize('NFC').toLowerCase().normalize('NFC')

export function searchMatches(text: string, query: string) {
  const keyword = searchKey(query.trim())
  const normalized = searchKey(text)
  const ranges: { start: number; end: number }[] = []
  if (!keyword || !normalized.includes(keyword)) return ranges

  // Normalization can change UTF-16 lengths. Keep offsets into the original graphemes.
  const starts: number[] = []
  const ends: number[] = []
  for (const { segment, index } of graphemes.segment(text)) {
    const length = searchKey(segment).length
    for (let offset = 0; offset < length; offset += 1) {
      starts.push(index)
      ends.push(index + segment.length)
    }
  }
  for (let match = normalized.indexOf(keyword); match !== -1; match = normalized.indexOf(keyword, match + 1)) {
    const start = starts[match]
    const end = ends[match + keyword.length - 1]
    const last = ranges.at(-1)
    if (last && start < last.end) last.end = end
    else ranges.push({ start, end })
  }
  return ranges
}
