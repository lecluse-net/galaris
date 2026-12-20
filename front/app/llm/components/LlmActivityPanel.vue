<template>
  <div>
    <div class="row q-col-gutter-md q-mb-lg">
      <div v-for="metric in metrics" :key="metric.label" class="col-6 col-md">
        <q-card
          flat
          bordered
          class="full-height llm-metric-card"
          :class="{
            'llm-metric-card--interactive': metric.key === 'errors',
            'llm-metric-card--active': metric.key === 'errors' && errorsOnly,
          }"
          :role="metric.key === 'errors' ? 'button' : undefined"
          :tabindex="metric.key === 'errors' ? 0 : undefined"
          :aria-pressed="metric.key === 'errors' ? errorsOnly : undefined"
          @click="metric.key === 'errors' && toggleErrorsOnly()"
          @keydown.enter.prevent="metric.key === 'errors' && toggleErrorsOnly()"
          @keydown.space.prevent="metric.key === 'errors' && toggleErrorsOnly()"
        >
          <q-card-section class="row items-center no-wrap">
            <q-avatar :color="metric.color" text-color="white" :icon="metric.icon" />
            <div class="col q-ml-md" style="min-width: 0">
              <div class="text-caption text-grey-7 ellipsis">{{ metric.label }}</div>
              <div class="text-h5 text-weight-medium ellipsis" :title="String(metric.value)">{{ metric.value }}</div>
            </div>
          </q-card-section>
          <q-tooltip v-if="metric.key === 'errors'">
            {{ $t(errorsOnly ? 'llmCalls.metrics.showAll' : 'llmCalls.metrics.showErrorsOnly') }}
          </q-tooltip>
        </q-card>
      </div>
    </div>

    <q-banner v-if="error" rounded class="bg-solaire-red-light text-negative q-mb-md">{{ error }}</q-banner>
    <q-chip v-if="deepRoom" removable outline color="primary" @remove="filterDeep(null)">
      {{ $t('llmCalls.deepFilter') }}
    </q-chip>

    <section class="q-mb-lg">
      <q-card v-if="!runningCalls.length" flat bordered>
        <q-card-section class="text-center text-grey-7 q-py-lg">
          <q-icon name="hourglass_empty" size="32px" class="q-mb-sm" />
          <div>{{ $t('executionMonitoring.noneInProgress') }}</div>
        </q-card-section>
      </q-card>
      <div v-else class="column q-gutter-md">
        <LlmCall
          v-for="call in runningCalls"
          :key="call.id"
          :call="call"
          :agent-name="agentName(call.agent_id)"
          :agent-avatar-url="agentAvatarUrl(call.agent_id)"
          :work-color="workColor(call)"
          :deletable="canPurge"
          filterable @filter-deep="filterDeep"
          @delete="requestDelete"
        />
      </div>
    </section>

    <section>
      <q-card flat bordered class="llm-history-card">
        <q-card-section class="llm-history-header">
          <div class="row items-center justify-between no-wrap llm-history-header-row">
            <div class="row items-center no-wrap">
              <q-icon
                :name="errorsOnly ? 'error' : 'history'"
                :color="errorsOnly ? 'negative' : 'primary'"
                size="sm"
                class="q-mr-sm"
              />
              <span class="text-subtitle1">
                {{ $t(errorsOnly ? 'llmCalls.errorHistory' : 'llmCalls.recent', { count: historyPagination.rowsNumber }) }}
              </span>
            </div>
            <ExecutionDateFilters
              v-model:date-from="dateFrom"
              v-model:date-to="dateTo"
              @change="dateRangeChanged"
            />
          </div>
          <q-separator class="q-mt-sm" />
        </q-card-section>
        <q-table
          v-model:pagination="historyPagination"
          :rows="recentCalls"
          :columns="historyColumns"
          row-key="id"
          grid
          flat
          hide-header
          :loading="loading"
          :rows-per-page-options="[10, 20, 50, 100, 500]"
          :no-data-label="$t(errorsOnly ? 'llmCalls.noRecentErrors' : 'llmCalls.noRecent')"
          class="llm-history-table"
          @request="onHistoryRequest"
        >
          <template #item="props">
            <div class="col-12 q-px-md q-pb-md">
              <LlmCall
                :call="props.row"
                :agent-name="agentName(props.row.agent_id)"
                :agent-avatar-url="agentAvatarUrl(props.row.agent_id)"
                :work-color="workColor(props.row)"
                :deletable="canPurge"
                filterable @filter-deep="filterDeep"
                @delete="requestDelete"
              />
            </div>
          </template>
        </q-table>
      </q-card>
    </section>
  </div>
