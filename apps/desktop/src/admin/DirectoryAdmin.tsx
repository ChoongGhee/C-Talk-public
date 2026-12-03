import { invoke } from '@tauri-apps/api/core'
import { useEffect, useMemo, useState, type FormEvent } from 'react'
import { errorMessage } from '../messenger/bridge'
import type { DirectoryMember, Organization } from '../messenger/MemberDirectory'
import { Modal } from '../ui'

type User = DirectoryMember & { login?: string; disabled: boolean }
type Editor = { kind: 'user'; user?: User } | { kind: 'password'; user: User }
  | { kind: 'org'; org?: Organization } | { kind: 'delete'; org: Organization }
type Request = { action: string } & Record<string, unknown>
const admin = <T,>(request: Request) => invoke<T>('admin_request', { request })

async function accounts() {
  const users: User[] = []
  let cursor: string | null = null
  do {
    const page: { items: User[]; nextCursor: string | null } = await admin({
      action: 'list', resource: 'users', cursor,
    })
    users.push(...page.items)
    cursor = page.nextCursor
  } while (cursor)
  return users
}

const compareName = new Intl.Collator('ko')

export function DirectoryAdmin({ organizations, ownId, revision }: {
  organizations: boolean
  ownId?: string
  revision: number
}) {
  const [users, setUsers] = useState<User[]>([])
  const [orgs, setOrgs] = useState<Organization[]>([])
  const [scope, setScope] = useState('all')
  const [folded, setFolded] = useState<string[]>([])
  const [query, setQuery] = useState('')
  const [editor, setEditor] = useState<Editor | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [changes, refresh] = useState(0)

  useEffect(() => {
    let active = true
    setLoading(true)
    setError('')
    void Promise.all([accounts(), admin<Organization[]>({ action: 'organizations' })])
      .then(([loadedUsers, loadedOrgs]) => {
        if (!active) return
        setUsers(loadedUsers)
        setOrgs(loadedOrgs)
        setScope((selected) => selected === 'all' || selected === 'unassigned'
          || loadedOrgs.some((org) => org.organizationId === selected) ? selected : 'all')
      })
      .catch((cause) => { if (active) setError(errorMessage(cause)) })
      .finally(() => { if (active) setLoading(false) })
    return () => { active = false }
  }, [changes, revision])

  const map = useMemo(() => new Map(orgs.map((org) => [org.organizationId, org])), [orgs])
  const children = useMemo(() => {
    const result = new Map<string | null, Organization[]>()
    for (const org of orgs) {
      const siblings = result.get(org.parentId) ?? []
      siblings.push(org)
      result.set(org.parentId, siblings)
    }
    for (const siblings of result.values())
      siblings.sort((a, b) => a.sortOrder - b.sortOrder || compareName.compare(a.name, b.name))
    return result
  }, [orgs])
  const org = map.get(scope)
  const assigned = org ? users.filter((user) => user.profile.organizationId === org.organizationId).length : 0
  const term = query.trim().toLocaleLowerCase('ko')
  const visible = users.filter((user) => {
    const belongs = scope === 'all' || (scope === 'unassigned'
      ? !user.profile.organizationId : scope === user.profile.organizationId)
    return belongs && [user.displayName, user.login, user.profile.email, user.profile.jobGrade, user.profile.position]
      .some((value) => value?.toLocaleLowerCase('ko').includes(term))
  }).sort((a, b) => compareName.compare(a.displayName, b.displayName))

  function node(item: Organization) {
    const descendants = children.get(item.organizationId)
    const expanded = !folded.includes(item.organizationId)
    return <li key={item.organizationId}>
      <div className="admin-org-item">
        {descendants?.length ? <button type="button" aria-label={item.name + (expanded ? ' 접기' : ' 펼치기')}
          aria-expanded={expanded} onClick={() => setFolded((ids) => expanded
            ? [...ids, item.organizationId] : ids.filter((id) => id !== item.organizationId))}>{expanded ? '▾' : '▸'}</button>
          : <span />}
        <button type="button" aria-current={scope === item.organizationId ? 'true' : undefined}
          onClick={() => setScope(item.organizationId)}>{item.name}{item.active ? '' : ' (비활성)'}</button>
      </div>
      {expanded && descendants && <ul>{descendants.map(node)}</ul>}
    </li>
  }

  return <section className="admin-directory">
    <aside aria-label="조직도">
      <button type="button" aria-current={scope === 'all' ? 'true' : undefined} onClick={() => setScope('all')}>전체 사용자</button>
      <button type="button" aria-current={scope === 'unassigned' ? 'true' : undefined} onClick={() => setScope('unassigned')}>소속 미지정</button>
      <ul>{(children.get(null) ?? []).map(node)}</ul>
    </aside>
    <div className="admin-directory-content">
      <header className="admin-directory-toolbar">
        <h2>{org?.name ?? (scope === 'unassigned' ? '소속 미지정' : '전체 사용자')}</h2>
        {organizations ? <>
          <button type="button" className="primary" disabled={loading || !!error} onClick={() => setEditor({ kind: 'org' })}>조직 추가</button>
          {org && <>
            <button type="button" className="admin-action" onClick={() => setEditor({ kind: 'org', org })}>조직 수정</button>
            <button type="button" className="admin-action" onClick={() => setEditor({ kind: 'delete', org })}>조직 삭제</button>
          </>}
        </> : <button type="button" className="primary" disabled={loading || !!error} onClick={() => setEditor({ kind: 'user' })}>계정 추가</button>}
      </header>
      {notice && <p role="status">{notice}</p>}
      {error && <p role="alert" className="error">{error}</p>}
      {loading && <p role="status">조직과 사용자를 불러오는 중입니다.</p>}
      {!loading && !error && <>
        <label className="admin-directory-search">사용자 검색
          <input type="search" value={query} onChange={(event) => setQuery(event.target.value)} />
        </label>
        {visible.length ? <div className="admin-table"><table>
          <thead><tr>{['이름', '로그인 ID', '소속', '직급 · 직책', '권한 · 상태', ...(!organizations ? ['관리'] : [])]
            .map((label) => <th key={label} scope="col">{label}</th>)}</tr></thead>
          <tbody>{visible.map((user) => <tr key={user.userId}>
            <td>{user.displayName}</td><td>{user.login ?? '—'}</td>
            <td>{map.get(user.profile.organizationId ?? '')?.name ?? '미지정'}</td>
            <td>{[user.profile.jobGrade, user.profile.position].filter(Boolean).join(' · ') || '—'}</td>
            <td>{user.role === 'ADMIN' ? '관리자' : '일반'} · {user.disabled ? '비활성' : '활성'}</td>
            {!organizations && <td>
              <button type="button" className="admin-action" onClick={() => setEditor({ kind: 'user', user })}>수정</button>
              <button type="button" className="admin-action" disabled={user.userId === ownId}
                onClick={() => setEditor({ kind: 'password', user })}>비밀번호 초기화</button>
            </td>}
          </tr>)}</tbody>
        </table></div> : <p className="empty">표시할 사용자가 없습니다.</p>}
      </>}
    </div>
    {editor && <DirectoryEditor editor={editor} orgs={orgs} preferred={org?.organizationId}
      ownId={ownId} assigned={assigned} close={() => setEditor(null)} saved={(message) => {
        setEditor(null)
        setNotice(message)
        refresh((value) => value + 1)
      }} />}
  </section>
}

