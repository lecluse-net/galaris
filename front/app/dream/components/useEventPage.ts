import { nextTick, onBeforeUnmount, ref, shallowRef, type TemplateRef } from 'vue'
import { sessionGeneration } from '@/core/api'
import { eventService } from '../services/eventService'

// Dialog pages can outlive a close, a filter change or a session renewal.
export function useEventPage<T extends { items: unknown[] }>(
  read: (page: number, size: number, signal: AbortSignal) => Promise<T>,
  deny: () => void,
  start: TemplateRef<HTMLElement>,
) {
  const report = shallowRef<T>()
  const loading = ref(false)
  const failed = ref(false)
  const generation = sessionGeneration()
  let pending: AbortController | undefined
  let target = { page: 1, size: 50 }
  function reset() {
    pending?.abort()
    pending = undefined
    target = { page: 1, size: 50 }
    report.value = undefined
    loading.value = failed.value = false
  }
  onBeforeUnmount(reset)
  function reload() {
    return load(target.page, target.size)
  }
  async function load(page: number, size: number) {
    if (pending) return
    const request = new AbortController()
    pending = request
    loading.value = true
    failed.value = false
    const moved = page !== target.page || size !== target.size
    target = { page, size }
    try {
      let data = await read(page, size, request.signal)
      if (pending !== request) return
      if (generation !== sessionGeneration()) return deny()
      if (page > 1 && !data.items.length) {
        // Retention may have removed the last page since the previous read.
        target.page = 1
        data = await read(1, size, request.signal)
        if (pending !== request) return
        if (generation !== sessionGeneration()) return deny()
      }
      report.value = data
      if (moved) {
        await nextTick()
        if (pending === request) start.value?.scrollIntoView({ block: 'start' })
      }
    } catch (error) {
      if (pending !== request) return
      report.value = undefined
      if (generation !== sessionGeneration() || eventService.denied(error)) deny()
      else failed.value = true
    } finally {
      if (pending === request) {
        pending = undefined
        loading.value = false
      }
    }
  }
  return { report, loading, failed, reset, reload, load }
}
