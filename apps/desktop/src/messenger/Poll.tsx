import { useEffect, useRef, useState, type FormEvent } from 'react'
import { BarChart3, Check, Plus, X } from 'lucide-react'
import {
  errorMessage,
  messenger,
  type Message,
  type PollSnapshot,
} from './bridge'
import { nativeChat, trackedCommand, type TrackedCommand } from './nativeChat'
import { useChat } from './store'
import { pollTotals } from './pollResults'
import { Modal } from '../ui'

export function PollComposer({
  roomId,
  canPublish,
  close,
  submitted,
}: {
  roomId: string
  canPublish: boolean
  close: () => void
  submitted: () => void
}) {
  const native = useChat((state) => state.native)
  const createRelayPoll = useChat((state) => state.createRelayPoll)
  const [title, setTitle] = useState('')
  const supportsMultiple = useChat((state) => state.rooms.find((room) => room.id === roomId)?.multiplePolls)
  const [multiple, setMultiple] = useState(false)
  const [anonymous, setAnonymous] = useState(false)
  const [options, setOptions] = useState([
    { id: 0, label: '' },
    { id: 1, label: '' },
  ])
  const nextId = useRef(2)
  const optionRows = useRef<HTMLDivElement>(null)
  const submitting = useRef(false)
  const [attempt, setAttempt] = useState<TrackedCommand | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const locked = busy || Boolean(attempt)

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!canPublish || submitting.current) return
    const labels = options.map((option) => option.label.trim())
    const question = title.trim()
    if (!question || labels.some((label) => !label)) {
      setError('제목과 모든 선택지를 입력해 주세요.')
      return
    }
    if (new Set(labels).size !== labels.length) {
      setError('선택지는 서로 달라야 합니다.')
      return
    }
    submitting.current = true
    setBusy(true)
    setError('')
    try {
      if (native) {
        const previous = attempt ?? await nativeChat.pendingPoll(roomId, question, labels, anonymous, multiple)
        const command = previous ?? trackedCommand(roomId, multiple ? 'poll.create.multiple'
          : anonymous ? 'poll.create.anonymous' : 'poll.create', {
          ...(multiple ? { anonymous } : {}),
          messageId: crypto.randomUUID(),
          title: question,
          options: labels.map((label) => ({ optionId: crypto.randomUUID(), label })),
        })
        setAttempt(command)
        const receipt = await nativeChat.track(command, Boolean(previous))
        if (!receipt) return
        if (receipt.outcome === 'rejected') {
          setAttempt(null)
          setError('투표 게시가 거부되었습니다.' + (receipt.error ? ' ' + receipt.error.code : ''))
          return
        }
      } else {
        await createRelayPoll(roomId, question, labels)
      }
      submitted()
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      submitting.current = false
      setBusy(false)
    }
  }

  return (
    <form
      className="poll-composer"
      aria-labelledby="poll-composer-title"
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !event.nativeEvent.isComposing && !submitting.current) {
          event.preventDefault()
          event.stopPropagation()
          close()
        }
      }}
      onSubmit={(event) => void submit(event)}
    >
      <header className="poll-composer-head">
        <h2 id="poll-composer-title"><BarChart3 size={16} /> 투표 만들기</h2>
        {native && supportsMultiple ? <select aria-label="선택 방식" value={multiple ? 'multiple' : 'single'}
          disabled={locked} onChange={(event) => setMultiple(event.target.value === 'multiple')}>
          <option value="single">단일 선택</option>
          <option value="multiple">복수 선택</option>
        </select> : <small className="muted">단일 선택</small>}
      </header>
      <label>
        제목
        <input
          autoFocus
          value={title}
          maxLength={200}
          readOnly={locked}
          onChange={(event) => {
            setTitle(event.target.value)
            setError('')
          }}
        />
      </label>
      {native && <label>
        투표 유형
        <select aria-label="투표 유형" value={anonymous ? 'anonymous' : 'named'} disabled={locked}
          onChange={(event) => setAnonymous(event.target.value === 'anonymous')}>
          <option value="named">기명</option>
          <option value="anonymous">익명</option>
        </select>
      </label>}
      <fieldset>
        <legend>선택지</legend>
        <div className="poll-option-list" ref={optionRows}>
          {options.map((option, index) => (
            <div className="poll-option-input" key={option.id}>
              <input
                aria-label={'선택지 ' + (index + 1)}
                placeholder={'선택지 ' + (index + 1)}
                maxLength={100}
                value={option.label}
                readOnly={locked}
                onChange={(event) => {
                  setError('')
                  setOptions(
                    options.map((item) =>
                      item.id === option.id
                        ? { ...item, label: event.target.value }
                        : item,
                    ),
                  )
                }}
              />
              <button
                type="button"
                className="icon"
                aria-label={'선택지 ' + (index + 1) + ' 삭제'}
                disabled={locked || options.length <= 2}
                onClick={() => {
                  setError('')
                  setOptions(options.filter((item) => item.id !== option.id))
                }}
              >
                <X size={15} />
              </button>
            </div>
          ))}
        </div>
      </fieldset>
      <button
        type="button"
        className="secondary"
        disabled={locked || options.length >= 12}
        onClick={() => {
          setError('')
          setOptions([...options, { id: nextId.current++, label: '' }])
          requestAnimationFrame(() => optionRows.current?.lastElementChild?.querySelector('input')?.focus())
        }}
      >
        <Plus size={14} />
        선택지 추가
      </button>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {busy ? <p className="muted" role="status">투표 게시 결과를 확인하는 중입니다.</p>
        : attempt ? <p className="muted" role="status">결과를 다시 확인하면 같은 요청을 조회합니다.</p>
        : !canPublish && <p className="muted" role="status">연결되면 투표를 게시할 수 있습니다.</p>}
      <footer>
        <button type="button" className="secondary" disabled={busy} onClick={close}>
          취소
        </button>
        <button type="submit" className="primary" disabled={busy || !canPublish} aria-busy={busy}>
          {!busy && attempt ? '게시 결과 확인' : '투표 게시'}
        </button>
      </footer>
    </form>
  )
}

