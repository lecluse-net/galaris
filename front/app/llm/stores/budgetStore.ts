import { defineStore } from 'pinia'
import { computed, onBeforeUnmount, onMounted, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { useAuthStore } from '@/core/user/facade'
import { isCatalogueAccessDenied, startVisiblePolling } from '@/core/util/facade'
import { budgetService, type BudgetOverview } from '../services/budgetService'

/** The sidebar and usage page share one live account, never the managed directory. */
export const useBudgetStore = defineStore('inference-budget', () => {
  const auth = useAuthStore()
  const access = usePrivilegeStore()
  const user = computed(() => auth.isAuthenticated ? auth.user?.id : undefined)
  const overview = shallowRef<BudgetOverview>()
  const loading = ref(false)
  const failed = ref(false)
  const revision = ref(0)
  let generation = sessionGeneration()
  let readers = 0
  let controller: AbortController | undefined
  let stopPolling: (() => void) | undefined

  function clear() {
    controller?.abort()
    controller = undefined
    overview.value = undefined
    failed.value = loading.value = false
  }

  async function refresh(afterWrite = false) {
    const owner = user.value
    if (!readers || owner === undefined || (controller && !afterWrite)) return
    controller?.abort()
    const current = controller = new AbortController()
    const valid = () => !current.signal.aborted && generation === sessionGeneration() && user.value === owner
    loading.value = true
    try {
      const result = await budgetService.me(current.signal)
      if (!valid()) return
      overview.value = result
      failed.value = false
    } catch (error) {
      if (!valid()) return
      if (afterWrite || isCatalogueAccessDenied(error)) overview.value = undefined
      failed.value = true
    } finally {
      if (controller === current) {
        controller = undefined
        loading.value = false
      }
    }
  }

  function reset() {
    generation = sessionGeneration()
    clear()
    revision.value++
    void refresh()
  }
  function sessionChanged() {
    if (generation !== sessionGeneration()) reset()
  }
  watch([user, () => access.privileges.includes(privileges.LLM_BUDGET_ADMIN),
    () => access.privileges.includes(privileges.LLM_BUDGET_EDIT_OWN)], reset, { flush: 'sync' })

  function stop() {
    stopPolling?.()
    stopPolling = undefined
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    window.removeEventListener('storage', sessionChanged)
    clear()
  }
  onScopeDispose(stop)

  function subscribe(view: 'sidebar' | 'page') {
    if (++readers === 1) {
      generation = sessionGeneration()
      window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
      window.addEventListener('storage', sessionChanged)
      // Charges and delegated credit changes do not emit a budget event.
      stopPolling = startVisiblePolling(() => refresh(), 30_000)
      void refresh()
    } else if (view === 'page') {
      // Revalidate permissions on entry, joining any pending sidebar read.
      void refresh()
    }
    return () => { if (--readers === 0) stop() }
  }
  return { overview, loading, failed, revision, refresh, subscribe }
})

export function useLiveBudget(view: 'sidebar' | 'page') {
  const store = useBudgetStore()
  let release: (() => void) | undefined
  onMounted(() => { release = store.subscribe(view) })
  onBeforeUnmount(() => release?.())
  return store
}
