import { ProfileImageButton } from './ProfileImage'
import { memo, useMemo, useState, type KeyboardEvent, type MouseEvent, type RefObject } from 'react'
import { ChevronDown, ChevronRight, Info, MessageCircle } from 'lucide-react'
import { ContextMenu, MenuItem, useContextMenu } from '../ContextMenu'
import { IconButton, Modal, SearchField } from '../ui'
import { Avatar, Presence } from './Avatar'
import './MemberDirectory.css'

export type DirectoryMember = {
  userId: string
  displayName: string
  role: 'USER' | 'ADMIN'
  avatarJpeg?: string
  profile: {
    organizationId: string | null
    email: string | null
    jobGrade: string | null
    position: string | null
    bio: string | null
  }
}

export type Organization = {
  organizationId: string
  parentId: string | null
  name: string
  sortOrder: number
  active: boolean
}

export type DirectorySnapshot = {
  organizations: Organization[]
  members: DirectoryMember[]
}

type Props = {
  directory: DirectorySnapshot | null
  status: 'loading' | 'ready' | 'unavailable'
  selfId?: string
  selectedUserId?: string | null
  onSelect: (member: DirectoryMember) => void
  onProfile: (userId: string) => void
  searchRef?: RefObject<HTMLInputElement | null>
}

const nameOrder = new Intl.Collator('ko')

export const MemberDirectory = memo(function MemberDirectory({
  directory, status, selfId, selectedUserId, onSelect, onProfile, searchRef,
}: Props) {
  const [query, setQuery] = useState('')
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set())
  const menu = useContextMenu<string>()
  const tree = useMemo(() => {
    const organizations = new Map(directory?.organizations.map((org) => [org.organizationId, org]))
    const children = new Map<string | null, Organization[]>()
    const members = new Map<string | null, DirectoryMember[]>()
    const active = (id: string | null) => {
      const seen = new Set<string>()
      for (let current = id; current; ) {
        const org = organizations.get(current)
        if (!org?.active || seen.has(current)) return false
        seen.add(current)
        current = org.parentId
      }
      return true
    }
    for (const org of organizations.values()) {
      if (!active(org.organizationId)) continue
      const siblings = children.get(org.parentId) ?? []
      siblings.push(org)
      children.set(org.parentId, siblings)
    }
    for (const siblings of children.values()) {
      siblings.sort((a, b) => a.sortOrder - b.sortOrder || nameOrder.compare(a.name, b.name))
    }
    for (const member of directory?.members ?? []) {
      const id = active(member.profile.organizationId) ? member.profile.organizationId : null
      const colleagues = members.get(id) ?? []
      colleagues.push(member)
      members.set(id, colleagues)
    }
    return { organizations, children, members }
  }, [directory])
  const term = query.trim().toLocaleLowerCase('ko')
  const hits = term ? directory?.members.filter(({ displayName, profile }) =>
    [displayName, profile.jobGrade, profile.position].some((value) =>
      value?.toLocaleLowerCase('ko').includes(term))) ?? [] : []
  const menuMember = directory?.members.find((member) => member.userId === menu.target?.value)
  function openMemberMenu(event: MouseEvent<HTMLLIElement> | KeyboardEvent<HTMLLIElement>, id: string) {
    const button = event.target instanceof Element ? event.target.closest('button') : null
    menu.open(event, id, button ?? event.currentTarget.querySelector<HTMLElement>('.directory-person-name') ?? event.currentTarget)
  }
  const orgName = (member: DirectoryMember) =>
    tree.organizations.get(member.profile.organizationId ?? '')?.name
  const memberRow = (member: DirectoryMember, showOrganization = false) => (
    <li key={member.userId} className={'directory-person' + (selectedUserId === member.userId ? ' current' : '')}
      onContextMenu={(event) => openMemberMenu(event, member.userId)}
      onKeyDown={(event) => openMemberMenu(event, member.userId)}>
      <button
        type="button"
        className="directory-person-name"
        aria-label={member.userId === selfId ? '나와 대화하기' : undefined}
        title={member.userId === selfId ? '나와 대화하기' : undefined}
        onClick={() => onSelect(member)}
      >
        <Avatar member={{ id: member.userId, name: member.displayName }} presence />
        <span className="directory-person-label">
          <strong>{member.displayName}{member.userId === selfId ? ' (나)' : ''}</strong>
          <small>{[showOrganization ? orgName(member) : null, member.profile.jobGrade].filter(Boolean).join(' · ')}</small>
        </span>
      </button>
      <IconButton className="icon directory-profile" label={member.displayName + ' 프로필'}
        title="프로필 보기" onClick={() => onProfile(member.userId)}><Info size={15} /></IconButton>
    </li>
  )
  function renderBranch(org: Organization) {
    const isOpen = !collapsed.has(org.organizationId)
    return (
      <li key={org.organizationId}>
        <button type="button" className="directory-branch" aria-expanded={isOpen} onClick={() => {
          setCollapsed((previous) => {
            const next = new Set(previous)
            if (next.has(org.organizationId)) next.delete(org.organizationId)
            else next.add(org.organizationId)
            return next
          })
        }}>
          {isOpen ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
          <span>{org.name}</span>
        </button>
        {isOpen && <ul className="directory-children">
          {(tree.members.get(org.organizationId) ?? []).map((member) => memberRow(member))}
          {(tree.children.get(org.organizationId) ?? []).map(renderBranch)}
        </ul>}
      </li>
    )
  }
  return (
    <>
      <SearchField label="멤버 검색" value={query} onChange={setQuery} inputRef={searchRef} />
      <div className="room-groups">
        {status === 'loading' && <p className="empty" role="status">조직도를 불러오는 중입니다.</p>}
        {status === 'unavailable' && <p className="empty">조직도 정보를 불러오지 못했습니다.</p>}
        {directory && (term
          ? hits.length > 0
            ? <ul className="directory-tree">{hits.map((member) => memberRow(member, true))}</ul>
            : <p className="empty">검색 결과가 없습니다.</p>
          : <ul className="directory-tree">
            {(tree.children.get(null) ?? []).map(renderBranch)}
            {tree.members.has(null) && <li>
              <p className="group-title">소속 미지정</p>
              <ul>{tree.members.get(null)?.map((member) => memberRow(member))}</ul>
            </li>}
            {!tree.children.has(null) && !tree.members.has(null) && <li className="empty">표시할 멤버가 없습니다.</li>}
          </ul>
        )}
      </div>
      {menu.target && menuMember && <ContextMenu key={menu.target.version} anchor={menu.target.anchor}
        label="멤버 메뉴" close={menu.close}>
        {(dismiss) => <>
          <MenuItem onClick={() => { dismiss(); onProfile(menuMember.userId) }}><Info size={15} />프로필 보기</MenuItem>
          <MenuItem onClick={() => { dismiss(true); onSelect(menuMember) }}><MessageCircle size={15} />
            {menuMember.userId === selfId ? '나와 대화하기' : '1:1 대화 시작'}
          </MenuItem>
        </>}
      </ContextMenu>}

    </>
  )
})

