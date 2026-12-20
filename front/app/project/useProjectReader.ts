import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { usePrivilegeStore } from '@/core/authorize'
import { onSessionReadInvalidation } from '@/core/util/facade'
import { websocket } from '@/core/websocket'
import { invalidateProjectCatalogue } from './service'

// A list, its dialogs and many embedded cards can be open at the same time.
// Invalidate their shared transport once before any reader starts a new load.
const readers = new Map<() => void, (() => void) | undefined>()
let session: string
let stopPrivileges: () => void
function changed() {
  invalidateProjectCatalogue()
  for (const refresh of readers.keys()) refresh()
}

function accessChanged() {
  for (const reset of readers.values()) reset?.()
  changed()
}

function sessionChanged(event: Event) {
  const next = sessionGeneration()
  // A 401 can renew the token and retry the very edit still in progress.
  if (next === session && !(event instanceof CustomEvent && event.detail === null)) return
  session = next
  accessChanged()
}

/** Inherited access may change when a different task is moved or shared. */
export function useProjectReader(resetAccess?: () => void) {
  const privileges = usePrivilegeStore()
  const allowed = computed(() => privileges.hasAnyPrivilege(['PROJECT_ACCESS', 'PROJECT_EDIT']))
  const revision = ref(0)
  const refresh = () => { revision.value++ }
  onMounted(() => {
    if (!readers.size) {
      session = sessionGeneration()
      stopPrivileges = onSessionReadInvalidation('privileges', accessChanged)
      window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
      window.addEventListener('storage', sessionChanged)
      websocket.createWebsocket()
      websocket.onEvent('project', 'invalidate', changed)
      websocket.onConnect(changed)
    }
    readers.set(refresh, resetAccess)
  })
  onBeforeUnmount(() => {
    if (!readers.delete(refresh) || readers.size) return
    stopPrivileges()
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    window.removeEventListener('storage', sessionChanged)
    websocket.offEvent('project', 'invalidate', changed)
    websocket.offConnect(changed)
  })
  return { allowed, revision, refresh }
}
