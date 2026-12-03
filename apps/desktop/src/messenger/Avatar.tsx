import type { Member } from './bridge'

export function Avatar({ member }: { member: Member }) {
  return (
    <span className="avatar initials" aria-hidden="true">
      {member.name.slice(0, 1)}
    </span>
  )
}
