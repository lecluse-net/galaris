<template>
  <div class="row q-col-gutter-lg items-stretch">
    <div v-if="canReadWorkItems" class="col-12 col-lg-6">
      <q-card flat class="activity-card full-height">
        <DashboardSectionHeader
          compact
          inline-on-mobile
          icon="psychology"
          tone="blue"
          :title="t('index.dashboard.liveActivity.workItemsTitle')"
          :subtitle="t('index.dashboard.liveActivity.workItemsSubtitle')"
        >
          <template #badge>
            <q-badge rounded color="primary" class="activity-count-badge">{{ activeWorkItems.length }}</q-badge>
            <span class="live-label"><span class="live-pulse" aria-hidden="true"></span>{{ t('index.dashboard.liveActivity.live') }}</span>
          </template>
          <template #action>
            <q-btn outline

              dense
              no-caps
              color="primary"
              icon-right="arrow_forward"
              :label="t('index.dashboard.liveActivity.allWorkItems')"
              to="/work"
              class="activity-header-action"
            />
          </template>
        </DashboardSectionHeader>

        <q-separator />

        <q-card-section class="activity-body">
          <div v-if="workItemsLoading && !activeWorkItems.length" class="activity-loading">
            <q-skeleton type="rect" height="62px" />
          </div>
          <div v-else-if="workItemsError && !activeWorkItems.length" class="activity-empty activity-empty--error">
            <q-icon name="cloud_off" size="28px" />
            <span>{{ t('index.dashboard.liveActivity.loadError') }}</span>
          </div>
          <div v-else-if="!activeWorkItems.length" class="activity-empty">
            <q-icon name="psychology" size="30px" />
            <span>{{ t('index.dashboard.liveActivity.noWorkItems') }}</span>
          </div>
          <q-list v-else separator class="activity-list">
            <q-item
              v-for="work in activeWorkItems"
              :key="work.id"
              clickable
              v-ripple
              role="button"
              @click="selectedWorkId = work.id"
              class="activity-item"
            >
              <q-item-section avatar class="activity-avatar-section">
                <q-avatar size="38px" class="activity-avatar">
                  <img v-if="agentAvatarUrl(work.agent_id)" :src="agentAvatarUrl(work.agent_id)" alt="" />
                  <q-icon v-else name="smart_toy" color="primary" size="21px" />
                </q-avatar>
                <span class="live-pulse" aria-hidden="true"></span>
              </q-item-section>
              <q-item-section class="activity-content">
                <q-item-label class="activity-primary-line">
                  <strong>{{ work.label }}</strong>
                  <span>{{ agentName(work.agent_id) }}</span>
                </q-item-label>
                <q-item-label caption lines="1" class="activity-excerpt">
                  {{ workExcerpt(work) }}
                </q-item-label>
              </q-item-section>
              <q-item-section side class="activity-side">
                <q-icon
                  :name="workStatus(work).icon"
                  :color="workStatus(work).color"
                  size="18px"
                  :class="{ 'activity-spin': work.status === 'DISPATCH' }"
                />
                <span>{{ t(workStatus(work).labelKey) }}</span>
              </q-item-section>
            </q-item>
          </q-list>
        </q-card-section>
      </q-card>
    </div>

    <div v-if="canReadCalls" class="col-12 col-lg-6">
      <q-card flat class="activity-card full-height">
        <DashboardSectionHeader
          compact
          inline-on-mobile
          icon="monitor_heart"
          tone="violet"
          :title="t('index.dashboard.liveActivity.llmTitle')"
          :subtitle="t('index.dashboard.liveActivity.llmSubtitle')"
        >
          <template #badge>
            <q-badge rounded color="solaire-iris" class="activity-count-badge">{{ runningCalls.length }}</q-badge>
            <span class="live-label"><span class="live-pulse" aria-hidden="true"></span>{{ t('index.dashboard.liveActivity.live') }}</span>
          </template>
          <template #action>
            <q-btn outline

              dense
              no-caps
              color="primary"
              icon-right="arrow_forward"
              :label="t('index.dashboard.liveActivity.allCalls')"
              :to="{ path: '/work', query: { tab: 'llm' } }"
              class="activity-header-action"
            />
          </template>
        </DashboardSectionHeader>

        <q-separator />

        <q-card-section class="activity-body">
          <div v-if="callsLoading && !runningCalls.length" class="activity-loading">
            <q-skeleton type="rect" height="62px" />
          </div>
          <div v-else-if="callsError && !runningCalls.length" class="activity-empty activity-empty--error">
            <q-icon name="cloud_off" size="28px" />
            <span>{{ t('index.dashboard.liveActivity.loadError') }}</span>
          </div>
          <div v-else-if="!runningCalls.length" class="activity-empty">
            <q-icon name="hourglass_empty" size="30px" />
            <span>{{ t('index.dashboard.liveActivity.noCalls') }}</span>
          </div>
          <q-list v-else separator class="activity-list">
            <q-item
              v-for="call in runningCalls"
              :key="call.id"
              clickable
              v-ripple
              :to="{ path: '/work', query: { tab: 'llm' } }"
              class="activity-item"
            >
              <q-item-section avatar class="activity-avatar-section">
                <q-avatar size="38px" class="activity-avatar activity-avatar--llm">
                  <img v-if="agentAvatarUrl(call.agent_id)" :src="agentAvatarUrl(call.agent_id)" alt="" />
                  <q-icon v-else name="smart_toy" color="solaire-iris" size="21px" />
                </q-avatar>
                <span class="live-pulse" aria-hidden="true"></span>
              </q-item-section>
              <q-item-section class="activity-content">
                <q-item-label class="activity-primary-line">
                  <strong>{{ call.work_label || call.process_label || agentName(call.agent_id) }}</strong>
                  <span>{{ call.effective_model || call.requested_model }}</span>
                </q-item-label>
                <q-item-label caption lines="1" class="activity-excerpt">
                  {{ callExcerpt(call) }}
                </q-item-label>
                <div class="activity-call-metrics q-mt-xs">
                  <LlmCallTokenBadge :call="call" />
                  <q-badge color="solaire-violet">
                    <q-icon name="attach_money" size="xs" class="q-mr-xs" />
                    {{ formatBilledCost(call.cost) }}
                  </q-badge>
                </div>
              </q-item-section>
              <q-item-section side class="activity-side activity-side--llm">
                <q-spinner-dots color="solaire-iris" size="20px" />
                <span>{{ t('index.dashboard.liveActivity.generating') }}</span>
              </q-item-section>
            </q-item>
          </q-list>
        </q-card-section>
      </q-card>
    </div>
    <ResourceDetailDialog v-if="selectedWorkTarget && canReadWorkItems" :target="selectedWorkTarget"
      @close="selectedWorkId = null" />
  </div>