</template>

<script setup lang="ts">
import { ExecutionDateFilters, showConfirmationDialog } from '@/core/util'
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { sessionGeneration } from '@/core/api'
import { useI18n } from 'vue-i18n'
import { formatDollars, onSessionReadInvalidation } from '@/core/util/facade'
import { useQuasar, type QTableColumn, type QTableProps } from 'quasar'
import { websocket } from '@/core/websocket'
import { usePrivilegeStore, privileges } from '@/core/authorize'
import { useAgentChoices } from '@/app/agent'
import { agentService } from '@/app/agent/facade'
import LlmCall from './LlmCall.vue'
import { llmCallService } from '../services/llmCallService'
import { assignWorkColors, callWorkKey, type LlmWorkColor } from '../workColors'
import type { LLMCall, LLMCallPage, LLMCallSummary } from '../types'
import { useLlmCallProgress } from '../useLlmCallProgress'
import { useLlmInvalidation } from '../useLlmInvalidation'

const { t, locale } = useI18n()
const $q = useQuasar()
const privilegeStore = usePrivilegeStore()
const canRead = computed(() => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL]))
const choices = useAgentChoices(() => 'management', () => canRead.value)
const agents = computed(() => new Map(choices.agents.map(agent => [agent.id, agent])))
const liveCalls = ref<LLMCall[]>([])
const deepRoom = ref<string | null>(null)
const recentCalls = ref<LLMCall[]>([])
const agentAvatarUrls = reactive<Record<number, string>>({})
const loading = ref(false)
const error = ref('')
const errorsOnly = ref(false)
const dateFrom = ref<string | null>(null)
const dateTo = ref<string | null>(null)
const summary = ref<LLMCallSummary>({
  running: 0,
  completed: 0,
  errors: 0,
  total_cost: 0,
  total_inference_cost: 0,
})
const canPurge = computed(() => privilegeStore.hasPrivilege(privileges.LLM_CALL_PURGE))
let liveRequest: AbortController | undefined
let historyRequest: AbortController | undefined
let requestedPage: HistoryRequest['pagination'] | undefined
let historyRefreshTimer: ReturnType<typeof setTimeout> | undefined

type HistoryRequest = Parameters<NonNullable<QTableProps['onRequest']>>[0]

const historyColumns: QTableColumn[] = [
  { name: 'call', label: '', field: 'id' },
]
const historyPagination = ref({ page: 1, rowsPerPage: 50, rowsNumber: 0 })
const runningCalls = computed(() => liveCalls.value.filter(call => call.status === 'running'))
const workColors = computed(() => assignWorkColors([runningCalls.value, recentCalls.value]))

const metrics = computed(() => [
  { key: 'completed', label: t('llmCalls.metrics.completed'), value: summary.value.completed, icon: 'check_circle', color: 'positive' },
  { key: 'cost', label: t('llmCalls.metrics.cost'), value: formatCost(summary.value.total_cost), icon: 'payments', color: 'secondary' },
  { key: 'inferenceCost', label: t('llmCalls.metrics.inferenceCost'), value: formatCost(summary.value.total_inference_cost), icon: 'calculate', color: 'solaire-iris' },
  { key: 'running', label: t('llmCalls.metrics.running'), value: summary.value.running, icon: 'motion_photos_on', color: 'primary' },
  { key: 'errors', label: t('llmCalls.metrics.errors'), value: summary.value.errors, icon: 'error', color: 'negative' },
])

