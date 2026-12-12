import { watch } from 'vue'
import { sessionGeneration } from '@/core/api'
import { websocket } from '@/core/websocket'

/** Native notices carry no journal data. Re-read only the active authorized scope. */
export function useLlmInvalidation(scope: () => string | null, reload: () => Promise<void>): void {
  watch(scope, (key, _, onCleanup) => {
    if (!key) return
    const session = sessionGeneration()
    let active = true
    let pending = false
    let reading = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const current = () => active && session === sessionGeneration() && key === scope()
    function schedule(): void {
      if (!current()) return
      pending = true
      if (reading || document.hidden) return
      timer ??= setTimeout(() => { void flush() }, 250)
    }
    async function flush(): Promise<void> {
      timer = undefined
      if (!current() || document.hidden) return
      pending = false
      reading = true
      try {
        await reload()
      } finally {
        reading = false
        if (pending) schedule()
      }
    }
    const resume = () => { if (!document.hidden && pending) schedule() }
    websocket.onEvent('llm_call', 'invalidate', schedule)
    websocket.onConnect(schedule)
    document.addEventListener('visibilitychange', resume)
    onCleanup(() => {
      active = false
      if (timer !== undefined) clearTimeout(timer)
      websocket.offConnect(schedule)
      websocket.offEvent('llm_call', 'invalidate', schedule)
      document.removeEventListener('visibilitychange', resume)
    })
  }, { immediate: true })
}