export function MemberProfileDialog({ member: profile, directory, selfId, onSelect, close }: {
  member: DirectoryMember; directory: DirectorySnapshot | null; selfId?: string
  onSelect: (member: DirectoryMember) => void; close: () => void
}) {
  const organization = directory?.organizations.find(({ organizationId }) => organizationId === profile.profile.organizationId)?.name
  return <Modal title={profile.displayName} close={close}>
    <div className="person"><Avatar member={{ id: profile.userId, name: profile.displayName }} presence />
      <b>{profile.displayName}</b>
      <Presence userId={profile.userId} label />
    </div>
    <dl className="directory-profile-details">
      {(organization || profile.profile.jobGrade || profile.profile.position) && <>
        <dt>소속</dt><dd>{[organization, profile.profile.jobGrade, profile.profile.position].filter(Boolean).join(' · ')}</dd>
      </>}
      {profile.profile.email && <><dt>이메일</dt><dd>{profile.profile.email}</dd></>}
      {profile.profile.bio && <><dt>소개</dt><dd>{profile.profile.bio}</dd></>}
    </dl>
    {profile.avatarJpeg && <ProfileImageButton key={profile.userId} id={profile.userId}
      thumbnail={profile.avatarJpeg} title={profile.displayName + ' 프로필 사진'} />}
    {profile.userId === selfId && <button type="button" className="primary" onClick={() => {
      close()
      onSelect(profile)
    }}>나와 대화하기</button>}
  </Modal>
}
