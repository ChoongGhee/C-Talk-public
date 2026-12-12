import { Component, useEffect, useState, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { Moon, Sun } from 'lucide-react'
import { features } from './registry'
import { enableNativeBridge, errorMessage, messenger, type NetworkUpdate, type OpenMessageUpdate } from './messenger/bridge'
import { updateNativeSession } from './messenger/nativeChat'
import { useChat } from './messenger/store'
import { observeFrontend, trace } from './diagnostics'
import { DiagnosticsButton } from './ui'
import { AppUpdate } from './AppUpdate'
import { TextContextMenu } from './TextContextMenu'
import logo from '../src-tauri/icons/icon.png'
import './style.css'

function App() {
  const [active, setActive] = useState(features[0].id)
  const [dark, setDark] = useState(
    () => localStorage.getItem('ctalk.theme') === 'dark',
  )
  const [network, setNetwork] = useState<NetworkUpdate | null>(null)
  const [target, setTarget] = useState<OpenMessageUpdate | null>(null)
  const [updateVersion, setUpdateVersion] = useState<string | null>(null)
  const available = features.filter((feature) => !feature.admin || network?.snapshot?.user?.role === 'ADMIN')
  const current = available.find((feature) => feature.id === active) ?? features[0]
  const Screen = current.Screen

  useEffect(() => {
    if (!messenger.available()) {
      useChat.setState({ error: '대화 기능은 C:Talk 데스크톱 앱에서 열 수 있습니다.' })
      return
    }
    trace('react_ready')
    let live = true
    let signedIn = false
    const subscription = messenger.subscribe((update) => {
      if (!live) return
      if (update.kind === 'network') {
        if (!signedIn && update.snapshot?.user) trace('main_requested')
        if (signedIn && !update.snapshot?.user) trace('auth_state_changed', { from: 'authenticated', to: 'signed_out' })
        signedIn = Boolean(update.snapshot?.user)
        enableNativeBridge()
        updateNativeSession(update.snapshot)
        useChat.getState().network(update.snapshot)
        setNetwork(update)
        if (update.snapshot?.user?.role !== 'ADMIN') {
          setActive((id) => id === 'admin' ? 'messenger' : id)
        }
      } else if (update.kind === 'open_message') {
        setActive('messenger')
        setTarget(update)
      } else if (update.kind === 'client_update') {
        setUpdateVersion(update.version)
      } else {
        useChat.getState().update(update)
      }
    })
    void subscription.ready
      .then(() => { if (live) return useChat.getState().initialize() })
      .catch((cause) => { if (live) useChat.setState({ error: errorMessage(cause) }) })
    return () => {
      live = false
      subscription.close()
    }
  }, [])

  useEffect(() => {
    if (!target) return
    setTarget(null)
    const account = useChat.getState().user?.id
    const { roomId, messageId } = target
    if (!account || !useChat.getState().rooms.some((room) => room.id === roomId)) return
    void (async () => {
      await useChat.getState().select(roomId)
      if (!messageId || useChat.getState().user?.id !== account || useChat.getState().roomId !== roomId) return
      let found = false
      try { found = await useChat.getState().goToMessage(roomId, messageId) }
      catch { /* Keep the locally loaded room if context cannot be retrieved. */ }
      if (!found && useChat.getState().user?.id === account && useChat.getState().roomId === roomId) {
        useChat.setState({ error: '알림에 해당하는 메시지를 열 수 없습니다.' })
      }
    })()
  }, [target])

  return (
    <div className="shell" data-theme={dark ? 'dark' : 'light'}>
      <nav className="rail" aria-label="모듈 탐색">
        <img className="wordmark" src={logo} alt="C:Talk" />
        <div className="rail-line" />
        {available.map((f) => (
          <button
            key={f.id}
            className={'rail-link ' + (current.id === f.id ? 'active' : '')}
            aria-current={current.id === f.id ? 'page' : undefined}
            onClick={() => { trace('menu_selected'); setActive(f.id) }}
            title={f.label}
          >
            <f.icon size={21} />
            <span>{f.label}</span>
          </button>
        ))}
        <div className="rail-bottom">
          <AppUpdate key={updateVersion} version={updateVersion} />
          <button
            className="icon theme"
            aria-label={dark ? '라이트 테마' : '다크 테마'}
            title={dark ? '라이트 테마' : '다크 테마'}
            onClick={() => {
              setDark(!dark)
              localStorage.setItem('ctalk.theme', dark ? 'light' : 'dark')
            }}
          >
            {dark ? <Sun /> : <Moon />}
          </button>
        </div>
      </nav>
      <Screen network={network} />
    </div>
  )
}
class AppBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false }
  static getDerivedStateFromError() { return { failed: true } }
  componentDidCatch() { trace('render_failed') }
  render() {
    return this.state.failed
      ? <main className="connection-screen"><section className="connection-panel">
        <p role="alert">C:Talk 화면을 표시하지 못했습니다.</p><DiagnosticsButton />
      </section></main>
      : this.props.children
  }
}

observeFrontend()
for (const type of ['dragover', 'drop'] as const) {
  document.addEventListener(type, (event) => {
    if (event.dataTransfer?.types.includes('Files')) event.preventDefault()
  })
}
createRoot(document.getElementById('root')!).render(<AppBoundary><App /><TextContextMenu /></AppBoundary>)
