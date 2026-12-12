import { useEffect, useState } from 'react'
import { errorMessage } from './bridge'

export function useAnnouncementPages<Page extends { nextBefore: string | null }>(
  load: (before: string | null) => Promise<Page>, revision: string | undefined, online: boolean,
) {
  const [pages, setPages] = useState<Page[]>([])
  const [depth, setDepth] = useState(1)
  const [reload, setReload] = useState(0)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!online) {
      setBusy(false)
      return
    }
    let active = true
    setBusy(true)
    setError('')
    const timer = window.setTimeout(async () => {
      try {
        // Refresh loaded pages too, since an older comment can be edited or deleted.
        const result = [await load(null)]
        while (active && result.length < depth) {
          const before = result[result.length - 1].nextBefore
          if (!before) break
          result.push(await load(before))
        }
        if (active) setPages(result)
      } catch (cause) {
        if (active) setError(errorMessage(cause))
      } finally {
        if (active) setBusy(false)
      }
    }, 100)
    return () => { active = false; window.clearTimeout(timer) }
  }, [load, revision, online, depth, reload])

  return {
    pages, busy, error,
    hasOlder: Boolean(pages[pages.length - 1]?.nextBefore),
    older: () => setDepth((value) => value + 1),
    refresh: () => setReload((value) => value + 1),
  }
}