</template>

<script setup lang="ts">
import { ResourceDetailDialog, richTextExcerpt, useResourceDetail } from '@/core/util'
import { isCatalogueAccessDenied, onPeerImageChange, onSessionReadInvalidation, startVisiblePolling } from '@/core/util/facade'
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch, type ComputedRef, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { agentService } from '@/app/agent/facade'
import { useAgentChoices } from '@/app/agent'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { formatBilledCost, LlmCallTokenBadge, useLlmCallProgress } from '@/app/llm'
import { llmCallService } from '@/app/llm/facade'
import type { LLMCall, LLMToolCall } from '@/app/llm/types'
import { workService } from '@/app/work/interface'
import { getWorkDisplayStatus, getWorkStatusConfig, isWorkStatusAction } from '@/app/work/interface'
import type { AIMessage, Work } from '@/app/work/types'
import { websocket } from '@/core/websocket'
import DashboardSectionHeader from './DashboardSectionHeader.vue'

const MAX_ITEMS = 5
const { t } = useI18n()
const privilegeStore = usePrivilegeStore()
const canReadWorkItems = computed(() => privilegeStore.hasAnyPrivilege([privileges.WORK_ACCESS, privileges.WORK_EDIT]))
const canReadCalls = computed(() => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL]))
const work_items = ref<Work[]>([])
const { id: selectedWorkId, target: selectedWorkTarget } = useResourceDetail('work')
const calls = ref<LLMCall[]>([])
const agentAvatarUrls = reactive<Record<number, string>>({})
let disposed = false
let stopPolling: (() => void) | undefined