async function load(): Promise<void> {
  if (!canRead.value) return
  const session = sessionGeneration()
  liveRequest?.abort()
  const request = liveRequest = new AbortController()
  const filter = deepRoom.value
  const current = () => canRead.value && !request.signal.aborted && session === sessionGeneration() && filter === deepRoom.value
  loading.value = true
  error.value = ''
  try {
    const [runningCalls] = await Promise.all([
      llmCallService.getRunning(50, undefined, undefined, request.signal, filter),
      loadHistoryPage(requestedPage?.page, requestedPage?.rowsPerPage),
    ])
    if (!current()) return
    liveCalls.value = runningCalls
      .sort(sortCalls)
  } catch (reason) {
    if (!current()) return
    liveCalls.value = []
    recentCalls.value = []
    error.value = reason instanceof Error ? reason.message : t('llmCalls.loadError')
  } finally {
    if (current()) loading.value = false
  }
}

async function loadHistoryPage(
  page: number = historyPagination.value.page,
  rowsPerPage: number = historyPagination.value.rowsPerPage,
): Promise<void> {
  if (!canRead.value) return
  clearTimeout(historyRefreshTimer)
  historyRequest?.abort()
  const request = historyRequest = new AbortController()
  const session = sessionGeneration()
  const filter = deepRoom.value
  const current = () => canRead.value && !request.signal.aborted && session === sessionGeneration() && filter === deepRoom.value
  const read = (index: number) => llmCallService.getHistory(
    index, rowsPerPage, errorsOnly.value, dateFrom.value, dateTo.value, filter, request.signal,
  )
  try {
    let response = await read(page)
    if (!current()) return
    const lastPage = Math.max(1, Math.ceil(response.total / response.page_size))
    if (response.page > lastPage) response = await read(lastPage)
    if (current()) applyHistoryPage(response)
  } catch (reason) {
    if (current()) throw reason
  }
}

function filterDeep(room: string | null): void {
  if (deepRoom.value === room) return
  deepRoom.value = room
  requestedPage = undefined
  historyPagination.value.page = 1
  liveCalls.value = []
  recentCalls.value = []
  void load()
}

function applyHistoryPage(response: LLMCallPage): void {
  recentCalls.value = response.items
  summary.value = response.summary
  historyPagination.value = {
    page: response.page,
    rowsPerPage: response.page_size,
    rowsNumber: response.total,
  }
}

async function onHistoryRequest(request: HistoryRequest): Promise<void> {
  requestedPage = request.pagination
  loading.value = true
  error.value = ''
  try {
    await loadHistoryPage(request.pagination.page, request.pagination.rowsPerPage)
  } catch (reason) {
    error.value = reason instanceof Error ? reason.message : t('llmCalls.loadError')
  } finally {
    if (requestedPage === request.pagination) {
      requestedPage = undefined
      loading.value = false
    }
  }
}

function refreshHistory(): void {
  if (document.hidden) return // The visibility resume refresh loads the latest history.
  void loadHistoryPage().catch((reason: unknown) => {
    error.value = reason instanceof Error ? reason.message : t('llmCalls.loadError')
  })
}

function scheduleHistoryRefresh(): void {
  if (historyRefreshTimer) clearTimeout(historyRefreshTimer)
  if (document.hidden) return
  historyRefreshTimer = setTimeout(refreshHistory, 300)
}

function toggleErrorsOnly(): void {
  requestedPage = undefined
  errorsOnly.value = !errorsOnly.value
  historyPagination.value.page = 1
  loading.value = true
  error.value = ''
  void loadHistoryPage(1, historyPagination.value.rowsPerPage)
    .catch((reason: unknown) => {
      error.value = reason instanceof Error ? reason.message : t('llmCalls.loadError')
    })
    .finally(() => {
      loading.value = false
    })
}

function dateRangeChanged(): void {
  requestedPage = undefined
  historyPagination.value.page = 1
  loading.value = true
  void loadHistoryPage(1, historyPagination.value.rowsPerPage)
    .catch((reason: unknown) => {
      error.value = reason instanceof Error ? reason.message : t('llmCalls.loadError')
    })
    .finally(() => {
      loading.value = false
    })
}

