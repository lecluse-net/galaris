import { defineStore } from 'pinia'
import { nextTick, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { useAuthorizeStore, usePrivilegeStore, privileges } from '@/core/authorize'
import { useAuthStore } from '@/core/user'
import { isCatalogueAccessDenied } from '@/core/util/facade'
import { dashboardService, type DashboardData } from '../services/dashboardService'

const CACHE_TTL_MS = 30_000
const CACHE_MONTHS = 6

function currentMonth(): string {
  const now = new Date()
  return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}`
}

export const useDashboardStore = defineStore('dashboard', () => {
  const auth = useAuthStore()
  const authorize = useAuthorizeStore()
  const access = usePrivilegeStore()
  const data = shallowRef<DashboardData | null>(null)
  const availableMonths = shallowRef<string[]>([])
  const selectedMonth = ref(currentMonth())
  const loading = ref(false)
  const error = ref<unknown>(null)
  const cache = new Map<string, { data: DashboardData; expires: number }>()
  const pending = new Map<string, { response: Promise<DashboardData>; controller: AbortController; force: boolean }>()
  let revision = 0
  let selection = 0
  let observedSession = sessionGeneration()
  let disposed = false

  function canRead(): boolean {
    return auth.isAuthenticated && (
      access.privileges.includes(privileges.DASHBOARD_ACCESS)
    )
  }

  function invalidate(): void {
    revision++
    cache.clear()
    for (const request of pending.values()) request.controller.abort()
    pending.clear()
  }

  function reset(): void {
    invalidate()
    data.value = null
    availableMonths.value = []
    error.value = null
    loading.value = false
    observedSession = sessionGeneration()
  }

  function scopeChanged(): void {
    const active = data.value !== null || loading.value
    reset()
    if (active) void nextTick(() => {
      if (!disposed && canRead() && !loading.value && !data.value) void selectMonth(selectedMonth.value)
    })
  }

  function sessionChanged(): void {
    if (observedSession !== sessionGeneration()) scopeChanged()
  }

  watch([
    () => auth.isAuthenticated,
    () => auth.user?.id,
    () => authorize.activeRole?.id,
    () => access.privileges,
  ], scopeChanged, { flush: 'sync' })
  window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
  window.addEventListener('storage', sessionChanged)
  onScopeDispose(() => {
    disposed = true
    reset()
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    window.removeEventListener('storage', sessionChanged)
  })

  async function load(month: string, force: boolean): Promise<void> {
    sessionChanged()
    if (disposed || !canRead()) return
    // A user refresh supersedes comparisons still being computed, even for this month.
    if (force && !pending.get(month)?.force) invalidate()
    const requestSelection = ++selection
    const requestRevision = revision
    const session = sessionGeneration()
    const currentScope = () => !disposed && revision === requestRevision && session === sessionGeneration()
    const current = () => currentScope() && requestSelection === selection
    selectedMonth.value = month
    error.value = null
    const cached = cache.get(month)
    if (cached && cached.expires > Date.now()) {
      cache.delete(month)
      cache.set(month, cached)
      data.value = cached.data
      if (!availableMonths.value.includes(month)) availableMonths.value = [month, ...availableMonths.value]
      loading.value = false
      return
    }
    cache.delete(month)
    if (data.value?.month !== month) data.value = null
    loading.value = true
    let request = pending.get(month)
    if (!request) {
      const controller = new AbortController()
      request = { controller, response: dashboardService.getDashboard(month, controller.signal), force }
      pending.set(month, request)
    }
    try {
      const result = await request.response
      if (!currentScope()) return
      // Only the owner of this shared response inserts it into the cache.
      if (pending.get(month) === request) {
        cache.delete(month)
        cache.set(month, { data: result, expires: Date.now() + CACHE_TTL_MS })
        while (cache.size > CACHE_MONTHS) cache.delete(cache.keys().next().value!)
      }
      if (current()) {
        data.value = result
        availableMonths.value = result.available_months
      }
    } catch (reason) {
      if (current()) {
        if (isCatalogueAccessDenied(reason)) reset()
        error.value = reason
      }
    } finally {
      if (currentScope() && pending.get(month) === request) pending.delete(month)
      if (current()) loading.value = false
    }
  }

  async function fetchDashboard(month = selectedMonth.value): Promise<void> {
    await load(month, true)
  }

  async function selectMonth(month: string): Promise<void> {
    await load(month, false)
  }

  return { data, availableMonths, selectedMonth, loading, error, fetchDashboard, selectMonth }
})
