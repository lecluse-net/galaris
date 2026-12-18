import { documentService } from '@/app/document'
import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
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

export function useMemoryState({ detailsOnly = false } = {}) {
  const hits = ref<MemorySearchHit[]>([])
  const currentItem = ref<MemoryItemDetail | null>(null)
  const revisions = ref<MemoryRevision[]>([])
  const revisionPageSize = ref(50)
  const revisionsHaveMore = ref(false)
  const revisionsLoading = ref(false)
  let detailRequest = 0
  let detailSelection: { id: string; revision?: number } | null = null
  let searchRequest = 0
  let browseController: AbortController | null = null
  let listVisible = true
  let refreshPending = false

  function setListVisible(visible: boolean): boolean {
    listVisible = visible
    if (!visible && loading.value) {
      searchRequest++
      browseController?.abort()
      loading.value = false
      refreshPending = true
    }
    return visible && refreshPending
  }

  const links = ref<MemoryLink[]>([])
  const findings = ref<MemoryFinding[]>([])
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

  async function search(options: {
    page?: number
    rowsPerPage?: number
    resetPage?: boolean
    sortBy?: MemorySortField | null
    sortDescending?: boolean
  } = {}): Promise<void> {
    if (detailsOnly) {
      const agentId = selectedAgentId.value
      if (agentId === null) return
      const request = ++searchRequest
      const rows = await memoryService.listFindings(agentId)
      if (request === searchRequest && selectedAgentId.value === agentId) findings.value = rows
      return
    }
    // The graph owns its own query. Coalesce filter changes and socket
    // invalidations until the list is visible again.
    if (!listVisible) {
      refreshPending = true
      if (options.resetPage) page.value = 1
      return
    }
    refreshPending = false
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
      const [firstPage, newFindings, defaults] = await Promise.all([
        memoryService.browse(params),
        memoryService.listFindings(agentId),
        temporalTimezone.value === null ? memoryService.temporalDefaults() : null,
      ])
      if (request !== searchRequest || agentId !== selectedAgentId.value) return
      let result = firstPage
      const lastPage = Math.max(1, Math.ceil(result.total / rowsPerPage.value))
      if (page.value > lastPage) {
        page.value = lastPage
        result = await memoryService.browse({ ...params, offset: (lastPage - 1) * params.limit })
      }
      if (request !== searchRequest || agentId !== selectedAgentId.value) return
      if (defaults !== null) temporalTimezone.value = defaults.timezone
      hits.value = result.hits
      temporalWindow.value = result.temporal_window ?? null
      recallTruncated.value = result.recall_truncated ?? false
      degradationReason.value = result.degradation_reason ?? null
      findings.value = newFindings
      total.value = result.total
      hasMore.value = result.has_more
    } catch (caught) {
      if (request !== searchRequest || agentId !== selectedAgentId.value) return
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
      }
    }
  }

  function invalidateAccess(): void {
    recallTruncated.value = false
    degradationReason.value = null
    searchRequest++
    browseController?.abort()
    detailRequest++
    detailSelection = null
    hits.value = []
    temporalWindow.value = null
    findings.value = []
    currentItem.value = null
    revisions.value = []
    links.value = []
    total.value = 0
    hasMore.value = false
    loading.value = false
    detailLoading.value = false
    detailError.value = null
    revisionsLoading.value = false
    revisionsHaveMore.value = false
  }

  function refreshAccess(): void {
    const selection = detailSelection
    invalidateAccess()
    void search().catch(() => { /* The store exposes the refresh error. */ })
    if (selection) {
      void openItem(selection.id, selection.revision).catch(() => { /* The store exposes the recheck error. */ })
    }
  }
  function refreshDocumentReferences(): void {
    // Keep an open summary draft while its source is updated. The detail view
    // separately reconciles the source permissions and its saved baseline.
    void search().catch(() => { /* The store exposes the refresh error. */ })
  }
  function retireDocumentReference(event: { data?: { id?: string } }): void {
    if (currentItem.value?.node_kind === 'document' && currentItem.value.id === event.data?.id) {
      currentItem.value = null
      detailRequest++
    }
    refreshDocumentReferences()
  }
  watch(selectedAgentId, invalidateAccess, { flush: 'sync' })
  websocket.createWebsocket()
  websocket.onEvent('memory', 'invalidate', refreshAccess)
  websocket.onEvent('document', 'update', refreshDocumentReferences)
  websocket.onEvent('document', 'delete', retireDocumentReference)
  websocket.onConnect(refreshAccess)
  onScopeDispose(() => {
    browseController?.abort()
    websocket.offEvent('memory', 'invalidate', refreshAccess)
    websocket.offEvent('document', 'update', refreshDocumentReferences)
    websocket.offEvent('document', 'delete', retireDocumentReference)
    websocket.offConnect(refreshAccess)
  })

  async function openItem(id: string, revision?: number): Promise<MemoryItemDetail> {
    if (selectedAgentId.value === null) throw new Error('An agent is required')
    const request = ++detailRequest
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
        memoryService.getItem(id, selectedAgentId.value, revision),
        reuseRevisions ? Promise.resolve(previousRevisions) : memoryService.listRevisions(id, selectedAgentId.value, revisionPageSize.value),
        memoryService.listLinks(id, selectedAgentId.value),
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
      const page = await memoryService.listRevisions(id, selectedAgentId.value, revisionPageSize.value, reset ? 0 : revisions.value.length)
      if (request !== detailRequest || currentItem.value?.id !== id) return
      revisions.value = reset ? page : [...revisions.value, ...page]
      revisionsHaveMore.value = page.length === revisionPageSize.value
    } finally { revisionsLoading.value = false }
  }

  function findingsFor(itemId: string): MemoryFinding[] {
    return findings.value.filter(finding => (
      finding.primary_item_id === itemId || finding.related_item_id === itemId
    ))
  }

  async function resolveFinding(
    finding: MemoryFinding,
    action: 'apply' | 'dismiss',
    canonicalItemId?: string,
  ): Promise<void> {
    saving.value = true
    try {
      if (action === 'apply') await memoryService.applyFinding(finding.id, canonicalItemId)
      else await memoryService.dismissFinding(finding.id)
      findings.value = findings.value.filter(candidate => candidate.id !== finding.id)
    } finally {
      saving.value = false
    }
    void refreshAfterFindingResolution()
  }

  async function refreshAfterFindingResolution(): Promise<void> {
    try {
      await search()
      if (currentItem.value === null) return
      const currentId = currentItem.value.id
      const stillExists = detailsOnly || hits.value.some(hit => hit.item.id === currentId)
      if (stillExists) await openItem(currentId)
      else currentItem.value = null
    } catch {
      // search() already exposes the refresh error through the store. The
      // confirmed finding action must not keep its dialog open indefinitely.
    }
  }

  async function createItem(data: MemoryItemCreate): Promise<MemoryItem> {
    saving.value = true
    try {
      const item = await memoryService.createItem(data)
      await search()
      return item
    } finally {
      saving.value = false
    }
  }

  async function updateItem(id: string, data: MemoryItemUpdate): Promise<MemoryItem> {
    if (selectedAgentId.value === null) throw new Error('An agent is required')
    saving.value = true
    try {
      const item = currentItem.value?.id === id && currentItem.value.node_kind === 'document'
        ? await documentService.updateSummary(id, selectedAgentId.value, data)
        : await memoryService.updateItem(id, selectedAgentId.value, data)
      await search()
      await openItem(id)
      return item
    } finally {
      saving.value = false
    }
  }

  async function forgetItem(id: string): Promise<void> {
    if (selectedAgentId.value === null) throw new Error('An agent is required')
    saving.value = true
    try {
      await memoryService.forgetItem(id, selectedAgentId.value)
      currentItem.value = null
      revisions.value = []
      links.value = []
      await search()
    } finally {
      saving.value = false
    }
  }





  async function createLink(targetItemId: string, relationType: MemoryRelationType): Promise<void> {
    if (selectedAgentId.value === null || currentItem.value === null) return
    saving.value = true
    try {
      await memoryService.createLink({
        source_item_id: currentItem.value.id,
        target_item_id: targetItemId,
        relation_type: relationType,
      }, selectedAgentId.value)
      links.value = await memoryService.listLinks(currentItem.value.id, selectedAgentId.value)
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
    openItem,
    findingsFor,
    resolveFinding,
    createItem,
    updateItem,
    forgetItem,


    createLink,
  }
}

export const useMemoryStore = defineStore('memory', () => useMemoryState())