export function PollCard({ message }: { message: Message }) {
  const connected = useChat((state) => !state.native || state.online)
  const change = useChat((state) => state.changes['poll:' + message.id])
  const [poll, setPoll] = useState<PollSnapshot | null>(null)
  const [details, setDetails] = useState(false)
  const [error, setError] = useState('')
  const [refresh, setRefresh] = useState(0)
  const [updating, setUpdating] = useState(false)
  useEffect(() => {
    let current = true
    void messenger
      .poll(message.roomId, message.id)
      .then((result) => {
        if (current) setPoll(result)
      })
      .catch((cause) => {
        if (current) setError(errorMessage(cause))
      })
    return () => {
      current = false
    }
  }, [message.roomId, message.id, message.delivery, message.view, change, refresh, connected])

  async function submit(option?: string | null) {
    if (updating) return
    setUpdating(true)
    setError('')
    try {
      if (option === undefined)
        await messenger.closePoll(message.roomId, message.id)
      else if (poll?.multiple)
        await nativeChat.setChoice(message.roomId, message.id, option, option !== null && !poll.selections?.includes(option))
      else await messenger.vote(message.roomId, message.id, option)
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setUpdating(false)
      setRefresh((value) => value + 1)
    }
  }

  const { participants: total, selections } = poll ? pollTotals(poll) : { participants: 0, selections: 0 }
  const selected = (id: string) => poll?.multiple ? Boolean(poll.selections?.includes(id)) : poll?.mine === id
  const summary = total + '명 참여' + (poll?.multiple ? ' · 총 ' + selections + '회 선택' : '')
  return (
    <section className="poll-card" aria-label="투표">
      <div className="poll-tag">
        <span>
          <BarChart3 size={13} />
          {poll?.closed ? '종료된 투표' : '투표'}
        </span>
        <small>{poll ? (poll.anonymous ? '익명' : '기명') + ' · ' : ''}{poll?.multiple ? '복수 선택' : '단일 선택'}</small>
      </div>
      <strong>{message.text}</strong>
      {poll && (
        <>
          <div className="poll-options">
            {poll.options.map((option) => (
              <button
                key={option.id}
                aria-pressed={selected(option.id)}
                className={selected(option.id) ? 'voted' : ''}
                disabled={updating || !poll.canVote || !connected}
                onClick={() => void submit(option.id)}
              >
                <span
                  className="poll-fill"
                  style={{
                    width: (total ? (100 * option.count) / total : 0) + '%',
                  }}
                />
                <span className="option-label">
                  {selected(option.id) ? <Check size={13} /> : <i />}
                  <span>{option.label}</span>
                </span>
                <b>{option.count}표</b>
              </button>
            ))}
          </div>
          <footer>
            <span>{summary}</span>
            <div className="poll-actions">
              <button type="button" onClick={() => setDetails(true)}>결과 자세히 보기</button>
              {poll.canVote && Boolean(poll.mine || poll.selections?.length) && (
                <button disabled={updating || !connected} onClick={() => void submit(null)}>
                  투표 취소
                </button>
              )}
              {poll.canClose && (
                <button disabled={updating || !connected} onClick={() => void submit()}>
                  투표 종료
                </button>
              )}
            </div>
          </footer>
          {details && <Modal title="투표 결과" close={() => setDetails(false)}>
            <p><b>{poll.title}</b> · {summary}</p>
            <ul className="poll-result-list">
              {poll.options.map((option) => <li key={option.id}>
                <strong>{option.label} · {option.count}표</strong>
                {!poll.anonymous && option.voters?.length ? <ul>{option.voters.map((voter) =>
                  <li key={voter.id}>{voter.name}</li>)}</ul> : null}
              </li>)}
            </ul>
          </Modal>}
        </>
      )}
      {error && (
        <small className="error" role="alert">
          {error}
        </small>
      )}
    </section>
  )
}
