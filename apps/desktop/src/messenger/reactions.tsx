import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { create } from 'zustand'
import catalog from '../../../../crates/messenger-core/reactions.json'
import { Modal } from '../ui'
import {
  CustomEmojiGlyph, customEmojiLimit, customEmojiName, customEmojiReaction, customEmojiToken,
  useCustomEmoji, type CustomEmoji,
} from './customEmoji'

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
  choose: (item: Pick<(typeof catalog)[number], 'id' | 'emoji'>) => void
}) {
  const custom = useCustomEmoji()
  const refresh = custom?.refresh
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState('')
  const [registering, setRegistering] = useState(false)
  useEffect(() => { refresh?.() }, [refresh])
  const text = query.trim().toLowerCase()
  const matches = catalog.filter(
    (item) =>
      (!category || item.category === category) &&
      [item.label, item.id, item.emoji, item.keywords].some((value) =>
        value.toLowerCase().includes(text),
      ),
  )
  const customMatches = !category || category === '커스텀'
    ? Array.from(custom?.catalog.values() ?? []).filter(({ name }) => name.includes(text)) : []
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
        {['', ...categories, ...(custom?.available ? ['커스텀'] : [])].map((value) => (
          <button
            type="button"
            key={value}
            aria-pressed={category === value}
            onClick={() => { setCategory(value); if (value === '커스텀') refresh?.() }}
          >
            {value || '전체'}
          </button>
        ))}
      </div>
      {category === '커스텀' && custom?.online && (registering
        ? <RegisterEmoji done={(item) => { custom.add(item); setQuery(''); setRegistering(false) }}
          close={() => setRegistering(false)} />
        : <button className="custom-emoji-register-button" type="button" onClick={() => setRegistering(true)}>이모지 등록</button>)}
      {matches.length || customMatches.length ? (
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
          {customMatches.map(({ name }) => {
            const id = customEmojiReaction + name
            return <button type="button" key={id} aria-label={name} title={name} aria-pressed={active?.has(id)}
              onClick={() => choose({ id, emoji: customEmojiToken(name) })}><CustomEmojiGlyph name={name} /></button>
          })}
        </div>
      ) : (
        <p className="muted">검색 결과가 없습니다.</p>
      )}
    </>
  )
}

function RegisterEmoji({ done, close }: { done: (item: CustomEmoji) => void; close: () => void }) {
  const [name, setName] = useState('')
  const [file, setFile] = useState<File>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  async function register() {
    if (!file || busy || !customEmojiName.test(name)) return
    if (!file.size || file.size > customEmojiLimit) {
      setError('이미지는 256 KiB 이하여야 합니다.')
      return
    }
    setBusy(true)
    setError('')
    try {
      const saved = await invoke<CustomEmoji>('register_emoji', await file.arrayBuffer(), {
        headers: { 'x-ctalk-emoji-name': name },
      })
      done(saved)
    } catch (cause) {
      const code = typeof cause === 'object' && cause && 'code' in cause ? cause.code : null
      setError(code === 'invalid_input' || code === 'invalid_request'
        ? '이미지 형식과 크기, 이름 중복 및 서버 등록 한도를 확인해 주세요.'
        : '이모지를 등록할 수 없습니다. 서버 연결을 확인해 주세요.')
    } finally { setBusy(false) }
  }

  return <fieldset className="custom-emoji-register" disabled={busy}>
    <legend>공용 이모지 등록</legend>
    <input aria-label="이모지 이름" placeholder="이름 (영문 소문자·숫자)" maxLength={24}
      value={name} onChange={(event) => setName(event.target.value.toLowerCase())} />
    <input type="file" aria-label="이모지 이미지" accept=".png,.gif,.webp,image/png,image/gif,image/webp"
      onChange={(event) => { setFile(event.target.files?.[0]); setError('') }} />
    <small>PNG, GIF, WebP · 최대 256×256 · 256 KiB</small>
    <div><button type="button" onClick={close}>취소</button>
      <button className="primary" type="button" disabled={!file || !customEmojiName.test(name)}
        onClick={() => void register()}>{busy ? '등록 중…' : '등록'}</button></div>
    {error && <small role="alert" className="error">{error}</small>}
  </fieldset>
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
