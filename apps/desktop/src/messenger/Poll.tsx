import { useEffect, useRef, useState } from 'react'
import { BarChart3, Check, Plus, X } from 'lucide-react'
import { Modal } from '../ui'
import {
  errorMessage,
  messenger,
  type Message,
  type PollSnapshot,
} from './bridge'
import { useChat } from './store'

export function PollComposer({
  roomId,
  close,
  submitted,
}: {
  roomId: string
  close: () => void
  submitted: () => void
}) {
  const createPoll = useChat((state) => state.createPoll)
  const [title, setTitle] = useState('')
  const [options, setOptions] = useState([
    { id: 0, label: '' },
    { id: 1, label: '' },
  ])
  const nextId = useRef(2)
  const submitting = useRef(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  return (
    <Modal title="투표 만들기" close={close}>
      <form
        onSubmit={async (event) => {
          event.preventDefault()
          if (submitting.current) return
          const labels = options.map((option) => option.label.trim())
          if (!title.trim() || labels.some((label) => !label)) {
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
            await createPoll(roomId, title, labels)
            submitted()
          } catch (cause) {
            setError(errorMessage(cause))
          } finally {
            submitting.current = false
            setBusy(false)
          }
        }}
      >
        <label>
          제목
          <input
            autoFocus
            value={title}
            maxLength={200}
            onChange={(event) => setTitle(event.target.value)}
          />
        </label>
        <fieldset>
          <legend>선택지</legend>
          {options.map((option, index) => (
            <div className="poll-option-input" key={option.id}>
              <input
                aria-label={'선택지 ' + (index + 1)}
                placeholder={'선택지 ' + (index + 1)}
                maxLength={100}
                value={option.label}
                onChange={(event) =>
                  setOptions(
                    options.map((item) =>
                      item.id === option.id
                        ? { ...item, label: event.target.value }
                        : item,
                    ),
                  )
                }
              />
              <button
                type="button"
                className="icon"
                aria-label={'선택지 ' + (index + 1) + ' 삭제'}
                disabled={options.length <= 2}
                onClick={() =>
                  setOptions(options.filter((item) => item.id !== option.id))
                }
              >
                <X size={15} />
              </button>
            </div>
          ))}
        </fieldset>
        <button
          type="button"
          className="secondary"
          disabled={options.length >= 12}
          onClick={() =>
            setOptions([...options, { id: nextId.current++, label: '' }])
          }
        >
          <Plus size={14} />
          선택지 추가
        </button>
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        <footer>
          <button type="button" className="secondary" onClick={close}>
            취소
          </button>
          <button className="primary" disabled={busy}>
            투표 게시
          </button>
        </footer>
      </form>
    </Modal>
  )
}

export function PollCard({ message }: { message: Message }) {
  const change = useChat((state) => state.changes['poll:' + message.id])
  const [poll, setPoll] = useState<PollSnapshot | null>(null)
  const [error, setError] = useState('')
  const [refresh, setRefresh] = useState(0)
  const updating = useRef(false)
  const [busy, setBusy] = useState(false)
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
  }, [message.roomId, message.id, message.delivery, change, refresh])

  async function submit(option?: string | null) {
    if (updating.current) return
    updating.current = true
    setBusy(true)
    setError('')
    try {
      if (option === undefined)
        await messenger.closePoll(message.roomId, message.id)
      else await messenger.vote(message.roomId, message.id, option)
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      updating.current = false
      setBusy(false)
      setRefresh((value) => value + 1)
    }
  }

  const total =
    poll?.options.reduce((count, option) => count + option.count, 0) ?? 0
  const queued = poll?.ownDelivery === 'pending'
  return (
    <section className="poll-card" aria-label="투표">
      <div className="poll-tag">
        <span>
          <BarChart3 size={13} />
          {poll?.closed ? '종료된 투표' : '투표'}
        </span>
        <small>단일 선택</small>
      </div>
      <strong>{message.text}</strong>
      {poll && (
        <>
          <div className="poll-options">
            {poll.options.map((option) => (
              <button
                key={option.id}
                aria-pressed={poll.mine === option.id}
                className={poll.mine === option.id ? 'voted' : ''}
                disabled={!poll.canVote || busy || queued}
                onClick={() => void submit(option.id)}
              >
                <span
                  className="poll-fill"
                  style={{
                    width: (total ? (100 * option.count) / total : 0) + '%',
                  }}
                />
                <span className="option-label">
                  {poll.mine === option.id ? <Check size={13} /> : <i />}
                  {option.label}
                </span>
                <b>{option.count}표</b>
              </button>
            ))}
          </div>
          <footer>
            <span>{total}명 참여</span>
            <div className="poll-actions">
              {poll.canVote && poll.mine && (
                <button
                  disabled={busy || queued}
                  onClick={() => void submit(null)}
                >
                  투표 취소
                </button>
              )}
              {poll.canClose && (
                <button disabled={busy || queued} onClick={() => void submit()}>
                  투표 종료
                </button>
              )}
            </div>
          </footer>
        </>
      )}
      {queued && (
        <small className="muted" role="status">
          투표 변경 전송 대기
        </small>
      )}
      {poll?.ownDelivery === 'failed' && (
        <small className="error" role="status">
          투표 변경 전송 실패
        </small>
      )}
      {error && (
        <small className="error" role="alert">
          {error}
        </small>
      )}
    </section>
  )
}
