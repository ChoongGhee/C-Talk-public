import { invoke } from '@tauri-apps/api/core'
import { pickMessengerFile } from './filePicker'
import { useEffect, useId, useMemo, useRef, useState, type FormEvent } from 'react'
import { UserRoundMinus } from 'lucide-react'
import { IconButton, Modal, SearchField } from '../ui'
import { Avatar, avatarThumbnail } from './Avatar'
import { errorMessage, type Member, type Room } from './bridge'
import type { DirectoryMember, DirectorySnapshot } from './MemberDirectory'
import { nativeChat, trackedCommand, type TrackedCommand } from './nativeChat'
import { RoomIcon } from './RoomList'
import { useChat } from './store'

type RoomAction = ReturnType<typeof useRoomAction>

type RoomAttempts = Map<string, TrackedCommand>

function useRoomAction(
  done: (roomId: string | null, command: TrackedCommand) => void,
  attempts?: RoomAttempts, key = '', send = nativeChat.track,
) {
  const [attempt, setAttempt] = useState<TrackedCommand | null>(() => attempts?.get(key) ?? null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const running = useRef(false)
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  async function run(command: TrackedCommand, retry = false) {
    if (running.current || !mounted.current) return
    running.current = true
    attempts?.set(key, command)
    setAttempt(command)
    setBusy(true)
    setError('')
    try {
      const receipt = await send(command, retry)
      if (receipt && attempts?.get(key) === command) attempts.delete(key)
      if (receipt?.outcome === 'committed') {
        setAttempt(null)
        if (mounted.current) done(receipt.roomId, command)
      } else if (receipt?.outcome === 'rejected') {
        setAttempt(null)
        setError('요청이 거부되었습니다. ' + (receipt.error?.code ?? ''))
      }
    } catch (cause) {
      if ('original' in command && ['invalid_input', 'payload_too_large', 'forbidden', 'room_not_found', 'command_id_conflict']
        .includes((cause as { code?: string } | null)?.code ?? '')) {
        if (attempts?.get(key) === command) attempts.delete(key)
        setAttempt(null)
      }
      setError(errorMessage(cause))
    } finally {
      running.current = false
      setBusy(false)
    }
  }
  return { attempt, busy, error, run }
}

function ActionStatus({ action, online, label }: { action: RoomAction; online: boolean; label?: string }) {
  return <>
    {action.error && <p role="alert">{label && label + ' · '}{action.error}</p>}
    {action.busy && <p role="status">{label && label + ' · '}서버 응답을 기다리는 중입니다.</p>}
    {!action.busy && action.attempt && <div>
      <p role="status">{label && label + ' · '}요청 결과를 확인하지 못했습니다.</p>
      <button type="button" className="primary" disabled={!online}
        onClick={() => { if (action.attempt) void action.run(action.attempt, true) }}>{label && label + ' '}다시 확인하고 재시도</button>
    </div>}
  </>
}

function MemberPicker({ directory, excluded, selected, update, disabled }: {
  directory: DirectorySnapshot | null
  excluded: string[]
  selected: string[]
  update: (selected: string[]) => void
  disabled: boolean
}) {
  const [fallback, setFallback] = useState<(Pick<DirectoryMember, 'userId' | 'displayName'>
    & Partial<Pick<DirectoryMember, 'profile'>>)[] | null>(null)
  const [error, setError] = useState('')
  const [query, setQuery] = useState('')
  useEffect(() => {
    if (directory) return
    let live = true
    void nativeChat.directory().then((users) => { if (live) setFallback(users) })
      .catch((cause) => { if (live) setError(errorMessage(cause)) })
    return () => { live = false }
  }, [directory])
  const groups = useMemo(() => {
    const organizations = new Map(directory?.organizations.map((org) => [org.organizationId, org]))
    function path(id: string | null) {
      const names: string[] = []
      const seen = new Set<string>()
      while (id) {
        const org = organizations.get(id)
        if (!org?.active || seen.has(id)) return '소속 미지정'
        seen.add(id)
        names.unshift(org.name)
        id = org.parentId
      }
      return names.join(' / ') || '소속 미지정'
    }
    const term = query.trim().toLocaleLowerCase('ko')
    const grouped = new Map<string, { userId: string; displayName: string; detail: string | null }[]>()
    for (const user of directory?.members ?? fallback ?? []) {
      if (excluded.includes(user.userId) || !user.displayName.toLocaleLowerCase('ko').includes(term)) continue
      const profile = user.profile
      const name = path(profile?.organizationId ?? null)
      const group = grouped.get(name) ?? []
      group.push({ ...user, detail: profile?.jobGrade ?? null })
      grouped.set(name, group)
    }
    return Array.from(grouped).sort(([a], [b]) => a.localeCompare(b, 'ko'))
  }, [directory, excluded, fallback, query])
  const people = directory?.members ?? fallback ?? []
  const loading = !directory && !fallback && !error
  return <>
    <SearchField label="참여자 검색" value={query} onChange={setQuery} />
    <div className="group-picker">
      {groups.map(([organization, users]) => <fieldset key={organization} disabled={disabled}>
        <legend>{organization}</legend>
        {users.map(({ userId, displayName, detail }) => <label key={userId}>
          <input type="checkbox" checked={selected.includes(userId)} onChange={(event) =>
            update(event.target.checked ? [...selected, userId] : selected.filter((id) => id !== userId))
          } /> <span>{displayName}{detail && <small> · {detail}</small>}</span>
        </label>)}
      </fieldset>)}
      {!directory && error && <p className="error" role="alert">{error}</p>}
      {loading && <p className="empty" role="status">참여자를 불러오는 중입니다.</p>}
      {!loading && (!error || directory) && !groups.length &&
        <p className="empty" role="status">{query.trim() ? '검색 결과가 없습니다.' : '선택할 참여자가 없습니다.'}</p>}
    </div>
    {selected.length > 0 && <div className="group-selected" aria-label="선택한 참여자">
      {selected.map((id) => <button type="button" key={id} disabled={disabled}
        onClick={() => update(selected.filter((item) => item !== id))}>
        {people.find((user) => user.userId === id)?.displayName ?? id} ×
      </button>)}
    </div>}
  </>
}

export function RoomCreate({ close, directory, peer, open }: {
  close: () => void
  directory: DirectorySnapshot | null
  peer?: Member
  open: (roomId: string) => void
}) {
  const userId = useChat((state) => state.user?.id)
  const online = useChat((state) => state.online)
  const [name, setName] = useState('')
  const [selected, setSelected] = useState<string[]>([])
  const action = useRoomAction((roomId) => {
    if (roomId) open(roomId)
    close()
  })
  function submit(event: FormEvent) {
    event.preventDefault()
    if (action.attempt || !online || !name.trim() || !selected.length) return
    const memberIds = peer ? [peer.id, ...selected] : selected
    void action.run(trackedCommand(null, 'room.create', { kind: 'group', name: name.trim(), memberIds }))
  }
  return <Modal title="새 그룹 대화" close={() => { if (!action.busy) close() }}>
    <form className="native-dialog" onSubmit={submit}>
      {peer && <p>{peer.name} 님과 함께 새 그룹 대화를 시작합니다. 기존 1:1 대화 기록은 기존 방에 보관됩니다.</p>}
      <label>방 이름<input value={name} onChange={(event) => setName(event.target.value)}
        disabled={Boolean(action.attempt)} required maxLength={80} /></label>
      <MemberPicker directory={directory} excluded={[userId, peer?.id].filter((id): id is string => Boolean(id))}
        selected={selected} update={setSelected} disabled={Boolean(action.attempt)} />
      <ActionStatus action={action} online={online} />
      {!action.attempt && <div className="group-actions">
        <button className="primary" disabled={!online || !name.trim() || !selected.length}>대화방 만들기</button>
        <button type="button" className="secondary" onClick={close}>취소</button>
      </div>}
    </form>
  </Modal>
}

export function RoomMembers({ room, members, canRemove, attempts, startGroup }: {
  room?: Room
  members: Member[]
  canRemove: boolean
  attempts: RoomAttempts
  startGroup: (peer: Member) => void
}) {
  const ownId = useChat((state) => state.user?.id)
  const online = useChat((state) => state.online)
  const [removing, setRemoving] = useState<Member | null>(null)
  const peer = room?.kind === 'direct' && !room.selfChat && !room.archived
    ? members.find((member) => member.id !== ownId)
    : undefined
  return <>
    <div className="group-picker">{members.map((member) => <div className="person" key={member.id}>
      <Avatar member={member} presence={Boolean(room)} /><b>{member.name}</b>
      {member.id === ownId && <small>나</small>}
      {room?.kind === 'group' && member.roomRole === 'owner' && <small>방장</small>}
      {canRemove && member.roomRole === 'member' && member.id !== ownId && <IconButton
        className="icon member-remove" label={member.name + ' 내보내기'} disabled={!online}
        onClick={() => setRemoving(member)}><UserRoundMinus size={16} /></IconButton>}
    </div>)}
      {!members.length && <p role="status">참여자를 불러오는 중입니다.</p>}
    </div>
    {peer && <button type="button" className="primary" disabled={!online}
      onClick={() => startGroup(peer)}>새 그룹 대화</button>}
    {room && canRemove && removing && <RoomRemoveMember key={removing.id} room={room} member={removing}
      attempts={attempts} close={() => setRemoving(null)} />}
  </>
}

function RoomRemoveMember({ room, member, attempts, close }: {
  room: Room
  member: Member
  attempts: RoomAttempts
  close: () => void
}) {
  const online = useChat((state) => state.online)
  const action = useRoomAction(close, attempts, 'remove:' + room.id + ':' + member.id)
  return <Modal title="참여자 내보내기" close={() => { if (!action.busy) close() }}>
    <form className="native-dialog" onSubmit={(event) => {
      event.preventDefault()
      if (online && !action.attempt) void action.run(trackedCommand(room.id, 'room.members.set', {
        addUserIds: [], removeUserIds: [member.id],
      }))
    }}>
      <p>‘{room.name}’에서 <strong>{member.name}</strong> 님을 내보내시겠습니까?</p>
      <ActionStatus action={action} online={online} />
      {!action.attempt && <div className="group-actions">
        <button type="button" className="secondary" onClick={close}>취소</button>
        <button type="submit" className="secondary member-remove" disabled={!online}>내보내기</button>
      </div>}
    </form>
  </Modal>
}

export function RoomInvite({ room, members, directory, attempts, close, invited }: {
  room: Room
  members: Member[]
  directory: DirectorySnapshot | null
  attempts: RoomAttempts
  close: () => void
  invited: () => void
}) {
  const online = useChat((state) => state.online)
  const key = 'invite:' + room.id
  const saved = attempts.get(key)
  const [selected, setSelected] = useState<string[]>(() => {
    const ids = saved?.kind === 'room.members.set' ? saved.data.addUserIds : null
    return Array.isArray(ids) ? ids.filter((id): id is string => typeof id === 'string') : []
  })
  const inviteForm = useRef<HTMLFormElement>(null)
  const action = useRoomAction(invited, attempts, key)
  useEffect(() => {
    inviteForm.current?.querySelector('input')?.focus({ preventScroll: true })
  }, [])
  return <form ref={inviteForm} className="native-dialog" onSubmit={(event) => {
    event.preventDefault()
    if (online && !action.attempt && selected.length)
      void action.run(trackedCommand(room.id, 'room.members.set', { addUserIds: selected, removeUserIds: [] }))
  }}>
    <p>새 참여자는 이 방의 기존 대화 기록을 볼 수 있습니다.</p>
    <MemberPicker directory={directory} excluded={members.map((member) => member.id)}
      selected={selected} update={setSelected} disabled={Boolean(action.attempt)} />
    <ActionStatus action={action} online={online} />
    {!action.attempt && <div className="group-actions">
      <button className="primary" disabled={!online || !selected.length}>초대</button>
      <button type="button" className="secondary" onClick={close}>취소</button>
    </div>}
  </form>
}

export function RoomLeave({ room, attempts, close }: { room: Room; attempts: RoomAttempts; close: () => void }) {
  const online = useChat((state) => state.online)
  const action = useRoomAction(close, attempts, 'leave:' + room.id)
  return <Modal title="대화방 나가기" close={close}>
    <form className="native-dialog" onSubmit={(event) => {
      event.preventDefault()
      if (online && !action.attempt) void action.run(trackedCommand(room.id, 'room.leave', {}))
    }}>
      <p>‘{room.name}’에서 나가시겠습니까?</p>
      <ActionStatus action={action} online={online} />
      {!action.attempt && <div className="group-actions">
        <button className="primary" disabled={!online}>나가기</button>
        <button type="button" className="secondary" onClick={close}>취소</button>
      </div>}
    </form>
  </Modal>
}

export function RoomAnnouncementEditor({ room, attempts, close }: { room: Room; attempts: RoomAttempts; close: () => void }) {
  const key = 'announcement:' + room.id
  const field = useId()
  const online = useChat((state) => state.online)
  const current = room.announcement?.text ?? ''
  const [text, setText] = useState(() => {
    const pending = attempts.get(key)
    return pending?.kind === 'room.announcement.set' && typeof pending.data.text === 'string' ? pending.data.text : current
  })
  const input = useRef<HTMLTextAreaElement>(null)
  const action = useRoomAction(close, attempts, key)
  useEffect(() => { input.current?.focus({ preventScroll: true }) }, [])
  const value = text.trim()
  const tooLong = new TextEncoder().encode(value).length > 4096
  const ready = online && !action.attempt && !action.busy
  function change(text: string | null) {
    if (ready) void action.run(trackedCommand(room.id, 'room.announcement.set', { text }))
  }
  return <form className="native-dialog room-announcement" aria-label="채팅방 공지 편집" onSubmit={(event) => {
    event.preventDefault()
    if (value && value !== current && !tooLong) change(value)
  }} onKeyDown={(event) => {
    if (event.key === 'Escape' && !event.nativeEvent.isComposing && !action.busy) {
      event.stopPropagation()
      close()
    }
  }}>
    <label htmlFor={field}>공지 내용</label>
    <textarea id={field} ref={input} rows={3} value={text} readOnly={Boolean(action.attempt)}
      onChange={(event) => setText(event.target.value)} />
    {tooLong && <p className="error" role="alert">공지는 4,096바이트 이하로 작성해 주세요.</p>}
    <ActionStatus action={action} online={online} />
    {!action.attempt && <div className="group-actions">
      <button className="primary" disabled={!ready || !value || tooLong || value === current}>공지 저장</button>
      {current && <button type="button" className="secondary" disabled={!ready} onClick={() => change(null)}>공지 해제</button>}
      <button type="button" className="secondary" onClick={close}>취소</button>
    </div>}
  </form>
}

type LocalCoverCommand = TrackedCommand & { original?: File }

async function sendCover(command: LocalCoverCommand, retry: boolean) {
  if (!command.original) return nativeChat.track(command, retry)
  return invoke<Awaited<ReturnType<typeof nativeChat.track>>>('save_cover_original', await command.original.arrayBuffer(), {
    headers: {
      'x-ctalk-thumbnail': String(command.data.jpeg),
      'x-ctalk-command': command.commandId,
      'x-ctalk-room': String(command.roomId),
      'x-ctalk-retry': retry ? '1' : '0',
    },
  })
}

export function RoomInfoEditor({ room, attempts, close }: { room: Room; attempts: RoomAttempts; close: () => void }) {
  const online = useChat((state) => state.online)
  const id = useId()
  const composing = useRef(false)
  const preparingRef = useRef(false)
  const nameKey = 'name:' + room.id
  const coverKey = 'cover:' + room.id
  const [name, setName] = useState(() => String(attempts.get(nameKey)?.data.name ?? room.name))
  const [cover, setCover] = useState(() => {
    const pending = attempts.get(coverKey)
    return pending ? pending.data.jpeg as string | null : room.cover?.jpeg ?? null
  })
  const [original, setOriginal] = useState<File>()
  const [savedName, setSavedName] = useState(room.name)
  const [savedCover, setSavedCover] = useState(room.cover?.jpeg ?? null)
  const [nameConfirmed, setNameConfirmed] = useState(false)
  const [coverConfirmed, setCoverConfirmed] = useState(false)
  const [preparing, setPreparing] = useState(false)
  const [fileError, setFileError] = useState('')
  const rename = useRoomAction((_, command) => {
    setSavedName(command.data.name as string)
    setNameConfirmed(true)
  }, attempts, nameKey)
  const changeCover = useRoomAction((_, command) => {
    setSavedCover(command.data.jpeg as string | null)
    setCoverConfirmed(true)
    setOriginal(undefined)
  }, attempts, coverKey, sendCover)
  const busy = rename.busy || changeCover.busy || preparing
  const changeName = !rename.attempt && name.trim() !== savedName
  const replaceCover = !changeCover.attempt && (Boolean(original) || cover !== savedCover)
  const canSave = online && !busy && (!changeName || Boolean(name.trim())) && (changeName || replaceCover)

  async function preview() {
    if (preparingRef.current || busy || changeCover.attempt) return
    preparingRef.current = true
    setPreparing(true)
    setFileError('')
    try {
      const file = await pickMessengerFile('profile')
      if (!file) return
      setCover(await avatarThumbnail(file, '채팅방 대표 사진'))
      setOriginal(file)
      setCoverConfirmed(false)
    } catch (cause) {
      setFileError(errorMessage(cause))
    } finally {
      preparingRef.current = false
      setPreparing(false)
    }
  }

  function submit(event: FormEvent) {
    event.preventDefault()
    if (!canSave || composing.current || preparingRef.current) return
    if (changeName) void rename.run(trackedCommand(room.id, 'room.rename', { name: name.trim() }))
    if (replaceCover) {
      const command: LocalCoverCommand = { ...trackedCommand(room.id, 'room.cover.set', { jpeg: cover }), original }
      void changeCover.run(command)
    }
  }

  return <Modal title="채팅방 정보 편집" close={() => { if (!busy) close() }}>
    <form className="native-dialog room-info-editor" onSubmit={submit}>
      <div className="room-cover-preview">
        <button className="room-cover-choice" type="button" aria-label="채팅방 이미지 선택"
          disabled={busy || Boolean(changeCover.attempt)} onClick={() => void preview()}>
          <RoomIcon room={{ ...room, cover: { jpeg: cover } }} />
        </button>
        <div>
          <strong>대표 이미지</strong>
          <p className="muted">이미지를 눌러 변경하세요. 등록한 원본은 채팅방 참여자가 볼 수 있습니다.</p>
          {cover && <button type="button" className="secondary" disabled={busy || Boolean(changeCover.attempt)}
            onClick={() => { setCover(null); setOriginal(undefined); setCoverConfirmed(false); setFileError('') }}>기본 이미지로 복원</button>}
        </div>
      </div>
      {fileError && <p className="error" role="alert">{fileError}</p>}
      {preparing && <p role="status">이미지를 준비하는 중입니다.</p>}
      {coverConfirmed && <p className="muted" role="status">대표 이미지를 저장했습니다.</p>}
      <ActionStatus action={changeCover} online={online && !busy} label="이미지" />
      <label htmlFor={id}>채팅방 이름</label>
      <input id={id} value={name} maxLength={80} readOnly={busy || Boolean(rename.attempt)}
        onCompositionStart={() => { composing.current = true }} onCompositionEnd={() => { composing.current = false }}
        onChange={(event) => { setName(event.target.value); setNameConfirmed(false) }} />
      {nameConfirmed && <p className="muted" role="status">채팅방 이름을 저장했습니다.</p>}
      <ActionStatus action={rename} online={online && !busy} label="이름" />
      <div className="group-actions">
        <button className="primary" disabled={!canSave}>저장</button>
        <button type="button" className="secondary" disabled={busy} onClick={close}>닫기</button>
      </div>
    </form>
  </Modal>
}
