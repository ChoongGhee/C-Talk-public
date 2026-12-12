import { useEffect, type RefObject } from 'react'

export function useAttachmentDrop(
  conversation: RefObject<HTMLElement | null>, enabled: boolean, generation: number, addFiles: (files: File[]) => void,
) {
  useEffect(() => {
    const root = conversation.current
    if (!root) return
    let highlighted: HTMLElement | null = null
    function highlight(next: HTMLElement | null = null) {
      if (next === highlighted) return
      highlighted?.removeAttribute('data-attachment-dragging')
      highlighted = next
      highlighted?.setAttribute('data-attachment-dragging', '')
    }
    function zone(event: DragEvent) {
      const element = event.target instanceof Element
        ? event.target.closest<HTMLElement>('[data-attachment-drop]') : null
      return element && root?.contains(element) ? element : null
    }
    function over(event: DragEvent) {
      if (!event.dataTransfer?.types.includes('Files')) return
      const target = enabled ? zone(event) : null
      event.preventDefault()
      event.dataTransfer.dropEffect = target ? 'copy' : 'none'
      highlight(target)
    }
    function leave(event: DragEvent) {
      if (highlighted && !(event.relatedTarget instanceof Node && highlighted.contains(event.relatedTarget))) highlight()
    }
    function clear() { highlight() }
    function drop(event: DragEvent) {
      clear()
      const transfer = event.dataTransfer
      if (!enabled || !zone(event) || !transfer?.files.length) return
      event.preventDefault()
      event.stopPropagation()
      addFiles(Array.from(transfer.files))
    }
    root.addEventListener('dragover', over)
    root.addEventListener('dragleave', leave)
    root.addEventListener('drop', drop)
    window.addEventListener('drop', clear, true)
    window.addEventListener('dragend', clear)
    window.addEventListener('blur', clear)
    return () => {
      clear()
      root.removeEventListener('dragover', over)
      root.removeEventListener('dragleave', leave)
      root.removeEventListener('drop', drop)
      window.removeEventListener('drop', clear, true)
      window.removeEventListener('dragend', clear)
      window.removeEventListener('blur', clear)
    }
  }, [conversation, enabled, generation, addFiles])
}
