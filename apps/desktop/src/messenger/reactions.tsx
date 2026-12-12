import { errorMessage } from './bridge'
import { pickMessengerFile } from './filePicker'
import { useEffect, useId, useState, type ReactNode } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Plus, Search, Star } from 'lucide-react'
import { create } from 'zustand'
import catalog from '../../../../crates/messenger-core/reactions.json'
import {
  CatalogImage, CustomEmojiGlyph, customEmojiLimit, customEmojiName, customEmojiReaction,
  customEmojiToken, customGifLimit, useCustomEmoji, type CustomContentKind, type CustomEmoji,
} from './customEmoji'
import { PickerPopover } from './PickerPopover'

const defaults = ['thumbs_up', 'heart', 'tada', 'eyes', 'raised_hands']
const preferenceKey = 'ctalk.quick-reactions'
export const emojiById = new Map(catalog.map((item) => [item.id, item]))
const categories = [...new Set(catalog.map((item) => item.category))]

export function customReactionName(id: string) {
  if (!id.startsWith(customEmojiReaction)) return undefined
  const name = id.slice(customEmojiReaction.length)
  return customEmojiName.test(name) ? name : undefined
}

export function reactionLabel(id: string) {
  return emojiById.get(id)?.label ?? customReactionName(id) ?? '알 수 없는 이모지'
}

export function ReactionGlyph({ id }: { id: string }) {
  const custom = customReactionName(id)
  return custom ? <CustomEmojiGlyph name={custom} fallback="◇" /> : emojiById.get(id)?.emoji ?? '◇'
}

function valid(ids: unknown): ids is string[] {
  return (
    Array.isArray(ids) &&
    ids.length === 5 &&
    new Set(ids).size === 5 &&
    ids.every((id) => typeof id === 'string' && (emojiById.has(id) || customReactionName(id) !== undefined))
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
  save: (ids: string[]) => boolean
}>((set) => ({
  quick: storedReactions(),
  save(ids) {
    if (!valid(ids)) return false
    try { localStorage.setItem(preferenceKey, JSON.stringify(ids)) }
    catch { return false }
    set({ quick: ids })
    return true
  },
}))

export function QuickReactionsSettings() {
  const saved = useReactionPreferences((state) => state.quick)
  const save = useReactionPreferences((state) => state.save)
  const [choices, setChoices] = useState(saved)
  const [selected, setSelected] = useState<{ index: number; anchor: HTMLButtonElement }>()
  const [error, setError] = useState('')
  const pickerId = useId()

  function close(restore: boolean) {
    setSelected(undefined)
    if (restore) selected?.anchor.focus({ preventScroll: true })
  }

  return (
    <section className="settings-section" aria-labelledby="settings-reactions">
      <h3 id="settings-reactions">빠른 반응 5개</h3>
      <div className="quick-settings" role="group" aria-label="빠른 반응 슬롯">
        {choices.map((choice, index) => <button type="button" className="quick-slot" key={index}
          title={reactionLabel(choice)} aria-label={'빠른 반응 ' + (index + 1) + ' · ' + reactionLabel(choice)}
          aria-haspopup="dialog" aria-expanded={selected?.index === index}
          aria-controls={selected?.index === index ? pickerId : undefined}
          onClick={(event) => {
            if (selected?.index === index) close(true)
            else setSelected({ index, anchor: event.currentTarget })
          }}><ReactionGlyph id={choice} /></button>)}
      </div>
      <button className="primary" type="button" disabled={choices.every((id, index) => id === saved[index])}
        onClick={() => { setError(save(choices) ? '' : '빠른 반응을 저장하지 못했습니다.') }}>빠른 반응 저장</button>
      {error && <small role="alert" className="error">{error}</small>}
      {selected && <PickerPopover key={selected.index} anchor={selected.anchor} id={pickerId}
        label={'빠른 반응 ' + (selected.index + 1) + ' 선택'} close={close}>
        <EmojiPalette active={new Set([choices[selected.index]])}
          blocked={new Set(choices.filter((_, index) => index !== selected.index))}
          choose={(item) => {
            if (item.kind !== 'emoji' || choices.some((id, index) => index !== selected.index && id === item.id)) return
            setChoices(choices.map((id, index) => index === selected.index ? item.id : id))
            setError('')
            close(true)
          }} />
      </PickerPopover>}
    </section>
  )
}

type PaletteItem =
  | { kind: 'emoji'; id: string; emoji: string }
  | { kind: 'gif'; id: string; name: string }
type Category = { id: string; label: string }

const allCategory = { id: 'all', label: '전체' }
const favoriteCategory = { id: 'favorite', label: '즐겨찾기' }
const customCategory = { id: 'custom', label: '커스텀' }

function savedFavorites(key: string | undefined): string[] {
  if (!key) return []
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? '[]')
    return Array.isArray(value) ? value.filter((id): id is string => typeof id === 'string') : []
  } catch {
    return []
  }
}

