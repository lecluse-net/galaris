import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { workService } from '../services/workService'
import type { AIResult, Work, WorkCreate, WorkOverview, WorkUpdate } from '../types'
import type { Agent } from '@/app/agent/contracts'
import { websocket } from '@/core/websocket'
import { useAuthStore } from '@/core/user/facade'
import { mergeWorkSnapshot } from '../workSnapshot'
import {
  applyWorkLiveRunEvent,
  reconcileWorkAIResult,
  workRunId,
  type WorkLiveRunEvent,
  type WorkLiveRunState,
} from '../aiResult'

const RECENT_PAGE_SIZE_OPTIONS = [10, 20, 50, 100, 500]

export const useWorkStore = defineStore('work', () => {
  // State
  const currentWork = ref<Work | null>(null)
  const currentWorkAgent = ref<Agent | null>(null)
  const loading = ref(false)
  // Paginated work_items ordered by created_at descending.
  const recentWorkItems   = ref<Work[]>([])
  const recentPage    = ref(0)
  const recentPageSize = ref(50)
  const recentTotal = ref(0)
  const recentHasMore = ref(false)
  const recentLoading = ref(false)
  const recentSearchQuery = ref('')
  const recentErrorsOnly = ref(false)
  const recentPausedOnly = ref(false)
  const recentRunningOnly = ref(false)
  const recentDateFrom = ref<string | null>(null)
  const recentDateTo = ref<string | null>(null)
  const recentTopicFilter = ref<string | null>(null)
  const recentSummary = ref<WorkOverview>({
    running: 0,
    completed: 0,
    paused: 0,
    errors: 0,
  })
  let   recentTimer: ReturnType<typeof setTimeout> | null = null
  let recentRefreshPending = false
  // Filter by agent.
  const selectedAgentFilter = ref<number | null>(null)
  // WebSocket subscription state
  const isSubscribed = ref(false)
  const unwatchAuth = ref<(() => void) | null>(null)
  const latestWorkUpdate = ref<Work | null>(null)
  const liveWorkRuns = ref<Record<string, WorkLiveRunState>>({})
  let currentWorkRequest = 0
  let recentRequest = 0
  const recentPageCount = computed(() => Math.max(1, Math.ceil(recentTotal.value / recentPageSize.value)))

  // Actions
  async function fetchWorkById(id: string) {
    const request = ++currentWorkRequest
    loading.value = true
    try {
      const work = await workService.getById(id)
      if (request === currentWorkRequest) {
        const latest = latestWorkUpdate.value?.id === id ? latestWorkUpdate.value : null
        const reconciled = latest ? mergeWorkSnapshot(work, latest) : work
        currentWork.value = mergeWorkSnapshot(
          currentWork.value?.id === id ? currentWork.value : null,
          reconciled,
        )
        currentWorkAgent.value = null
      }
      return work
    } finally {
      if (request === currentWorkRequest) loading.value = false
    }
  }

  async function fetchWorkByIdWithAgent(id: string) {
    const request = ++currentWorkRequest
    loading.value = true
    try {
      const { work, agent } = await workService.getByIdWithAgent(id)
      if (request === currentWorkRequest) {
        const latest = latestWorkUpdate.value?.id === id ? latestWorkUpdate.value : null
        const reconciled = latest ? mergeWorkSnapshot(work, latest) : work
        currentWork.value = mergeWorkSnapshot(
          currentWork.value?.id === id ? currentWork.value : null,
          reconciled,
        )
        currentWorkAgent.value = agent || null
      }
      return { work, agent }
    } finally {
      if (request === currentWorkRequest) loading.value = false
    }
  }

  function applyWorkSnapshot(snapshot: Work): Work {
    latestWorkUpdate.value = mergeWorkSnapshot(
      latestWorkUpdate.value?.id === snapshot.id ? latestWorkUpdate.value : null,
      snapshot,
    )
    if (currentWork.value?.id === snapshot.id) {
      currentWork.value = mergeWorkSnapshot(currentWork.value, snapshot)
      reconcileWorkLiveRun(currentWork.value)
      return currentWork.value
    }
    reconcileWorkLiveRun(snapshot)
    return snapshot
  }

  function reconcileWorkLiveRun(snapshot: Work): void {
    const current = liveWorkRuns.value[snapshot.id]
    if (!current) return

    const expectedRunId = workRunId(snapshot)
    if (expectedRunId && current.runId !== expectedRunId) {
      const next = { ...liveWorkRuns.value }
      delete next[snapshot.id]
      liveWorkRuns.value = next
      return
    }

    const durableResult = snapshot.execution_result ?? null
    if (!durableResult) return
    liveWorkRuns.value = {
      ...liveWorkRuns.value,
      [snapshot.id]: {
        ...current,
        result: reconcileWorkAIResult(snapshot, current.result) ?? current.result,
      },
    }
  }

  function applyLiveRunEvent(event: WorkLiveRunEvent, work: Work | null): AIResult | null {
    const current = liveWorkRuns.value[event.work_id] ?? null
    const next = applyWorkLiveRunEvent(
      current,
      event,
      work?.id === event.work_id ? work.execution_result ?? null : null,
      work?.id === event.work_id ? workRunId(work) : null,
    )
    if (!next || next === current) return current?.result ?? null
    liveWorkRuns.value = { ...liveWorkRuns.value, [event.work_id]: next }
    return next.result
  }

  function dropLiveWorkRun(workId: string): void {
    if (!liveWorkRuns.value[workId]) return
    const next = { ...liveWorkRuns.value }
    delete next[workId]
    liveWorkRuns.value = next
  }

  async function createWork(data: WorkCreate): Promise<Work> {
    const newWork = await workService.create(data)
    return newWork
  }

  async function updateWork(id: string, data: WorkUpdate): Promise<Work> {
    const updated = await workService.update(id, data)
    applyWorkSnapshot(updated)
    return updated
  }

  async function deleteWork(id: string): Promise<void> {
    await workService.delete(id)
    recentWorkItems.value = recentWorkItems.value.filter(t => t.id !== id)
    dropLiveWorkRun(id)
    if (currentWork.value?.id === id) {
      currentWork.value = null
    }
  }

  async function restoreWork(id: string): Promise<Work> {
      return workService.restore(id)
  }

  async function runWork(id: string): Promise<Work> {
      const work = await workService.run(id)
      applyWorkSnapshot(work)
      scheduleRecentRefresh()
      return work
  }

  async function pauseWork(id: string): Promise<Work> {
      const work = await workService.pause(id)
      applyWorkSnapshot(work)
      scheduleRecentRefresh()
      return work
  }

  async function resumeWork(id: string): Promise<Work> {
      const work = await workService.resume(id)
      applyWorkSnapshot(work)
      scheduleRecentRefresh()
      return work
  }

  async function forceTerminateWork(id: string, expectedRevision: number): Promise<Work> {
      const work = await workService.forceTerminate(id, expectedRevision)
      applyWorkSnapshot(work)
      scheduleRecentRefresh()
      return work
  }

  async function retryWork(id: string, expectedRevision: number): Promise<Work> {
      const work = await workService.retry(id, expectedRevision)
      applyWorkSnapshot(work)
      scheduleRecentRefresh()
      return work
  }

  /** Delete processed work_items without affecting active work items. */
  async function cleanupWorkItems(): Promise<void> {
    await workService.cleanup()
    await fetchRecentWorkItems(0)
    currentWork.value = null
    currentWorkAgent.value = null
  }

  async function fetchRecentWorkItems(page?: number): Promise<void> {
    if (page !== undefined) recentPage.value = page
    const request = ++recentRequest
    recentLoading.value = true
    try {
      const result = await workService.getRecent(
        recentPage.value * recentPageSize.value,
        recentPageSize.value,
        selectedAgentFilter.value ?? undefined,
        recentSearchQuery.value,
        recentErrorsOnly.value,
        recentPausedOnly.value,
        recentDateFrom.value,
        recentDateTo.value,
        recentRunningOnly.value ? true : undefined,
        recentTopicFilter.value,
      )
      if (request !== recentRequest) return
      if (result.items.length === 0 && recentPage.value > 0) {
        recentPage.value -= 1
        await fetchRecentWorkItems(recentPage.value)
        return
      }
      if (request === recentRequest) {
        recentTotal.value = result.total
        recentSummary.value = result.summary
        recentHasMore.value = (recentPage.value + 1) < recentPageCount.value
        const previous = new Map(recentWorkItems.value.map(work => [work.id, work]))
        recentWorkItems.value = result.items.map((work) => {
          const row = mergeWorkSnapshot(previous.get(work.id) ?? null, work)
          const live = latestWorkUpdate.value?.id === work.id ? latestWorkUpdate.value : null
          return live ? mergeWorkSnapshot(row, live) : row
        })
      }
    } finally {
      if (request === recentRequest) {
        recentLoading.value = false
        if (recentRefreshPending) scheduleRecentRefresh()
      }
    }
  }

  function setRecentPageSize(size: number): void {
    recentPageSize.value = size
    void fetchRecentWorkItems(0)
  }

  function setRecentSearchQuery(query: string): void {
    recentSearchQuery.value = query
    void fetchRecentWorkItems(0)
  }

  function setRecentErrorsOnly(value: boolean): void {
    recentErrorsOnly.value = value
    if (value) {
      recentPausedOnly.value = false
      recentRunningOnly.value = false
    }
    void fetchRecentWorkItems(0)
  }

  function setRecentPausedOnly(value: boolean): void {
    recentPausedOnly.value = value
    if (value) {
      recentErrorsOnly.value = false
      recentRunningOnly.value = false
    }
    void fetchRecentWorkItems(0)
  }

  function setRecentRunningOnly(value: boolean): void {
    recentRunningOnly.value = value
    if (value) {
      recentErrorsOnly.value = false
      recentPausedOnly.value = false
    }
    void fetchRecentWorkItems(0)
  }

  function setRecentDateRange(dateFrom: string | null, dateTo: string | null): void {
    recentDateFrom.value = dateFrom
    recentDateTo.value = dateTo
    void fetchRecentWorkItems(0)
  }

  function setRecentTopicFilter(topicId: string | null): void {
    recentTopicFilter.value = topicId
    void fetchRecentWorkItems(0)
  }

  function scheduleRecentRefresh(): void {
    recentRefreshPending = true
    if (recentTimer || recentLoading.value) return
    recentTimer = setTimeout(() => {
      recentTimer = null
      if (recentLoading.value) return
      recentRefreshPending = false
      void fetchRecentWorkItems()
    }, 300)
  }

  function reconcileAfterConnect(): void {
    scheduleRecentRefresh()
    const workId = currentWork.value?.id
    if (workId) {
      void workService.getById(workId)
        .then((work) => applyWorkSnapshot(work))
        .catch((error: unknown) => {
          console.warn('Failed to reconcile work after WebSocket reconnect:', error)
        })
    }
  }

  const onWorkCreate = () => scheduleRecentRefresh()
  const onWorkUpdate = (response: { data: Work }) => {
    const updatedData = response.data
    applyWorkSnapshot(updatedData)
    const index = recentWorkItems.value.findIndex(work => work.id === updatedData.id)
    const previous = recentWorkItems.value[index]
    if (previous) {
      const next = mergeWorkSnapshot(previous, updatedData)
      recentWorkItems.value[index] = next
      // Page order is creation time then id. Search also examines result JSON,
      // so a filtered search always needs a server-side membership check.
      if (!recentSearchQuery.value.trim() && previous.status === next.status
        && previous.paused === next.paused && previous.agent_id === next.agent_id
        && previous.created_at === next.created_at && previous.deleted_at === next.deleted_at
        && previous.topic_id === next.topic_id && previous.data?.plan_skipped === next.data?.plan_skipped) return
    }
    scheduleRecentRefresh()
  }
  const onWorkDelete = (response: { data: { id: string } }) => {
    const deletedId = response.data.id
    recentWorkItems.value = recentWorkItems.value.filter(work => work.id !== deletedId)
    dropLiveWorkRun(deletedId)
    if (currentWork.value?.id === deletedId) currentWork.value = null
    scheduleRecentRefresh()
  }
  const onWorkRestore = () => scheduleRecentRefresh()
  const onWorkCleanup = () => {
    recentWorkItems.value = []
    currentWork.value = null
    currentWorkAgent.value = null
    latestWorkUpdate.value = null
    liveWorkRuns.value = {}
    scheduleRecentRefresh()
  }

  /**
   * Subscribe to global work WebSocket events emitted by the backend.
   */
  function subscribeToWorkItems() {
    if (isSubscribed.value) return

    const authStore = useAuthStore()
    const userId = authStore.user?.id

    if (!userId) {
      if (unwatchAuth.value) unwatchAuth.value()
      unwatchAuth.value = watch(
        () => authStore.user?.id,
        (newUserId) => {
          if (newUserId && !isSubscribed.value) _doSubscribe()
        },
        { immediate: true }
      )
      return
    }

    _doSubscribe()
  }

  function _doSubscribe() {
    if (isSubscribed.value) return

    websocket.createWebsocket()

    // Refresh the list after any work event, with throttling.
    websocket.onEvent('work', 'create', onWorkCreate)
    websocket.onEvent('work', 'update', onWorkUpdate)
    websocket.onEvent('work', 'delete', onWorkDelete)
    websocket.onEvent('work', 'restore', onWorkRestore)
    websocket.onEvent('work', 'cleanup', onWorkCleanup)
    websocket.onConnect(reconcileAfterConnect)

    isSubscribed.value = true
  }

  function unsubscribeFromWorkItems() {
    if (recentTimer) clearTimeout(recentTimer)
    recentTimer = null
    recentRefreshPending = false
    recentRequest++
    currentWorkRequest++
    recentLoading.value = false
    loading.value = false
    if (unwatchAuth.value) {
      unwatchAuth.value()
      unwatchAuth.value = null
    }
    if (!isSubscribed.value) return

    websocket.offEvent('work', 'create', onWorkCreate)
    websocket.offEvent('work', 'update', onWorkUpdate)
    websocket.offEvent('work', 'delete', onWorkDelete)
    websocket.offEvent('work', 'restore', onWorkRestore)
    websocket.offEvent('work', 'cleanup', onWorkCleanup)
    websocket.offConnect(reconcileAfterConnect)

    isSubscribed.value = false
  }

  return {
    // State
    currentWork,
    currentWorkAgent,
    loading,
    recentWorkItems,
    recentPage,
    recentPageSize,
    recentTotal,
    recentPageCount,
    recentPageSizeOptions: RECENT_PAGE_SIZE_OPTIONS,
    recentHasMore,
    recentLoading,
    recentSearchQuery,
    recentErrorsOnly,
    recentPausedOnly,
    recentRunningOnly,
    recentDateFrom,
    recentDateTo,
    recentTopicFilter,
    recentSummary,
    selectedAgentFilter,
    isSubscribed,
    latestWorkUpdate,
    liveWorkRuns,
    // Actions
    fetchRecentWorkItems,
    fetchWorkById,
    fetchWorkByIdWithAgent,
    createWork,
    updateWork,
    deleteWork,
    restoreWork,
    runWork,
    pauseWork,
    resumeWork,
    forceTerminateWork,
    retryWork,
    applyWorkSnapshot,
    applyLiveRunEvent,
    cleanupWorkItems,
    setRecentPageSize,
    setRecentSearchQuery,
    setRecentErrorsOnly,
    setRecentPausedOnly,
    setRecentRunningOnly,
    setRecentDateRange,
    setRecentTopicFilter,
    subscribeToWorkItems,
    unsubscribeFromWorkItems
  }
})
