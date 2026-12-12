import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT } from '@/core/api'
import { usePrivilegeStore } from '@/core/authorize'
import { websocket } from '@/core/websocket'

/** Inherited access may change when a different task is moved or shared. */
export function useProjectReader() {
  const privileges = usePrivilegeStore()
  const allowed = computed(() => privileges.hasAnyPrivilege(['PROJECT_ACCESS', 'PROJECT_EDIT']))
  const revision = ref(0)
  const refresh = () => { revision.value++ }
  onMounted(() => {
    window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, refresh)
    websocket.onEvent('project', 'invalidate', refresh)
    websocket.onConnect(refresh)
  })
  onBeforeUnmount(() => {
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, refresh)
    websocket.offEvent('project', 'invalidate', refresh)
    websocket.offConnect(refresh)
  })
  return { allowed, revision, refresh }
}