const activeWorkItems = computed(() => work_items.value
  .filter(work => isWorkStatusAction(work.status) && !work.paused)
  .sort((a, b) => activityDate(b).localeCompare(activityDate(a)))
  .slice(0, MAX_ITEMS))

const runningCalls = computed(() => calls.value
  .filter(call => call.status === 'running')
  .sort((a, b) => b.started_at.localeCompare(a.started_at))
  .slice(0, MAX_ITEMS))

const displayedIds = computed<Set<number>>(previous => {
  const ids = new Set<number>()
  for (const row of [...activeWorkItems.value, ...runningCalls.value]) {
    if (row.agent_id) ids.add(row.agent_id)
  }
  return previous && previous.size === ids.size && [...ids].every(id => previous.has(id)) ? previous : ids
})
const choices = useAgentChoices(undefined, () => displayedIds.value.size > 0)
const agents = computed(() => {
  const ids = displayedIds.value
  return ids.size ? choices.agents.filter(agent => ids.has(agent.id)) : []
})
const visibleAvatars = computed(() => new Map(
  agents.value.filter(agent => agent.has_avatar).map(agent => [agent.id, agent.updated_at]),
))

function activityDate(work: Work): string {
  return work.updated_at || work.created_at || ''
}

function agentName(agentId?: number): string {
  if (!agentId) return t('index.dashboard.agentFallback')
  const agent = agents.value.find(item => item.id === agentId)
  if (!agent) return t('index.dashboard.liveActivity.agentNumber', { id: agentId })
  return agent.label || t('index.dashboard.liveActivity.agentNumber', { id: agentId })
}

function agentAvatarUrl(agentId?: number): string | undefined {
  return agentId ? agentAvatarUrls[agentId] : undefined
}

function workStatus(work: Work) {
  return getWorkStatusConfig(getWorkDisplayStatus(work))
}

function workExcerpt(work: Work): string {
  const messages = work.execution_result?.messages || []
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index]
    if (message?.content?.trim()) return messageExcerpt(message)
  }
  return compactText(richTextExcerpt(work.objective ?? '') || t('index.dashboard.liveActivity.workFallback'))
}

function messageExcerpt(message: AIMessage): string {
  const content = compactText(message.content)
  return message.type === 'tool'
    ? `${t('index.dashboard.liveActivity.tool', { name: message.tool_name || t('index.dashboard.liveActivity.unknownTool') })}${content ? ` — ${content}` : ''}`
    : content
}

function callExcerpt(call: LLMCall): string {
  const runningTool = [...(call.tool_calls || [])]
    .reverse()
    .find(tool => !isToolFinished(tool))
  if (runningTool) return toolExcerpt(runningTool, true)

  const response = compactText(call.response_text)
  if (response) return response

  const lastTool = call.tool_calls?.[call.tool_calls.length - 1]
  if (lastTool) return toolExcerpt(lastTool, false)

  return compactText(call.reasoning || call.prompt || t('index.dashboard.liveActivity.callFallback'))
}

function isToolFinished(tool: LLMToolCall): boolean {
  return ['completed', 'success', 'error', 'failed', 'cancelled'].includes(tool.status.toLowerCase())
}

function toolExcerpt(tool: LLMToolCall, running: boolean): string {
  const prefix = t(
    running ? 'index.dashboard.liveActivity.toolRunning' : 'index.dashboard.liveActivity.tool',
    { name: tool.name || t('index.dashboard.liveActivity.unknownTool') },
  )
  const details = compactText(summarizeValue(running ? tool.arguments : tool.result ?? tool.arguments))
  return `${prefix}${details ? ` — ${details}` : ''}`
}

function summarizeValue(value: unknown): string {
  if (typeof value === 'string') return value
  if (value === null || value === undefined) return ''
  try {
    return JSON.stringify(value)
  } catch {
    return String(value)
  }
}

function compactText(value: string): string {
  const normalized = value.replace(/\s+/g, ' ').trim()
  return normalized.length > 180 ? `${normalized.slice(0, 177)}…` : normalized
}