export function EmojiPalette({ mode = 'emoji', active, blocked, choose }: {
  mode?: CustomContentKind
  active?: ReadonlySet<string>
  blocked?: ReadonlySet<string>
  choose: (item: PaletteItem) => void
}) {
  const custom = useCustomEmoji()
  const refresh = custom?.refresh
  const gif = mode === 'gif'
  const label = gif ? 'GIF' : '이모지'
  const key = custom?.accountId ? 'ctalk.content-favorites.' + custom.accountId + '.' + mode : undefined
  const [favorites, setFavorites] = useState(() => savedFavorites(key))
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState(gif ? customCategory.id : allCategory.id)
  const [registering, setRegistering] = useState(false)

  useEffect(() => { refresh?.() }, [refresh])

  function toggleFavorite(id: string) {
    if (!key) return
    const next = favorites.includes(id) ? favorites.filter((favorite) => favorite !== id) : [...favorites, id]
    setFavorites(next)
    try { localStorage.setItem(key, JSON.stringify(next)) } catch { /* Keep changes in the current picker. */ }
  }

  const available = gif ? custom?.gifsAvailable : custom?.available
  const groups: Category[] = gif
    ? [customCategory, favoriteCategory]
    : [allCategory, favoriteCategory, ...(available ? [customCategory] : []),
      ...categories.map((name) => ({ id: 'builtin:' + name, label: name }))]
  const text = query.trim().toLowerCase()
  const inFavorites = (id: string) => category !== favoriteCategory.id || favorites.includes(id)
  const builtin = gif || category === customCategory.id ? [] : catalog.filter((item) =>
    (!category.startsWith('builtin:') || category === 'builtin:' + item.category)
    && inFavorites(item.id) && [item.label, item.id, item.emoji, item.keywords].some((value) => value.toLowerCase().includes(text)),
  )
  const entries = category.startsWith('builtin:') ? [] : Array.from((gif ? custom?.gifCatalog : custom?.catalog)?.values() ?? [])
    .filter(({ name }) => name.includes(text) && inFavorites(gif ? name : customEmojiReaction + name))

  function cell(item: PaletteItem, title: string, preview: ReactNode) {
    const favorite = favorites.includes(item.id)
    return <div className="palette-cell" key={item.id}>
      <button className="palette-choice" type="button" aria-label={title} title={title} aria-pressed={active?.has(item.id)}
        disabled={blocked?.has(item.id)} onClick={() => choose(item)}>
        {preview}{gif && <span className="palette-gif-name">{title}</span>}
      </button>
      {key && <button className="palette-favorite" type="button" title={favorite ? '즐겨찾기 해제' : '즐겨찾기 추가'}
        aria-label={title + (favorite ? ' 즐겨찾기 해제' : ' 즐겨찾기 추가')} aria-pressed={favorite}
        onClick={() => toggleFavorite(item.id)}><Star size={12} /></button>}
    </div>
  }

  return <>
    <div className="palette-search">
      <Search size={15} aria-hidden="true" />
      <input aria-label={label + ' 검색'} placeholder={label + ' 검색'}
        value={query} onChange={(event) => setQuery(event.target.value)} />
    </div>
    <div className="emoji-categories" role="group" aria-label={label + ' 카테고리'}>
      {groups.map(({ id, label: name }) => <button type="button" key={id} aria-pressed={category === id}
        onClick={() => { setCategory(id); setRegistering(false); if (id === customCategory.id) refresh?.() }}>
        {gif && id === customCategory.id ? '커스텀 GIF' : name}
      </button>)}
    </div>
    <div className="palette-results">
      {category === customCategory.id && available && custom?.online && (registering
        ? <RegisterEmoji mode={mode} done={(item) => { custom.add(item, mode); setQuery(''); setRegistering(false) }}
          close={() => setRegistering(false)} />
        : <button className="secondary custom-emoji-register-button" type="button"
          onClick={() => setRegistering(true)}><Plus size={14} />{label} 등록</button>)}
      {builtin.length || entries.length
        ? <div className={gif ? 'gif-grid' : 'emoji-grid'} role="group" aria-label={label + ' 목록'}>
          {builtin.map((item) => cell({ kind: 'emoji', id: item.id, emoji: item.emoji }, item.label, item.emoji))}
          {entries.map((item) => cell(gif ? { kind: 'gif', id: item.name, name: item.name }
            : { kind: 'emoji', id: customEmojiReaction + item.name, emoji: customEmojiToken(item.name) },
          item.name, gif ? <CatalogImage item={item} kind="gif" /> : <CustomEmojiGlyph name={item.name} />))}
        </div>
        : <p className="palette-empty muted">{query ? '검색 결과가 없습니다.'
          : category === favoriteCategory.id ? '별을 눌러 즐겨찾기에 추가하세요.'
          : '등록된 ' + label + '가 없습니다.'}</p>}
    </div>
  </>
}

