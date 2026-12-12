import { invoke } from '@tauri-apps/api/core'
import { trace } from '../diagnostics'

const extensions = {
  profile: '.jpg,.jpeg,.png,.webp',
  history: '.md,.markdown,.html,.htm,.txt,.json',
  emoji: '.png,.gif,.webp',
  gif: '.gif',
}
type FileKind = keyof typeof extensions

const imageTypes: Record<string, string> = {
  jpg: 'image/jpeg', jpeg: 'image/jpeg', png: 'image/png', gif: 'image/gif', webp: 'image/webp',
}

export const hasWindowsPicker = /Windows/.test(navigator.userAgent)

export function pickWebFiles(accept = '', multiple = false): Promise<File[]> {
  return new Promise((resolve) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.hidden = true
    input.accept = accept
    input.multiple = multiple
    const complete = () => {
      const files = Array.from(input.files ?? [])
      input.remove()
      resolve(files)
    }
    input.addEventListener('change', complete, { once: true })
    input.addEventListener('cancel', complete, { once: true })
    document.body.append(input)
    try {
      input.click()
    } catch (error) {
      input.remove()
      throw error
    }
  })
}

export async function pickMessengerFile(kind: FileKind): Promise<File | undefined> {
  trace('attachment_picker')
  if (!hasWindowsPicker) return (await pickWebFiles(extensions[kind]))[0]

  const bytes = new Uint8Array(await invoke<ArrayBuffer>('choose_messenger_file', { kind }))
  if (!bytes.length) return
  const separator = bytes.indexOf(0)
  if (separator < 1) throw new Error('선택한 파일을 읽을 수 없습니다.')
  const name = new TextDecoder().decode(bytes.subarray(0, separator))
  const type = kind === 'history' ? '' : imageTypes[name.split('.').pop()?.toLowerCase() ?? '']
  return new File([bytes.subarray(separator + 1)], name, { type })
}
