import { defineStore } from 'pinia'
import { onScopeDispose, watch, type Ref } from 'vue'
import { sessionGeneration } from '@/core/api'

const snapshotLifetime = 30_000

interface PageContext {
  auth: { user: { id: number } | null }
  access: { privileges: readonly string[]; loaded: boolean }
  websocket: {
    isConnected: Ref<boolean>
    onEvent(subject: string, action: string, callback: () => void): void
    offEvent(subject: string, action: string, callback: () => void): void
  }
}

/** One short-lived, single-use list snapshot per page. Never persist it or skip revalidation. */
export function usePageSnapshot<T>(subject: string, actions: string[], { auth, access, websocket }: PageContext) {
  const session = sessionGeneration()
  const user = auth.user?.id
  const grants = access.privileges
  const current = () => user != null && user === auth.user?.id && session === sessionGeneration()
    && grants === access.privileges && access.loaded && websocket.isConnected.value

  const cache = defineStore('navigation-snapshot-' + subject, () => {
    let saved: { value: T; savedAt: number; valid: () => boolean } | undefined
    let timer: ReturnType<typeof setTimeout> | undefined
    function clear() {
      if (!saved) return
      saved = undefined
      clearTimeout(timer)
      for (const action of actions) websocket.offEvent(subject, action, clear)
    }
    watch([() => auth.user?.id, () => access.privileges, () => access.loaded, websocket.isConnected], clear, { flush: 'sync' })
    onScopeDispose(clear)
    function take() {
      // A suspended page can resume navigation before its timers run.
      const age = saved ? Date.now() - saved.savedAt : -1
      const value = age >= 0 && age < snapshotLifetime && saved?.valid() ? saved.value : undefined
      clear()
      return value
    }
    function save(value: T, valid: () => boolean) {
      clear()
      if (!valid()) return
      saved = { value, valid, savedAt: Date.now() }
      timer = setTimeout(clear, snapshotLifetime)
      for (const action of actions) websocket.onEvent(subject, action, clear)
    }
    return { take, save }
  })()
  return { take: cache.take, save: (value: T) => cache.save(value, current) }
}