// An invalidation only affects its own panel and can be newer than a pending snapshot.
function activityReader<T extends { id: string }>(
  allowed: ComputedRef<boolean>, rows: Ref<T[]>, read: (signal: AbortSignal) => Promise<T[]>,
) {
  const loading = ref(allowed.value)
  const error = ref(false)
  let pending: AbortController | undefined
  let invalidated = false
  const changed = new Set<string>()
  function recordChange(id: string): void {
    if (pending) changed.add(id)
  }
  async function refresh(): Promise<void> {
    if (disposed || !allowed.value || pending) return
    const request = new AbortController()
    pending = request
    invalidated = false
    try {
      const result = await read(request.signal)
      if (request.signal.aborted || invalidated) return
      // Socket updates and deletions received during this read take precedence.
      rows.value = changed.size
        ? [...rows.value.filter(row => changed.has(row.id)), ...result.filter(row => !changed.has(row.id))]
        : result
      error.value = false
    } catch (reason) {
      if (request.signal.aborted || invalidated) return
      if (isCatalogueAccessDenied(reason)) rows.value = []
      error.value = true
      console.error('Failed to load dashboard activity:', reason)
    } finally {
      if (pending === request) {
        pending = undefined
        changed.clear()
        loading.value = false
        if (invalidated && !document.hidden) void refresh()
      }
    }
  }
  function invalidate(): void {
    if (!allowed.value) return
    invalidated = true
    if (!document.hidden) void refresh()
  }
  watch(allowed, enabled => {
    pending?.abort()
    pending = undefined
    changed.clear()
    rows.value = []
    loading.value = enabled
    error.value = false
    if (enabled && !document.hidden) void refresh()
  })
  onBeforeUnmount(() => pending?.abort())
  return { loading, error, refresh, invalidate, recordChange }
}
const { loading: workItemsLoading, error: workItemsError, refresh: refreshWork, invalidate: onWorkRefresh, recordChange: recordWork } =
  activityReader(canReadWorkItems, work_items, signal => workService.getActive(MAX_ITEMS, signal))
const { loading: callsLoading, error: callsError, refresh: refreshCalls, invalidate: onCallInvalidate, recordChange: recordCall } =
  activityReader(canReadCalls, calls, signal => llmCallService.getRunning(MAX_ITEMS, undefined, undefined, signal))

async function refreshActivity(): Promise<void> {
  if (disposed || document.hidden) return
  if (needsLabels) loadAgentLabels()
  else reconcileAvatars()
  await Promise.all([refreshWork(), refreshCalls()])
}

function upsertWork(work: Work): void {
  if (!canReadWorkItems.value) return
  recordWork(work.id)
  const index = work_items.value.findIndex(item => item.id === work.id)
  if (!isWorkStatusAction(work.status) || work.paused) {
    if (index >= 0) work_items.value.splice(index, 1)
    return
  }
  if (index >= 0) work_items.value[index] = work
  else work_items.value.unshift(work)
}

function upsertCall(call: LLMCall): void {
  if (!canReadCalls.value) return
  recordCall(call.id)
  const index = calls.value.findIndex(item => item.id === call.id)
  if (call.status !== 'running') {
    if (index >= 0) calls.value.splice(index, 1)
    return
  }
  if (index >= 0) calls.value[index] = { ...calls.value[index], ...call }
  else calls.value.unshift(call)
}

function eventData<T>(response: { data?: T } | T): T {
  return typeof response === 'object' && response !== null && 'data' in response && response.data !== undefined
    ? response.data
    : response as T
}

const onWorkCreate = (response: { data?: Work } | Work) => upsertWork(eventData<Work>(response))
const onWorkUpdate = (response: { data?: Work } | Work) => upsertWork(eventData<Work>(response))
const onWorkDelete = (response: { data?: { id: string } } | { id: string }) => {
  const { id } = eventData(response)
  recordWork(id)
  work_items.value = work_items.value.filter(work => work.id !== id)
}
const onCallCreate = (response: { data?: LLMCall } | LLMCall) => upsertCall(eventData(response))
const onCallUpdate = (response: { data?: LLMCall } | LLMCall) => upsertCall(eventData(response))
useLlmCallProgress(id => calls.value.find(call => call.id === id), upsertCall)
const onCallDelete = (response: { data?: { id: string } } | { id: string }) => {
  const { id } = eventData(response)
  recordCall(id)
  calls.value = calls.value.filter(call => call.id !== id)
}
let needsLabels = false
function loadAgentLabels(): void {
  needsLabels = displayedIds.value.size > 0
  if (!needsLabels || document.hidden) return
  needsLabels = false
  void choices.fetchAgents().catch(error => {
    if (disposed) return
    needsLabels = !isCatalogueAccessDenied(error)
    console.error('Could not load managed agent labels:', error)
  })
}
watch(displayedIds, loadAgentLabels)

