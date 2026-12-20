import { watch } from 'vue'
import { sessionGeneration } from '@/core/api'
import { createVisiblePoller } from '@/core/util/facade'
import { websocket } from '@/core/websocket'

/** Native notices carry no journal data. Re-read only the active authorized scope. */
export function useLlmInvalidation(
  scope: () => string | null,
  reload: () => Promise<void>,
  recoveryMs: number | null = null,
): void {
  watch(scope, (key, _, onCleanup) => {
    if (!key) return
    const session = sessionGeneration()
    let timer: ReturnType<typeof setTimeout> | undefined
    const current = () => session === sessionGeneration() && key === scope()
    // A recovery or a return to the tab already covers all queued notices.
    const monitor = createVisiblePoller(() => {
      clearTimeout(timer)
      timer = undefined
      return current() ? reload() : undefined
    }, () => recoveryMs, document)
    monitor.schedule()
    function schedule(): void {
      if (!current()) return
      if (document.hidden) { void monitor.refresh(); return }
      timer ??= setTimeout(() => { timer = undefined; void monitor.refresh() }, 250)
    }
    websocket.onEvent('llm_call', 'invalidate', schedule)
    websocket.onConnect(schedule)
    onCleanup(() => {
      monitor.stop()
      clearTimeout(timer)
      websocket.offConnect(schedule)
      websocket.offEvent('llm_call', 'invalidate', schedule)
    })
  }, { immediate: true })
}
