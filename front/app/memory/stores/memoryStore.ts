import { documentService } from '@/app/document'
import { isAxiosError } from 'axios'
import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { websocket } from '@/core/websocket'
import { memoryService } from '../services/memoryService'
import type {
  MemoryItem,
  MemoryItemCreate,
  MemoryItemDetail,
  MemoryItemUpdate,
  MemoryFinding,
  MemoryLink,
  MemoryRevision,
  MemoryRelationType,
  MemorySearchHit,
  MemorySortField,
  MemoryTemporalFilter,
  MemoryTemporalWindow,
} from '../types'

const MEMORY_PAGE_SIZE_OPTIONS = [10, 20, 50, 100, 500]
const DEFAULT_MEMORY_PAGE_SIZE = 50
const MAX_MEMORY_PAGE_SIZE = 500
// A remote dismissal may not publish a socket event. Only reuse the active agent's
// list for nearby page/filter changes, never after reconnecting or leaving the view.
const FINDINGS_FRESH_MS = 10_000

function lostAccess(error: unknown): boolean {
  return isAxiosError(error) && [401, 403, 404].includes(error.response?.status ?? 0)
}

export function useMemoryState({ detailsOnly = false } = {}) {
  const hits = ref<MemorySearchHit[]>([])
  const currentItem = ref<MemoryItemDetail | null>(null)
  const revisions = ref<MemoryRevision[]>([])
  const revisionPageSize = ref(50)
  const revisionsHaveMore = ref(false)
  const revisionsLoading = ref(false)
  let detailRequest = 0
  let detailController: AbortController | undefined
  let detailSelection: { id: string; revision?: number } | null = null
  let searchRequest = 0
  let browseController: AbortController | null = null
  let listVisible = true
  let refreshPending = false
  let refreshTimer: ReturnType<typeof setTimeout> | undefined
  let session = sessionGeneration()
  let disposed = false
  let subscribed = false

  function setListVisible(visible: boolean): boolean {
    if (visible) subscribe()
    const returning = visible && !listVisible
    listVisible = visible
    if (!visible) {
      if (findingsRead) invalidateFindings()
      if (loading.value || refreshTimer !== undefined) {
        if (!detailSelection) cancelRefresh()
        searchRequest++
        browseController?.abort()
        browseController = null
        loading.value = false
        refreshPending = true
      }
    }
    return visible && (refreshPending || (returning && selectedAgentId.value !== null && !findingsAreFresh()))
  }

  function leavePage(): void {
    listVisible = false
    unsubscribe()
    invalidateAccess()
  }

  const links = ref<MemoryLink[]>([])
  const findings = shallowRef<MemoryFinding[]>([])
  let findingsUntil = 0
  let findingsRead: { controller: AbortController; promise: Promise<void> } | undefined
  const selectedAgentId = ref<number | null>(null)
  const selectedTopicItemId = ref<string | null>(null)
  const selectedContactItemId = ref<string | null>(null)
  const query = ref('')
  const temporal = ref<MemoryTemporalFilter>({
    target_at: new Date(Math.floor(Date.now() / 60_000) * 60_000).toISOString(),
    lookahead_hours: 0,
  })
  const temporalWindow = ref<MemoryTemporalWindow | null>(null)
  const temporalTimezone = ref<string | null>(null)
  const recallTruncated = ref(false)
  const degradationReason = ref<string | null>(null)
  const loading = ref(false)
  const detailLoading = ref(false)
  const detailError = shallowRef<unknown>(null)
  const saving = ref(false)
  const error = ref<unknown>(null)
  const hasMore = ref(false)
  const page = ref(1)
  const rowsPerPage = ref(DEFAULT_MEMORY_PAGE_SIZE)
  const total = ref(0)
  const sortBy = ref<MemorySortField | null>(null)
  const sortDescending = ref(true)

  const items = computed(() => hits.value.map(hit => hit.item))

  function invalidateFindings(): void {
    findingsUntil = 0
    findingsRead?.controller.abort()
    findingsRead = undefined
  }

  function findingsAreFresh(): boolean {
    const remaining = findingsUntil - Date.now()
    return remaining > 0 && remaining <= FINDINGS_FRESH_MS && websocket.isConnected.value
  }

  function loadFindings(force = false): Promise<void> {
    const agent = selectedAgentId.value
    if (disposed || agent === null) return Promise.resolve()
    if (force) invalidateFindings()
    if (findingsRead) return findingsRead.promise
    if (findingsAreFresh()) return Promise.resolve()

    // Paging supersedes the browse request, but the findings are agent-wide.
    const controller = new AbortController()
    const { signal } = controller
    const promise = memoryService.listFindings(agent, undefined, signal).then(rows => {
      if (signal.aborted) return
      findings.value = rows
      findingsUntil = Date.now() + FINDINGS_FRESH_MS
    }, reason => {
      if (signal.aborted) return
      findingsUntil = 0
      findings.value = []
      if ((detailsOnly || !listVisible) && lostAccess(reason)) invalidateAccess()
      throw reason
    }).finally(() => {
      if (findingsRead?.controller === controller) findingsRead = undefined
    })
    findingsRead = { controller, promise }
    return promise
  }

  async function search(options: {
    page?: number
    rowsPerPage?: number
    resetPage?: boolean
    sortBy?: MemorySortField | null
    sortDescending?: boolean
    refreshFindings?: boolean
  } = {}): Promise<void> {
    if (disposed) return
    cancelRefresh()
    refreshPending = false
    recheckDetail()
    if (options.refreshFindings) invalidateFindings()
    if (detailsOnly) return loadFindings()
    // The graph owns its own query. Coalesce filter changes and socket
    // invalidations until the list is visible again.
    if (!listVisible) {
      refreshPending = true
      if (options.resetPage) page.value = 1
      if (detailSelection) await loadFindings()
      return
    }
    const request = ++searchRequest
    browseController?.abort()
    const agentId = selectedAgentId.value
    const previousPage = page.value
    const previousRowsPerPage = rowsPerPage.value
    const previousSortBy = sortBy.value
    const previousSortDescending = sortDescending.value
    if (options.rowsPerPage !== undefined) {
      rowsPerPage.value = Math.max(1, Math.min(MAX_MEMORY_PAGE_SIZE, options.rowsPerPage))
    }
    if (options.sortBy !== undefined) sortBy.value = options.sortBy
    if (options.sortDescending !== undefined) sortDescending.value = options.sortDescending
    page.value = options.resetPage
      ? 1
      : Math.max(1, options.page ?? page.value)
    if (agentId === null) {
      hits.value = []
      hasMore.value = false
      total.value = 0
      page.value = 1
      return
    }
    loading.value = true
    error.value = null
    hits.value = []
    temporalWindow.value = null
    recallTruncated.value = false
    degradationReason.value = null
    try {
      browseController = new AbortController()
      const params = {
        signal: browseController.signal,
        hybrid: true,
        temporal: { ...temporal.value },
        agentId,
        query: query.value,
        topicItemId: selectedTopicItemId.value,
        contactItemId: selectedContactItemId.value,
        sortBy: sortBy.value,
        sortDescending: sortDescending.value,
        limit: rowsPerPage.value,
        offset: (page.value - 1) * rowsPerPage.value,
      }
      const [firstPage, , defaults] = await Promise.all([
        memoryService.browse(params),
        loadFindings(),
        temporalTimezone.value === null ? memoryService.temporalDefaults(params.signal) : null,
      ])
      if (request !== searchRequest || agentId !== selectedAgentId.value) return
      if (defaults !== null) temporalTimezone.value = defaults.timezone
      if (refreshPending) return
      let result = firstPage
      const lastPage = Math.max(1, Math.ceil(result.total / rowsPerPage.value))
      if (page.value > lastPage) {
        page.value = lastPage
        result = await memoryService.browse({ ...params, offset: (lastPage - 1) * params.limit })
      }
      if (request !== searchRequest || agentId !== selectedAgentId.value || refreshPending) return
      hits.value = result.hits
      temporalWindow.value = result.temporal_window ?? null
      recallTruncated.value = result.recall_truncated ?? false
      degradationReason.value = result.degradation_reason ?? null
      total.value = result.total
      hasMore.value = result.has_more
    } catch (caught) {
      if (request !== searchRequest || agentId !== selectedAgentId.value) return
      browseController?.abort()
      if (lostAccess(caught)) invalidateAccess()
      else if (refreshPending) return
      page.value = previousPage
      rowsPerPage.value = previousRowsPerPage
      sortBy.value = previousSortBy
      sortDescending.value = previousSortDescending
      error.value = caught
      throw caught
    } finally {
      if (request === searchRequest) {
        loading.value = false
        browseController = null
        if (refreshPending) {
          scheduleRefresh()
          loading.value = refreshTimer !== undefined
        }
      }
    }
  }

  function closeDetail(): void {
    detailRequest++
    detailController?.abort()
    detailController = undefined
    detailSelection = null
    currentItem.value = null
    revisions.value = []
    links.value = []
    detailLoading.value = false
    detailError.value = null
    revisionsLoading.value = false
    revisionsHaveMore.value = false
  }

  function cancelRefresh(): void {
    clearTimeout(refreshTimer)
    refreshTimer = undefined
  }

  function scheduleRefresh(): void {
    if (disposed || selectedAgentId.value === null) return
    refreshPending = true
    if ((!listVisible && !detailSelection) || loading.value || refreshTimer !== undefined) return
    refreshTimer = setTimeout(() => {
      void search().catch(() => { /* The list exposes the refresh error. */ })
    }, 80)
  }

  function invalidateAccess(keepTimer = false): void {
    if (!keepTimer) cancelRefresh()
    refreshPending = false
    invalidateFindings()
    closeDetail()
    recallTruncated.value = false
    degradationReason.value = null
    searchRequest++
    browseController?.abort()
    browseController = null
    hits.value = []
    temporalWindow.value = null
    findings.value = []
    total.value = 0
    hasMore.value = false
    loading.value = false
    error.value = null
  }

  function recheckDetail(): void {
    if (!detailSelection || detailController || !detailLoading.value) return
    void openItem(detailSelection.id, detailSelection.revision).catch(() => { /* The store exposes the recheck error. */ })
  }

  function discardUnavailableDetail(): void {
    invalidateAccess()
    if (!detailsOnly) scheduleRefresh()
  }

  function refreshAccess(): void {
    const selection = detailSelection
    // Hide revoked data immediately. Repeated invalidations abort an obsolete
    // recheck and share the trailing list refresh for the next one.
    const pending = refreshTimer !== undefined && detailLoading.value
    invalidateAccess(true)
    if (selection) {
      detailSelection = selection
      detailLoading.value = true
      if (!pending) recheckDetail()
    }
    scheduleRefresh()
  }
  function refreshDocumentReferences(): void {
    // Keep an open summary draft while its source is updated. The detail view
    // separately reconciles the source permissions and its saved baseline.
    invalidateFindings()
    scheduleRefresh()
  }
  function retireDocumentReference(event: { data?: { id?: string } }): void {
    if (detailSelection && detailSelection.id === event.data?.id) closeDetail()
    refreshDocumentReferences()
  }
  function sessionChanged(): void {
    const next = sessionGeneration()
    if (session === next) return
    session = next
    if (selectedAgentId.value === null) invalidateAccess()
    else selectedAgentId.value = null
    selectedTopicItemId.value = null
    selectedContactItemId.value = null
    query.value = ''
    temporalTimezone.value = null
  }
  watch(selectedAgentId, () => invalidateAccess(), { flush: 'sync' })
  window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
  window.addEventListener('storage', sessionChanged)
  function subscribe(): void {
    if (disposed || subscribed) return
    subscribed = true
    websocket.createWebsocket()
    websocket.onEvent('memory', 'invalidate', refreshAccess)
    websocket.onEvent('document', 'invalidate', refreshAccess)
    websocket.onEvent('document', 'update', refreshDocumentReferences)
    websocket.onEvent('document', 'delete', retireDocumentReference)
    websocket.onConnect(refreshAccess)
  }
  function unsubscribe(): void {
    if (!subscribed) return
    subscribed = false
    websocket.offEvent('memory', 'invalidate', refreshAccess)
    websocket.offEvent('document', 'invalidate', refreshAccess)
    websocket.offEvent('document', 'update', refreshDocumentReferences)
    websocket.offEvent('document', 'delete', retireDocumentReference)
    websocket.offConnect(refreshAccess)
  }
  subscribe()
  onScopeDispose(() => {
    disposed = true
    searchRequest++
    detailRequest++
    cancelRefresh()
    invalidateFindings()
    browseController?.abort()
    detailController?.abort()
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    window.removeEventListener('storage', sessionChanged)
    unsubscribe()
  })

  async function openItem(id: string, revision?: number): Promise<MemoryItemDetail> {
    if (selectedAgentId.value === null) throw new Error('An agent is required')
    const request = ++detailRequest
    detailController?.abort()
    detailController = new AbortController()
    const { signal } = detailController
    revisionsLoading.value = false
    const reuseRevisions = revision !== undefined && currentItem.value?.id === id && revisions.value.length > 0
    const previousRevisions = revisions.value
    detailSelection = { id, revision }
    if (currentItem.value?.id !== id) {
      currentItem.value = null
      revisions.value = []
      links.value = []
    }
    detailLoading.value = true
    detailError.value = null
    try {
      const [item, itemRevisions, itemLinks] = await Promise.all([
        memoryService.getItem(id, selectedAgentId.value, revision, signal),
        reuseRevisions ? Promise.resolve(previousRevisions) : memoryService.listRevisions(id, selectedAgentId.value, revisionPageSize.value, 0, signal),
        memoryService.listLinks(id, selectedAgentId.value, signal),
      ])
      if (request === detailRequest) {
        currentItem.value = item
        revisions.value = itemRevisions
        if (!reuseRevisions) revisionsHaveMore.value = itemRevisions.length === revisionPageSize.value
        links.value = itemLinks
      }
      return item
    } catch (caught) {
      if (request === detailRequest) {
        if (lostAccess(caught)) discardUnavailableDetail()
        detailError.value = caught
        error.value = caught
      }
      throw caught
    } finally {
      if (request === detailRequest) detailLoading.value = false
    }
  }

  async function loadMoreRevisions(reset = false): Promise<void> {
    if (selectedAgentId.value === null || !currentItem.value || revisionsLoading.value) return
    const request = detailRequest
    const id = currentItem.value.id
    revisionsLoading.value = true
    try {
      const page = await memoryService.listRevisions(id, selectedAgentId.value, revisionPageSize.value, reset ? 0 : revisions.value.length, detailController?.signal)
      if (request !== detailRequest || currentItem.value?.id !== id) return
      revisions.value = reset ? page : [...revisions.value, ...page]
      revisionsHaveMore.value = page.length === revisionPageSize.value
    } catch (reason) {
      if (request !== detailRequest) return
      if (lostAccess(reason)) discardUnavailableDetail()
      throw reason
    } finally { if (request === detailRequest) revisionsLoading.value = false }
  }

  const byItem = computed(() => {
    const index = new Map<string, MemoryFinding[]>()
    for (const finding of findings.value) {
      for (const id of new Set([finding.primary_item_id, finding.related_item_id])) {
        if (!id) continue
        const rows = index.get(id) ?? []
        rows.push(finding)
        index.set(id, rows)
      }
    }
    return index
  })

  function findingsFor(itemId: string): MemoryFinding[] {
    return byItem.value.get(itemId) ?? []
  }

  // Writes may finish after closing a dialog, switching agent or signing out.
  // Keep the committed result, but never refresh a different context from it.
  function trackContext(): () => boolean {
    const generation = session
    const agent = selectedAgentId.value
    return () => !disposed && generation === session && agent === selectedAgentId.value
  }

  async function resolveFinding(
    finding: MemoryFinding,
    action: 'apply' | 'dismiss',
    canonicalItemId?: string,
  ): Promise<void> {
    const stillCurrent = trackContext()
    saving.value = true
    try {
      if (action === 'apply') await memoryService.applyFinding(finding.id, canonicalItemId)
      else await memoryService.dismissFinding(finding.id)
      if (!stillCurrent()) return
      findings.value = findings.value.filter(candidate => candidate.id !== finding.id)
    } finally {
      saving.value = false
    }
    void refreshAfterFindingResolution()
  }

  async function refreshAfterFindingResolution(): Promise<void> {
    try {
      const request = detailRequest
      await search({ refreshFindings: true })
      if (request !== detailRequest || currentItem.value === null || (refreshPending && listVisible)) return
      const currentId = currentItem.value.id
      const stillExists = detailsOnly || !listVisible || hits.value.some(hit => hit.item.id === currentId)
      if (stillExists) await openItem(currentId)
      else closeDetail()
    } catch {
      // search() already exposes the refresh error through the store. The
      // confirmed finding action must not keep its dialog open indefinitely.
    }
  }

  async function createItem(data: MemoryItemCreate): Promise<MemoryItem> {
    const stillCurrent = trackContext()
    saving.value = true
    try {
      const item = await memoryService.createItem(data)
      if (stillCurrent()) await search({ refreshFindings: true })
      return item
    } finally {
      saving.value = false
    }
  }

  async function updateItem(id: string, data: MemoryItemUpdate): Promise<MemoryItem> {
    if (selectedAgentId.value === null) throw new Error('An agent is required')
    const stillCurrent = trackContext()
    saving.value = true
    try {
      const item = currentItem.value?.id === id && currentItem.value.node_kind === 'document'
        ? await documentService.updateSummary(id, selectedAgentId.value, data)
        : await memoryService.updateItem(id, selectedAgentId.value, data)
      if (stillCurrent()) await search({ refreshFindings: true })
      if (stillCurrent() && detailSelection?.id === id) await openItem(id)
      return item
    } finally {
      saving.value = false
    }
  }

  async function forgetItem(id: string): Promise<void> {
    if (selectedAgentId.value === null) throw new Error('An agent is required')
    const stillCurrent = trackContext()
    saving.value = true
    try {
      await memoryService.forgetItem(id, selectedAgentId.value)
      if (!stillCurrent()) return
      if (detailSelection?.id === id) closeDetail()
      await search({ refreshFindings: true })
    } finally {
      saving.value = false
    }
  }

  async function createLink(targetItemId: string, relationType: MemoryRelationType): Promise<void> {
    if (selectedAgentId.value === null || currentItem.value === null) return
    const request = detailRequest
    const source = currentItem.value.id
    const agent = selectedAgentId.value
    saving.value = true
    try {
      await memoryService.createLink({
        source_item_id: source,
        target_item_id: targetItemId,
        relation_type: relationType,
      }, agent)
      if (request !== detailRequest) return
      const updated = await memoryService.listLinks(source, agent, detailController?.signal)
      if (request === detailRequest) links.value = updated
    } finally {
      saving.value = false
    }
  }

  return {
    hits,
    items,
    currentItem,
    revisions,
    revisionPageSize,
    revisionsHaveMore,
    revisionsLoading,
    loadMoreRevisions,
    links,
    findings,
    selectedAgentId,
    selectedTopicItemId,
    selectedContactItemId,
    query,
    temporal,
    temporalWindow,
    temporalTimezone,
    recallTruncated,
    degradationReason,
    loading,
    detailLoading,
    detailError,
    saving,
    error,
    hasMore,
    page,
    rowsPerPage,
    rowsPerPageOptions: MEMORY_PAGE_SIZE_OPTIONS,
    total,
    sortBy,
    sortDescending,
    search,
    setListVisible,
    leavePage,
    openItem,
    closeDetail,
    discardUnavailableDetail,
    loadFindings,
    findingsFor,
    resolveFinding,
    createItem,
    updateItem,
    forgetItem,
    createLink,
  }
}

export const useMemoryStore = defineStore('memory', () => useMemoryState())