const portraits = new Map<number, { version?: string | null; controller: AbortController }>()
function releaseAvatar(id: number): void {
  portraits.get(id)?.controller.abort()
  portraits.delete(id)
  const url = agentAvatarUrls[id]
  if (url) URL.revokeObjectURL(url)
  delete agentAvatarUrls[id]
}
function reconcileAvatars(): void {
  const visible = visibleAvatars.value
  for (const [id, request] of portraits) {
    if (!visible.has(id) || request.version !== visible.get(id)) releaseAvatar(id)
  }
  if (document.hidden || choices.loading) return
  for (const [id, version] of visible) {
    if (portraits.has(id)) continue
    const controller = new AbortController()
    portraits.set(id, { version, controller })
    void agentService.getAvatarBlobUrl(id, controller.signal, version).then(url => {
      if (controller.signal.aborted) {
        if (url) URL.revokeObjectURL(url)
      } else agentAvatarUrls[id] = url
    }).catch(error => {
      if (controller.signal.aborted) return
      if (!isCatalogueAccessDenied(error)) portraits.delete(id)
      console.error(`Failed to load avatar for agent ${id}:`, error)
    })
  }
}
watch(visibleAvatars, reconcileAvatars)
const unsubscribeAvatars = onSessionReadInvalidation('agent-avatar', key => {
  // Local mutations also refresh the catalogue, which supplies the replacement revision.
  for (const id of portraits.keys()) if (key === undefined || key === String(id)) releaseAvatar(id)
})
const unsubscribePeerAvatars = onPeerImageChange('agent-avatar', key => {
  if (visibleAvatars.value.has(Number(key))) reconcileAvatars()
})
onMounted(() => {
  void refreshActivity()
  websocket.createWebsocket()
  websocket.onEvent('work', 'create', onWorkCreate)
  websocket.onEvent('work', 'update', onWorkUpdate)
  websocket.onEvent('work', 'delete', onWorkDelete)
  websocket.onEvent('work', 'restore', onWorkRefresh)
  websocket.onEvent('work', 'cleanup', onWorkRefresh)
  websocket.onEvent('llm_call', 'create', onCallCreate)
  websocket.onEvent('llm_call', 'update', onCallUpdate)
  websocket.onEvent('llm_call', 'delete', onCallDelete)
  websocket.onEvent('llm_call', 'cleanup', onCallInvalidate)
  websocket.onEvent('llm_call', 'invalidate', onCallInvalidate)
  stopPolling = startVisiblePolling(refreshActivity, 15_000)
})

onBeforeUnmount(() => {
  disposed = true
  unsubscribeAvatars()
  unsubscribePeerAvatars()
  websocket.offEvent('work', 'create', onWorkCreate)
  websocket.offEvent('work', 'update', onWorkUpdate)
  websocket.offEvent('work', 'delete', onWorkDelete)
  websocket.offEvent('work', 'restore', onWorkRefresh)
  websocket.offEvent('work', 'cleanup', onWorkRefresh)
  websocket.offEvent('llm_call', 'create', onCallCreate)
  websocket.offEvent('llm_call', 'update', onCallUpdate)
  websocket.offEvent('llm_call', 'delete', onCallDelete)
  websocket.offEvent('llm_call', 'cleanup', onCallInvalidate)
  websocket.offEvent('llm_call', 'invalidate', onCallInvalidate)
  stopPolling?.()
  for (const id of portraits.keys()) releaseAvatar(id)
})
</script>

<style scoped>
.activity-card {
  display: flex;
  overflow: hidden;
  flex-direction: column;
  border: 1px solid rgba(35, 50, 84, 0.085);
  border-radius: 19px;
  background: rgba(255, 255, 255, 0.97);
  box-shadow: 0 10px 34px rgba(31, 45, 75, 0.065);
}

