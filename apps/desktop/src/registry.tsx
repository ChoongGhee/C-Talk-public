import type { ComponentType } from 'react'
import { MessageCircleMore, FlaskConical, Shield, type LucideIcon } from 'lucide-react'
import { Messenger } from './messenger/Messenger'
import { Admin } from './admin/Admin'
import type { NetworkUpdate } from './messenger/bridge'

type Feature = {
  id: string
  label: string
  icon: LucideIcon
  Screen: ComponentType<{ network: NetworkUpdate | null }>
  admin?: boolean
}
export function register(features: Feature[]) {
  if (new Set(features.map((f) => f.id)).size !== features.length)
    throw Error('중복 모듈 ID')
  return features
}
export const features = register([
  {
    id: 'messenger',
    label: '메시지',
    icon: MessageCircleMore,
    Screen: Messenger,
  },
  {
    id: 'admin',
    label: '관리자',
    icon: Shield,
    admin: true,
    Screen: Admin,
  },
  ...(import.meta.env.DEV
    ? [
        {
          id: 'registry-test',
          label: '모듈 검증',
          icon: FlaskConical,
          Screen: () => (
            <main className="module-test">
              <h1>모듈 검증</h1>
              <p>개발 전용 모듈이 등록되었습니다.</p>
            </main>
          ),
        },
      ]
    : []),
])