function upsert(call: LLMCall): void {
  if (!canRead.value) return
  if (deepRoom.value && call.deep_room_id !== deepRoom.value) return
  const index = liveCalls.value.findIndex(item => item.id === call.id)
  if (call.status !== 'running') {
    if (index >= 0) liveCalls.value.splice(index, 1)
    scheduleHistoryRefresh()
    return
  }
  if (index >= 0) liveCalls.value[index] = call
  else liveCalls.value.unshift(call)
  liveCalls.value.sort(sortCalls)
  scheduleHistoryRefresh()
}

const onCreate = (response: { data: LLMCall }) => upsert(response.data)
const onUpdate = (response: { data: LLMCall }) => upsert(response.data)
useLlmCallProgress(id => liveCalls.value.find(call => call.id === id), call => {
  const index = liveCalls.value.findIndex(item => item.id === call.id)
  if (index >= 0) liveCalls.value[index] = call
})
// After a server purge, retain only calls that are still running locally.
const onCleanup = () => {
  liveCalls.value = liveCalls.value.filter(call => call.status === 'running')
  recentCalls.value = []
  historyPagination.value = {
    page: 1,
    rowsPerPage: historyPagination.value.rowsPerPage,
    rowsNumber: 0,
  }
  refreshHistory()
}
const onDelete = (response: { data: { id: string } }) => {
  removeCall(response.data.id)
  refreshHistory()
}

useLlmInvalidation(() => canRead.value ? deepRoom.value ?? 'all' : null, load, 30_000)
watch(canRead, allowed => {
  if (allowed) { void load(); void loadAgents(); return }
  clearTimeout(historyRefreshTimer)
  liveRequest?.abort()
  historyRequest?.abort()
  requestedPage = undefined
  loading.value = false
  liveCalls.value = []
  recentCalls.value = []
  summary.value = { running: 0, completed: 0, errors: 0, total_cost: 0, total_inference_cost: 0 }
  historyPagination.value = { page: 1, rowsPerPage: 50, rowsNumber: 0 }
})

onMounted(() => {
  void load()
  void loadAgents()
  websocket.createWebsocket()
  websocket.onEvent('llm_call', 'create', onCreate)
  websocket.onEvent('llm_call', 'update', onUpdate)
  websocket.onEvent('llm_call', 'cleanup', onCleanup)
  websocket.onEvent('llm_call', 'delete', onDelete)
})

onBeforeUnmount(() => {
  liveRequest?.abort()
  historyRequest?.abort()
  websocket.offEvent('llm_call', 'create', onCreate)
  websocket.offEvent('llm_call', 'update', onUpdate)
  websocket.offEvent('llm_call', 'cleanup', onCleanup)
  websocket.offEvent('llm_call', 'delete', onDelete)
  clearTimeout(historyRefreshTimer)
  stopAvatarUpdates()
  for (const id of avatars.keys()) releaseAvatar(id)
})

function removeCall(callId: string): void {
  liveCalls.value = liveCalls.value.filter(call => call.id !== callId)
  const removedFromHistory = recentCalls.value.some(call => call.id === callId)
  recentCalls.value = recentCalls.value.filter(call => call.id !== callId)
  if (removedFromHistory) {
    historyPagination.value.rowsNumber = Math.max(0, historyPagination.value.rowsNumber - 1)
  }
}

function requestDelete(call: LLMCall): void {
  if (!canPurge.value) {
    $q.notify({ type: 'negative', message: t('llmCalls.notify.deleteDenied') })
    return
  }
  showConfirmationDialog({
    title: t('llmCalls.deleteConfirm'),
    message: t('llmCalls.deleteMessage'),
    cancel: { flat: true, label: t('llmCalls.cancel') },
    ok: { flat: true, color: 'negative', label: t('llmCalls.delete') },
  }).onOk(() => {
    void deleteCall(call.id)
  })
}

async function deleteCall(callId: string): Promise<void> {
  try {
    await llmCallService.delete(callId)
    removeCall(callId)
    await loadHistoryPage()
    $q.notify({ type: 'positive', message: t('llmCalls.notify.deleted') })
  } catch (reason) {
    $q.notify({ type: 'negative', message: t('llmCalls.notify.deleteError') })
  }
}

function sortCalls(a: LLMCall, b: LLMCall): number {
  return b.started_at.localeCompare(a.started_at)
}