function DirectoryEditor({ editor, orgs, preferred, ownId, assigned, close, saved }: {
  editor: Editor
  orgs: Organization[]
  preferred?: string
  ownId?: string
  assigned: number
  close: () => void
  saved: (message: string) => void
}) {
  const [working, setWorking] = useState(false)
  const [error, setError] = useState('')
  const user = editor.kind === 'user' ? editor.user : undefined
  const org = editor.kind === 'org' || editor.kind === 'delete' ? editor.org : undefined
  const accessEditable = !user || user.userId !== ownId
  const title = editor.kind === 'user' ? (user ? '사용자 수정' : '계정 추가')
    : editor.kind === 'password' ? '비밀번호 초기화'
    : editor.kind === 'delete' ? '조직 삭제' : org ? '조직 수정' : '조직 추가'
  const options = (filter: (item: Organization) => boolean) => orgs.filter(filter)
    .map((item) => <option key={item.organizationId} value={item.organizationId}>{item.name}{item.active ? '' : ' (비활성)'}</option>)

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (working) return
    const fields = new FormData(event.currentTarget)
    const value = (key: string) => String(fields.get(key) ?? '')
    const optional = (key: string) => value(key).trim() || null
    const checked = (key: string) => fields.has(key)
    const profile = {
      organizationId: optional('organizationId'), email: optional('email'),
      jobGrade: optional('jobGrade'), position: optional('position'), bio: optional('bio'),
    }
    setError('')
    let request: Request
    if (editor.kind === 'user') {
      const displayName = value('displayName').trim()
      const role = value('role')
      const disabled = checked('disabled')
      if (user && accessEditable && (role !== user.role || disabled !== user.disabled) && !checked('confirmAccess')) {
        setError('권한 또는 계정 상태 변경을 확인해 주세요.')
        return
      }
      request = user ? { action: 'update_user', userId: user.userId, changes: {
        displayName, profile,
        ...(accessEditable && role !== user.role ? { role } : {}),
        ...(accessEditable && disabled !== user.disabled ? { disabled } : {}),
      } } : { action: 'create_user', user: {
        login: value('login').trim(), displayName, password: value('password'), role, profile,
      } }
    } else if (editor.kind === 'password') {
      request = { action: 'reset_password', userId: editor.user.userId, changes: { password: value('password') } }
    } else if (editor.kind === 'delete') {
      request = { action: 'delete_organization', organizationId: editor.org.organizationId,
        changes: { moveMembersTo: optional('moveMembersTo') } }
    } else {
      request = {
        action: org ? 'update_organization' : 'create_organization',
        ...(org ? { organizationId: org.organizationId } : {}),
        organization: { name: value('name').trim(), parentId: optional('parentId'),
          sortOrder: Number(value('sortOrder')), active: checked('active') },
      }
    }
    setWorking(true)
    try {
      await admin(request)
      saved(editor.kind === 'delete' ? '조직을 삭제하고 소속을 정리했습니다.'
        : editor.kind === 'password' ? '임시 비밀번호를 설정하고 기존 세션을 종료했습니다.' : '변경 사항을 저장했습니다.')
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setWorking(false)
    }
  }
  return <Modal title={title} close={() => { if (!working) close() }}>
    <form className="native-dialog admin-edit-form" onSubmit={(event) => void save(event)}>
      {editor.kind === 'user' && <>
        <label>로그인 ID<input name="login" defaultValue={user?.login ?? ''} required={!user}
          maxLength={128} readOnly={!!user} /></label>
        <label>이름<input name="displayName" required maxLength={256} defaultValue={user?.displayName} /></label>
        {!user && <label>초기 비밀번호<input name="password" type="password" autoComplete="new-password"
          minLength={12} maxLength={1024} required /></label>}
        <label>이메일<input name="email" type="email" maxLength={254} defaultValue={user?.profile.email ?? ''} /></label>
        <label>소속 조직<select name="organizationId" aria-label="소속 조직" defaultValue={user ? user.profile.organizationId ?? '' : preferred ?? ''}>
          <option value="">미지정</option>{options((item) => item.active || item.organizationId === user?.profile.organizationId)}
        </select></label>
        <label>직급<input name="jobGrade" maxLength={128} defaultValue={user?.profile.jobGrade ?? ''} /></label>
        <label>직책<input name="position" maxLength={128} defaultValue={user?.profile.position ?? ''} /></label>
        <label>프로필 소개<input name="bio" maxLength={1024} defaultValue={user?.profile.bio ?? ''} /></label>
        <label>권한<select name="role" aria-label="권한" disabled={!accessEditable} defaultValue={user?.role ?? 'USER'}>
          <option value="USER">일반 사용자</option><option value="ADMIN">관리자</option>
        </select></label>
        {user && <label><input type="checkbox" name="disabled" disabled={!accessEditable} defaultChecked={user.disabled} /> 계정 비활성화</label>}
        {user && accessEditable && <label><input type="checkbox" name="confirmAccess" /> 권한·상태 변경 시 현재 세션 종료 확인</label>}
      </>}
      {editor.kind === 'password' && <>
        <p>{editor.user.displayName} 계정의 기존 세션을 종료합니다. 다음 로그인 때 임시 비밀번호를 변경해야 합니다.</p>
        <label>임시 비밀번호<input name="password" type="password" autoComplete="new-password" minLength={12} maxLength={1024} required /></label>
        <label><input type="checkbox" required /> 비밀번호 초기화 확인</label>
      </>}
      {editor.kind === 'org' && <>
        <label>조직명<input name="name" defaultValue={org?.name} required maxLength={256} /></label>
        <label>상위 조직<select name="parentId" aria-label="상위 조직" defaultValue={org ? org.parentId ?? '' : preferred ?? ''}>
          <option value="">최상위</option>{options((item) => item.organizationId !== org?.organizationId)}
        </select></label>
        <label>표시 순서<input name="sortOrder" type="number" required min={0} max={2147483647} defaultValue={org?.sortOrder ?? 0} /></label>
        <label><input type="checkbox" name="active" defaultChecked={org?.active ?? true} /> 활성 조직</label>
      </>}
      {editor.kind === 'delete' && <>
        <p>‘{editor.org.name}’에 직접 소속된 사용자 {assigned}명의 소속을 변경합니다. 하위 조직은 한 단계 위로 이동합니다.</p>
        <label>사용자 이동 대상<select name="moveMembersTo" aria-label="사용자 이동 대상">
          <option value="">미지정 처리</option>{options((item) => item.active && item.organizationId !== editor.org.organizationId)}
        </select></label>
        <label><input type="checkbox" required /> 조직 삭제 확인</label>
      </>}
      {error && <p role="alert" className="error">{error}</p>}
      <div className="group-actions">
        <button className="primary" disabled={working}>{editor.kind === 'delete' ? '삭제' : '저장'}</button>
        <button type="button" className="secondary" onClick={close} disabled={working}>취소</button>
      </div>
    </form>
  </Modal>
}
