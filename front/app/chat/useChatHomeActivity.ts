import { computed, shallowRef, watch } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { websocket } from '@/core/websocket'
import { workService } from '@/app/work'
import { chatService } from './services/chatService'

function useActivitySource(
  enabled: () => boolean,
  subject: string,
  actions: string[],
  load: (signal: AbortSignal) => Promise<number[]>,
) {
  const ids = shallowRef<number[]>([])
  watch(enabled, (active, _, onCleanup) => {
    ids.value = []
    if (!active) return
    let disposed = false
    let pending = false
    let timer: ReturnType<typeof setTimeout> | undefined
    let request: AbortController | undefined
    let generation = sessionGeneration()

    function schedule(): void {
      pending = true
      if (disposed || timer !== undefined || request !== undefined) return
      timer = setTimeout(() => {
        timer = undefined
        refresh()
      }, 200)
    }

    function refresh(): void {
      pending = false
      const current = new AbortController()
      request = current
      void load(current.signal).then(result => {
        if (!current.signal.aborted && generation === sessionGeneration()) ids.value = result
      }).catch(() => {
        if (!current.signal.aborted) ids.value = []
      }).finally(() => {
        if (request !== current) return
        request = undefined
        if (pending) schedule()
      })
    }

    function scopeChanged(): void {
      ids.value = []
      request?.abort()
      request = undefined
      schedule()
    }

    function sessionChanged(): void {
      const current = sessionGeneration()
      if (current === generation) return
      generation = current
      scopeChanged()
    }

    for (const action of actions) websocket.onEvent(subject, action, schedule)
    websocket.onEvent('chat', 'scope_changed', scopeChanged)
    websocket.onConnect(schedule)
    window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    refresh()
    onCleanup(() => {
      disposed = true
      clearTimeout(timer)
      request?.abort()
      for (const action of actions) websocket.offEvent(subject, action, schedule)
      websocket.offEvent('chat', 'scope_changed', scopeChanged)
      websocket.offConnect(schedule)
      window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    })
  }, { immediate: true })
  return ids
}

export function useChatHomeActivity(enabled: () => boolean, canReadWorkItems: () => boolean) {
  const conversations = useActivitySource(enabled, 'chat', ['personal_activity'], signal => chatService.activeAgentIds(signal))
  const work_items = useActivitySource(
    () => enabled() && canReadWorkItems(), 'work', ['create', 'update', 'delete', 'restore', 'cleanup'],
    signal => workService.activeAgentIds(signal),
  )
  return computed(() => new Set([...conversations.value, ...work_items.value]))
}