.activity-count-badge { min-width: 21px; justify-content: center; padding: 3px 6px; font-size: 0.62rem; }
.live-label { display: flex; gap: 5px; align-items: center; color: #22966d; font-size: 0.61rem; font-weight: 750; text-transform: uppercase; }

.activity-body { min-height: 74px; max-height: 280px; flex: 1; overflow-y: auto; padding: 0; }
.activity-loading { display: grid; gap: 1px; padding: 8px; }
.activity-loading .q-skeleton { border-radius: 10px; }
.activity-list { padding: 4px 0; }
.activity-item { min-height: 66px; padding: 8px 14px; }
.activity-item:hover { background: #f8faff; }
.activity-avatar-section { position: relative; min-width: 48px; padding-right: 10px; }
.activity-avatar { border: 2px solid #fff; background: #edf3ff; box-shadow: 0 2px 8px rgba(40, 57, 86, 0.14); }
.activity-avatar--llm { background: #f2edff; }
.activity-avatar-section > .live-pulse { position: absolute; right: 9px; bottom: 2px; border: 2px solid #fff; }
.activity-content { min-width: 0; }
.activity-primary-line { display: flex; min-width: 0; gap: 8px; align-items: baseline; }
.activity-primary-line strong { overflow: hidden; color: #2c3951; font-size: 0.75rem; font-weight: 760; text-overflow: ellipsis; white-space: nowrap; }
.activity-primary-line span { overflow: hidden; flex: 0 1 auto; color: #9aa3b3; font-size: 0.61rem; text-overflow: ellipsis; white-space: nowrap; }
.activity-excerpt { overflow: hidden; margin-top: 3px; color: #68758b !important; font-size: 0.68rem; text-overflow: ellipsis; white-space: nowrap; }
.activity-call-metrics { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
.activity-side { width: 76px; align-items: center; gap: 2px; padding-left: 10px; }
.activity-side span { max-width: 74px; overflow: hidden; color: #778299; font-size: 0.58rem; font-weight: 700; text-align: center; text-overflow: ellipsis; white-space: nowrap; }
.activity-side--llm span { color: #7657b8; }
.activity-empty { display: flex; min-height: 74px; flex-direction: column; gap: 5px; align-items: center; justify-content: center; padding: 12px 24px; color: #9aa4b5; font-size: 0.72rem; text-align: center; }
.activity-empty--error { color: #bf5a62; }

body.body--dark .activity-card { border-color: rgba(255, 255, 255, 0.09); background: rgba(29, 29, 29, 0.97); box-shadow: 0 10px 34px rgba(0, 0, 0, 0.35); }
body.body--dark .activity-item:hover { background: #232a3d; }
body.body--dark .activity-avatar { border-color: #1d1d1d; background: #253046; }
body.body--dark .activity-avatar--llm { background: #2c2540; }
body.body--dark .activity-avatar-section > .live-pulse { border-color: #1d1d1d; }
body.body--dark .activity-primary-line strong { color: #dbe2ee; }
body.body--dark .activity-excerpt { color: #97a2b8 !important; }
body.body--dark .activity-side--llm span { color: #a68ce8; }

.live-pulse { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: #27b37e; box-shadow: 0 0 0 0 rgba(39, 179, 126, 0.42); animation: activity-pulse 1.8s infinite; }
.activity-spin { animation: activity-spin 1.5s linear infinite; }

@keyframes activity-pulse {
  0% { box-shadow: 0 0 0 0 rgba(39, 179, 126, 0.42); }
  70% { box-shadow: 0 0 0 7px rgba(39, 179, 126, 0); }
  100% { box-shadow: 0 0 0 0 rgba(39, 179, 126, 0); }
}

@keyframes activity-spin { to { transform: rotate(360deg); } }

@media (max-width: 599px) {
  .activity-header-action { min-width: 34px; padding: 4px; }
  .activity-header-action :deep(.q-btn__content > span) { display: none; }
  .activity-side { width: 52px; }
  .activity-side span { display: none; }
}

@media (prefers-reduced-motion: reduce) {
  .live-pulse,
  .activity-spin { animation: none; }
}
</style>