function RegisterEmoji({ mode, done, close }: {
  mode: CustomContentKind
  done: (item: CustomEmoji) => void
  close: () => void
}) {
  const [name, setName] = useState('')
  const [file, setFile] = useState<File>()
  const [preview, setPreview] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const gif = mode === 'gif'
  const label = gif ? 'GIF' : '이모지'
  const limit = gif ? customGifLimit : customEmojiLimit
  const limitLabel = gif ? '4 MiB' : '256 KiB'

  useEffect(() => {
    if (!file || file.size > limit) { setPreview(''); return }
    const url = URL.createObjectURL(file)
    setPreview(url)
    return () => URL.revokeObjectURL(url)
  }, [file, limit])

  async function choose() {
    setBusy(true)
    setError('')
    try {
      const selected = await pickMessengerFile(mode)
      if (selected) setFile(selected)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : errorMessage(cause))
    } finally { setBusy(false) }
  }

  async function register() {
    if (!file || busy || !customEmojiName.test(name)) return
    if (!file.size || file.size > limit) {
      setError('이미지는 ' + limitLabel + ' 이하여야 합니다.')
      return
    }
    setBusy(true)
    setError('')
    try {
      const saved = await invoke<CustomEmoji>('register_emoji', await file.arrayBuffer(), {
        headers: { 'x-ctalk-emoji-name': name, 'x-ctalk-content-kind': mode },
      })
      done(saved)
    } catch (cause) {
      const code = typeof cause === 'object' && cause && 'code' in cause ? cause.code : null
      setError(code === 'invalid_input' || code === 'invalid_request' || code === 'payload_too_large'
        ? '이미지 형식과 크기, 이름 중복 및 서버 등록 한도를 확인해 주세요.'
        : label + '를 등록할 수 없습니다. 서버 연결을 확인해 주세요.')
    } finally { setBusy(false) }
  }

  return <fieldset className="custom-emoji-register" disabled={busy}>
    <legend>공용 {label} 등록</legend>
    {preview && <img className={'register-preview' + (gif ? ' gif' : '')} src={preview} alt={label + ' 등록 미리보기'}
      onError={() => setPreview('')} />}
    <input aria-label={label + ' 이름'} placeholder="이름 (영문 소문자·숫자)" maxLength={24}
      value={name} onChange={(event) => setName(event.target.value.toLowerCase())} />
    <button type="button" className="secondary" onClick={() => void choose()}>{label} 이미지 선택</button>
    {file && <small>{file.name}</small>}
    <small>{gif ? 'GIF' : 'PNG, GIF, WebP'} · 최대 {limitLabel}</small>
    <div><button type="button" onClick={close}>취소</button>
      <button className="primary" type="button" disabled={!file || !customEmojiName.test(name)}
        onClick={() => void register()}>{busy ? '등록 중…' : '등록'}</button></div>
    {error && <small role="alert" className="error">{error}</small>}
  </fieldset>
}
