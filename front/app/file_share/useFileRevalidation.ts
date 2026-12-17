import { onBeforeUnmount, onMounted } from 'vue'
import { websocket } from '@/core/websocket'

/** Local hints can be missed across instances. Catch up only in visible views. */
export function useFileRevalidation(refresh: () => void, invalidatePending?: () => void) {
  let timer: number | undefined
  let interval: number | undefined
  function schedule() {
    invalidatePending?.()
    if (timer !== undefined || document.hidden) return
    timer = window.setTimeout(() => {
      timer = undefined
      if (!document.hidden) refresh()
    }, 80)
  }
  onMounted(() => {
    websocket.onEvent('file', 'invalidate', schedule)
    document.addEventListener('visibilitychange', schedule)
    window.addEventListener('online', schedule)
    interval = window.setInterval(schedule, 60_000)
  })
  onBeforeUnmount(() => {
    websocket.offEvent('file', 'invalidate', schedule)
    document.removeEventListener('visibilitychange', schedule)
    window.removeEventListener('online', schedule)
    window.clearTimeout(timer)
    window.clearInterval(interval)
  })
  return schedule
}
