import { useState } from 'react'
import { create } from 'zustand'
import catalog from '../../../../crates/messenger-core/reactions.json'
import { Modal } from '../ui'

const defaults = ['thumbs_up', 'heart', 'tada', 'eyes', 'raised_hands']
const preferenceKey = 'ctalk.quick-reactions'
export const emojiById = new Map(catalog.map((item) => [item.id, item]))
const categories = [...new Set(catalog.map((item) => item.category))]

function valid(ids: unknown): ids is string[] {
  return (
    Array.isArray(ids) &&
    ids.length === 5 &&
    new Set(ids).size === 5 &&
    ids.every((id) => typeof id === 'string' && emojiById.has(id))
  )
}

function storedReactions() {
  try {
    const ids: unknown = JSON.parse(
      localStorage.getItem(preferenceKey) ?? 'null',
    )
    if (valid(ids)) return ids
  } catch {
    /* Use the bundled defaults if a preference could not be read. */
  }
  return defaults
}

export const useReactionPreferences = create<{
  quick: string[]
  save: (ids: string[]) => void
}>((set) => ({
  quick: storedReactions(),
  save(ids) {
    if (!valid(ids)) return
    localStorage.setItem(preferenceKey, JSON.stringify(ids))
    set({ quick: ids })
  },
}))

export function QuickReactionsSettings() {
  const saved = useReactionPreferences((state) => state.quick)
  const save = useReactionPreferences((state) => state.save)
  const [choices, setChoices] = useState(saved)
  return (
    <section className="settings-section" aria-labelledby="settings-reactions">
      <h3 id="settings-reactions">빠른 반응 5개</h3>
      <div className="quick-settings">
        {choices.map((choice, index) => (
          <select
            key={index}
            aria-label={'빠른 반응 ' + (index + 1)}
            value={choice}
            onChange={(event) =>
              setChoices(
                choices.map((id, i) => (i === index ? event.target.value : id)),
              )
            }
          >
            {catalog.map((item) => (
              <option
                value={item.id}
                key={item.id}
                disabled={choices.includes(item.id) && item.id !== choice}
              >
                {item.emoji} {item.label}
              </option>
            ))}
          </select>
        ))}
      </div>
      <button
        className="primary"
        disabled={choices.every((id, index) => id === saved[index])}
        onClick={() => save(choices)}
      >
        빠른 반응 저장
      </button>
    </section>
  )
}

export function EmojiPalette({ active, choose }: {
  active?: ReadonlySet<string>
  choose: (item: (typeof catalog)[number]) => void
}) {
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState('')
  const text = query.trim().toLowerCase()
  const matches = catalog.filter(
    (item) =>
      (!category || item.category === category) &&
      [item.label, item.id, item.emoji, item.keywords].some((value) =>
        value.toLowerCase().includes(text),
      ),
  )
  return (
    <>
      <input
        autoFocus
        aria-label="이모지 검색"
        placeholder="이모지 검색"
        value={query}
        onChange={(event) => setQuery(event.target.value)}
      />
      <div className="emoji-categories" role="group" aria-label="이모지 카테고리">
        {['', ...categories].map((value) => (
          <button
            type="button"
            key={value}
            aria-pressed={category === value}
            onClick={() => setCategory(value)}
          >
            {value || '전체'}
          </button>
        ))}
      </div>
      {matches.length ? (
        <div className="emoji-grid" role="group" aria-label="이모지 목록">
          {matches.map((item) => (
            <button
              type="button"
              key={item.id}
              aria-label={item.label}
              title={item.label}
              aria-pressed={active?.has(item.id)}
              onClick={() => choose(item)}
            >
              {item.emoji}
            </button>
          ))}
        </div>
      ) : (
        <p className="muted">검색 결과가 없습니다.</p>
      )}
    </>
  )
}

export function ReactionPicker({ active, choose, close }: {
  active: ReadonlySet<string>
  choose: (id: string) => void
  close: () => void
}) {
  return (
    <Modal title="전체 리액션" close={close}>
      <EmojiPalette active={active} choose={(item) => choose(item.id)} />
    </Modal>
  )
}
