import { useEffect, useId, useMemo, useRef, useState, type FormEvent } from 'react'
import { Modal } from '../ui'
import { Avatar } from './Avatar'
import { errorMessage, type Member, type Room } from './bridge'
import type { DirectoryMember, DirectorySnapshot } from './MemberDirectory'
import { nativeChat, trackedCommand, type TrackedCommand } from './nativeChat'
import { useChat } from './store'

type RoomAction = ReturnType<typeof useRoomAction>

function useRoomAction(done: (roomId: string | null) => void) {
  const [attempt, setAttempt] = useState<TrackedCommand | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const running = useRef(false)
  async function run(command: TrackedCommand, retry = false) {
    if (running.current) return
    running.current = true
    setAttempt(command)
    setBusy(true)
    setError('')
    try {
      const receipt = await nativeChat.track(command, retry)
      if (receipt?.outcome === 'committed') {
        setAttempt(null)
        done(receipt.roomId)
      } else if (receipt?.outcome === 'rejected') {
        setAttempt(null)
        setError('요청이 거부되었습니다. ' + (receipt.error?.code ?? ''))
      }
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      running.current = false
      setBusy(false)
    }
  }
  return { attempt, busy, error, run }
}

function ActionStatus({ action, online }: { action: RoomAction; online: boolean }) {
  return <>
    {action.error && <p role="alert">{action.error}</p>}
    {action.busy && <p role="status">서버 응답을 기다리는 중입니다.</p>}
    {!action.busy && action.attempt && <div>
      <p role="status">요청 결과를 확인하지 못했습니다.</p>
      <button type="button" className="primary" disabled={!online}
        onClick={() => { if (action.attempt) void action.run(action.attempt, true) }}>다시 확인하고 재시도</button>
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
    & Partial<Pick<DirectoryMember, 'profile'>>)[]>([])
  const [error, setError] = useState('')
  const [query, setQuery] = useState('')
  const label = useId()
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
    for (const user of directory?.members ?? fallback) {
      if (excluded.includes(user.userId) || !user.displayName.toLocaleLowerCase('ko').includes(term)) continue
      const profile = user.profile
      const name = path(profile?.organizationId ?? null)
      const group = grouped.get(name) ?? []
      group.push({ ...user, detail: profile?.jobGrade ?? null })
      grouped.set(name, group)
    }
    return Array.from(grouped).sort(([a], [b]) => a.localeCompare(b, 'ko'))
  }, [directory, excluded, fallback, query])
  const people = directory?.members ?? fallback
  return <>
    <label htmlFor={label}>참여자 검색</label>
    <input id={label} value={query} onChange={(event) => setQuery(event.target.value)} />
    <div className="group-picker">
      {groups.map(([organization, users]) => <fieldset key={organization} disabled={disabled}>
        <legend>{organization}</legend>
        {users.map(({ userId, displayName, detail }) => <label key={userId}>
          <input type="checkbox" checked={selected.includes(userId)} onChange={(event) =>
            update(event.target.checked ? [...selected, userId] : selected.filter((id) => id !== userId))
          } /> <span>{displayName}{detail && <small> · {detail}</small>}</span>
        </label>)}
      </fieldset>)}
      {!groups.length && <p className="empty">{error || '선택할 참여자가 없습니다.'}</p>}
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

export function RoomMembers({ room, members, directory, close, startGroup }: {
  room?: Room
  members: Member[]
  directory: DirectorySnapshot | null
  close: () => void
  startGroup: (peer: Member) => void
}) {
  const ownId = useChat((state) => state.user?.id)
  const online = useChat((state) => state.online)
  const [mode, setMode] = useState<'members' | 'invite' | 'rename' | 'leave'>('members')
  const [name, setName] = useState(room?.name ?? '')
  const [selected, setSelected] = useState<string[]>([])
  const action = useRoomAction(close)
  const group = room?.kind === 'group'
  const peer = room?.kind === 'direct' && !room.selfChat && !room.archived
    ? members.find((member) => member.id !== ownId)
    : undefined
  const owner = members.some((member) => member.id === ownId && member.roomRole === 'owner')
  function submit(event: FormEvent) {
    event.preventDefault()
    if (!room || !online || action.attempt || mode === 'members') return
    if (mode === 'invite' && selected.length)
      void action.run(trackedCommand(room.id, 'room.members.set', { addUserIds: selected, removeUserIds: [] }))
    if (mode === 'rename' && name.trim())
      void action.run(trackedCommand(room.id, 'room.rename', { name: name.trim() }))
    if (mode === 'leave')
      void action.run(trackedCommand(room.id, 'room.leave', {}))
  }
  return <Modal title={mode === 'members' ? '대화 참여자 · ' + members.length
    : mode === 'invite' ? '멤버 초대' : mode === 'rename' ? '대화방 이름 변경' : '대화방 나가기'}
    close={() => { if (!action.busy) close() }}>
    <form className="native-dialog" onSubmit={submit}>
      {mode === 'members' && <>
        <div className="group-picker">{members.map((member) => <div className="person" key={member.id}>
          <Avatar member={member} /><b>{member.name}</b>
          {member.id === ownId && <small>나</small>}
          {group && member.roomRole === 'owner' && <small>방장</small>}
        </div>)}</div>
        {group && <div className="group-actions">
          {owner && !room?.archived && <>
            <button type="button" className="primary" disabled={!online} onClick={() => setMode('invite')}>멤버 초대</button>
            <button type="button" className="secondary" disabled={!online} onClick={() => setMode('rename')}>이름 변경</button>
          </>}
          <button type="button" className="secondary" disabled={!online} onClick={() => setMode('leave')}>대화방 나가기</button>
        </div>}
        {peer && <button type="button" className="primary" disabled={!online}
          onClick={() => startGroup(peer)}>새 그룹 대화</button>}
      </>}
      {mode === 'invite' && <>
        <p>새 참여자는 이 방의 기존 대화 기록을 볼 수 있습니다.</p>
        <MemberPicker directory={directory} excluded={members.map((member) => member.id)}
          selected={selected} update={setSelected} disabled={Boolean(action.attempt)} />
      </>}
      {mode === 'rename' && <label>방 이름<input required maxLength={80} value={name}
        disabled={Boolean(action.attempt)} onChange={(event) => setName(event.target.value)} /></label>}
      {mode === 'leave' && <p>‘{room?.name}’에서 나가시겠습니까?</p>}
      <ActionStatus action={action} online={online} />
      {mode !== 'members' && !action.attempt && <div className="group-actions">
        <button className="primary" disabled={!online || (mode === 'invite' && !selected.length)
          || (mode === 'rename' && !name.trim())}>{mode === 'invite' ? '초대' : mode === 'rename' ? '저장' : '나가기'}</button>
        <button type="button" className="secondary" onClick={() => setMode('members')}>취소</button>
      </div>}
    </form>
  </Modal>
}