function agentName(agentId?: number): string | undefined {
  return agentId ? agents.value.get(agentId)?.label : undefined
}

function agentAvatarUrl(agentId?: number): string | undefined {
  return agentId ? agentAvatarUrls[agentId] : undefined
}

async function loadAgents(): Promise<void> {
  if (!canRead.value) return
  const session = sessionGeneration()
  try { await choices.fetchAgents() }
  catch { if (canRead.value && session === sessionGeneration()) error.value = t('common.anError') }
}

// Keep one object URL per agent on the current page or in the running list.
const avatars = new Map<number, { controller: AbortController, version?: string | null }>()
function releaseAvatar(id: number) {
  avatars.get(id)?.controller.abort()
  avatars.delete(id)
  const url = agentAvatarUrls[id]
  if (url) URL.revokeObjectURL(url)
  delete agentAvatarUrls[id]
}

const visibleAvatars = computed(() => {
  const visible = new Map<number, string | null | undefined>()
  if (canRead.value) for (const call of [...runningCalls.value, ...recentCalls.value]) {
    const agent = call.agent_id && agents.value.get(call.agent_id)
    if (agent && agent.has_avatar) visible.set(agent.id, agent.updated_at)
  }
  return visible
})

function syncAvatars(visible: Map<number, string | null | undefined>) {
  for (const [id, entry] of avatars) {
    if (!visible.has(id) || visible.get(id) !== entry.version) releaseAvatar(id)
  }
  const session = sessionGeneration()
  for (const [id, version] of visible) {
    if (avatars.has(id)) continue
    const controller = new AbortController()
    avatars.set(id, { controller, version })
    void agentService.getAvatarBlobUrl(id, controller.signal, version).then(url => {
      if (controller.signal.aborted || session !== sessionGeneration()) URL.revokeObjectURL(url)
      else agentAvatarUrls[id] = url
    }).catch(() => {
      if (!controller.signal.aborted) releaseAvatar(id)
    })
  }
}
watch(visibleAvatars, syncAvatars)
const stopAvatarUpdates = onSessionReadInvalidation('agent-avatar', key => {
  for (const id of avatars.keys()) if (key === undefined || key === String(id)) releaseAvatar(id)
  if (key !== undefined) syncAvatars(visibleAvatars.value)
})

function workColor(call: LLMCall): LlmWorkColor {
  return workColors.value.get(callWorkKey(call))!
}

function formatCost(cost: number): string {
  return formatDollars(cost || 0, locale.value, { minimumFractionDigits: 4 })
}
</script>

<style scoped>
.llm-history-header {
  padding-bottom: 0;
}

.llm-history-header-row {
  gap: 12px;
}

.llm-history-table {
  background: transparent;
}

.llm-history-table :deep(.q-table__bottom) {
  padding-right: 0;
  padding-left: 0;
}

.llm-metric-card {
  transition: border-color 160ms ease, box-shadow 160ms ease, transform 160ms ease;
}

.llm-metric-card--interactive {
  cursor: pointer;
}

.llm-metric-card--interactive:hover,
.llm-metric-card--interactive:focus-visible {
  border-color: var(--q-negative);
  box-shadow: 0 4px 14px rgb(193 40 46 / 14%);
  outline: none;
  transform: translateY(-1px);
}

.llm-metric-card--active {
  border-color: var(--q-negative);
  box-shadow: 0 0 0 1px var(--q-negative), 0 5px 16px rgb(193 40 46 / 18%);
}

@media (max-width: 1023px) {
  .llm-history-header-row {
    flex-wrap: wrap;
  }

  .llm-history-header-row :deep(.execution-date-filters) {
    width: 100%;
  }
}

@media (max-width: 599px) {
  .llm-metric-card :deep(.q-card__section) {
    padding: 12px;
  }

  .llm-metric-card :deep(.q-avatar) {
    font-size: 36px;
  }

  .llm-metric-card :deep(.q-ml-md) {
    margin-left: 8px;
  }

  .llm-history-table :deep(.q-table__grid-item) {
    padding-right: 8px;
    padding-left: 8px;
  }
}
</style>
