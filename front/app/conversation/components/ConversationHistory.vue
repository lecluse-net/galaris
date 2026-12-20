<template>
  <div>
    <q-banner v-if="error" rounded class="bg-solaire-red-light text-negative q-mb-md">
      <template #avatar><q-icon name="error" /></template>
      {{ error }}
    </q-banner>

    <div class="row q-col-gutter-md q-mb-lg">
      <div v-for="metric in metrics" :key="metric.key" class="col-6 col-md-3">
        <MetricCard :label="metric.label" :value="metric.value" :icon="metric.icon" :tone="metric.tone"
          :loading="loading && !messages.length" :interactive="metric.key !== 'running'" :active="isMetricActive(metric)"
          @activate="toggleMetric(metric)" />
      </div>
    </div>

    <q-card class="conversation-history-card">
      <HistoryToolbar v-model:search="search"
        :title="t('executionMonitoring.history', { count: pagination.rowsNumber })"
        :search-label="t('conversation.history.messageSearch')"
        @change="filtersChanged">
        <AgentSelect
          v-model="agentFilter"
          outlined
          dense
          emit-value
          map-options
          :label="t('conversation.history.agentFilter')"
          scope="catalogue"
          :all-label="t('conversation.history.allAgents')"
          class="history-toolbar-filter"
          @update:model-value="filtersChanged"
        />
        <TopicSelect v-if="canFilterTopics"
          v-model="topicFilter"
          :allow-create="false"
          :label="t('topic.filter')"
          dense
          outlined
          class="history-toolbar-filter history-toolbar-filter--wide"
          @update:model-value="filtersChanged"
        />
        <q-select
          v-model="statusFilter"
          outlined
          dense
          emit-value
          map-options
          :label="t('conversation.history.statusFilter')"
          :options="statusOptions"
          class="history-toolbar-filter"
          @update:model-value="statusFilterChanged"
        />
        <ExecutionDateFilters
          class="history-toolbar-dates"
          v-model:date-from="dateFrom"
          v-model:date-to="dateTo"
          @change="filtersChanged"
        />
      </HistoryToolbar>

      <q-separator />

      <q-table
        v-model:pagination="pagination"
        flat
        row-key="id"
        :rows="messages"
        :columns="columns"
        :loading="loading"
        :grid="$q.screen.lt.md"
        :rows-per-page-options="[10, 20, 50, 100, 500]"
        :no-data-label="t('conversation.history.noMessages')"
        class="conversation-table"
        @request="onRequest"
      >
        <template #body="props">
          <q-tr
            :props="props"
            class="conversation-message-row"
            tabindex="0"
            @click="openDetail(props.row)"
            @keydown.enter.prevent="openDetail(props.row)"
            @keydown.space.prevent="openDetail(props.row)"
          >
            <q-td key="created_at" :props="props">
              <div class="ellipsis">{{ formatDate(props.row.created_at) }}</div>
              <div class="text-caption text-grey-7 ellipsis">{{ senderName(props.row.payload) }}</div>
            </q-td>
            <q-td key="agent" :props="props">
              <div class="row items-center no-wrap">
                <AgentAvatar
                  :agent-id="props.row.agent_id"
                  :name="props.row.agent_name || ''"
                  size="36px"
                />
                <div class="q-ml-sm ellipsis text-weight-medium">{{ agentName(props.row) }}</div>
              </div>
            </q-td>
            <q-td key="conversation" :props="props">
              <div class="ellipsis">{{ props.row.channel_kind }}</div>
              <div class="text-caption text-grey-7 ellipsis">{{ props.row.room_id }}</div>
            </q-td>
            <q-td key="exchange" :props="props" class="conversation-detail-cell">
              <div v-if="props.row.topic_id" class="topic-line">
                <TopicBadge
                  :topic-id="props.row.topic_id"
                  :title="topicTitle(props.row.topic_id)"
                  :subject-kind="props.row.round_id ? 'conversation_round' : 'message'"
                  :subject-id="props.row.round_id || props.row.id"
                />
              </div>
              <div class="exchange-line ellipsis">{{ messageText(props.row.payload) }}</div>
              <div class="exchange-line exchange-line--response ellipsis">
                <WaitingResponseIndicator
                  v-if="isMessageAwaitingResponse(props.row)"
                  :label="t('conversation.history.waitingResponse')"
                  size="22px"
                />
                <template v-else>{{ responsePreview(props.row) }}</template>
              </div>
            </q-td>
            <q-td key="status" :props="props">
              <ResourceReferenceMenu v-if="props.row.round_id" :uri="`galaris://text/${props.row.round_id}`" target="tr" />
              <StatusBadge
                :tone="messageStatusTone(props.row)"
                :label="messageStatusLabel(props.row)"
              />
              <div
                v-if="props.row.aggregated_message_count > 1"
                class="text-caption text-primary ellipsis q-mt-xs"
              >
                {{ t('conversation.history.aggregatedShort', {
                  count: props.row.aggregated_message_count,
                }) }}
              </div>
            </q-td>
          </q-tr>
        </template>
        <template #item="props">
          <div class="q-table__grid-item col-12">
            <q-card
              flat
              bordered
              class="conversation-mobile-card"
              role="button"
              tabindex="0"
              @click="openDetail(props.row)"
              @keydown.enter.prevent="openDetail(props.row)"
              @keydown.space.prevent="openDetail(props.row)"
            >
              <q-card-section class="q-pa-md">
                <div class="row items-start no-wrap q-gutter-sm">
                  <AgentAvatar
                    :agent-id="props.row.agent_id"
                    :name="props.row.agent_name || ''"
                    size="40px"
                  />
                  <div class="col conversation-mobile-heading">
                    <div class="text-weight-medium ellipsis">{{ agentName(props.row) }}</div>
                    <div class="text-caption text-grey-7 ellipsis">
                      {{ formatDate(props.row.created_at) }} · {{ senderName(props.row.payload) }}
                    </div>
                  </div>
                  <StatusBadge
                    :tone="messageStatusTone(props.row)"
                    :label="messageStatusLabel(props.row)"
                  />
                </div>

                <ResourceReferenceMenu v-if="props.row.round_id" :uri="`galaris://text/${props.row.round_id}`" target=".conversation-mobile-card" />
                <div class="conversation-mobile-room q-mt-sm">
                  <q-icon name="forum" color="grey-7" size="16px" />
                  <span class="ellipsis">{{ props.row.channel_kind }} · {{ props.row.room_id }}</span>
                </div>

                <div v-if="props.row.topic_id" class="topic-line q-mt-sm">
                  <TopicBadge
                    :topic-id="props.row.topic_id"
                    :title="topicTitle(props.row.topic_id)"
                    :subject-kind="props.row.round_id ? 'conversation_round' : 'message'"
                    :subject-id="props.row.round_id || props.row.id"
                  />
                </div>

                <div class="conversation-mobile-exchange q-mt-sm">
                  <div class="conversation-mobile-exchange-label">
                    {{ t('conversation.history.detail.request') }}
                  </div>
                  <div class="conversation-mobile-exchange-text">
                    {{ messageText(props.row.payload) }}
                  </div>
                </div>
                <div class="conversation-mobile-exchange conversation-mobile-exchange--response">
                  <div class="conversation-mobile-exchange-label">
                    {{ t('conversation.history.detail.response') }}
                  </div>
                  <WaitingResponseIndicator
                    v-if="isMessageAwaitingResponse(props.row)"
                    :label="t('conversation.history.waitingResponse')"
                    size="22px"
                  />
                  <div v-else class="conversation-mobile-exchange-text">
                    {{ responsePreview(props.row) }}
                  </div>
                </div>

                <div
                  v-if="props.row.aggregated_message_count > 1"
                  class="text-caption text-primary q-mt-sm"
                >
                  {{ t('conversation.history.aggregatedShort', {
                    count: props.row.aggregated_message_count,
                  }) }}
                </div>
              </q-card-section>
            </q-card>
          </div>
        </template>
      </q-table>
    </q-card>

    <ConversationTurnDialog
      v-model="detailOpen"
      icon="forum"
      :title="detailTitle"
      :close-label="t('conversation.history.detail.close')"
    >
      <ConversationRoundDetail
        v-if="selectedMessage"
        :message="selectedMessage"
        :round="selectedRound"
        :calls="selectedCalls"
        :loading="detailLoading"
        :error="detailError"
        :calls-loading="callsLoading"
        :calls-error="callsError"
        @deleted="onRoundDeleted"
        @topic-updated="onRoundTopicUpdated"
        @delivery-resolved="onRoundTopicUpdated"
      />
    </ConversationTurnDialog>
  </div>
</template>

<script setup lang="ts">
import { HistoryToolbar, MetricCard, type SolaireColor } from '@/core/util'
import { createVisiblePoller, isCatalogueAccessDenied } from '@/core/util/facade'
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { QTableColumn, QTableProps } from 'quasar'
import { AgentAvatar, AgentSelect } from '@/app/agent'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import type { LLMCall } from '@/app/llm/types'
import { ConversationTurnDialog } from '@/core/util'
import { WaitingResponseIndicator } from '@/core/util'
import { ResourceReferenceMenu, ExecutionDateFilters, StatusBadge, type StatusBadgeTone } from '@/core/util'
import ConversationRoundDetail from './ConversationRoundDetail.vue'
import { conversationService } from '../services/conversationService'
import type {
  ConversationMessage,
  ConversationRoundDetail as ConversationRoundDetailData,
  ConversationStatus,
  ConversationStatusOverview,
} from '../types'
import { TopicBadge } from '@/app/topic'
import { useTopicRefs } from '@/app/topic/facade'
import { TopicSelect } from '@/app/topic'

type TableRequest = Parameters<NonNullable<QTableProps['onRequest']>>[0]
type ConversationMetricKey = 'idle' | 'ready' | 'running' | 'errors'
interface ConversationMetric {
  key: ConversationMetricKey
  status: ConversationStatus | null
  label: string
  value: number
  icon: string
  tone: SolaireColor
}

const { t, te, locale } = useI18n()
const privilegeStore = usePrivilegeStore()
const canFilterTopics = computed(() => privilegeStore.hasAnyPrivilege([privileges.TOPIC_ACCESS, privileges.TOPIC_EDIT]))
const messages = ref<ConversationMessage[]>([])
const loading = ref(false)
const error = ref('')
const search = ref('')
const agentFilter = ref<number | null>(null)
const statusFilter = ref<ConversationStatus | null>(null)
const topicFilter = ref<string | null>(null)
const errorsOnly = ref(false)
const dateFrom = ref<string | null>(null)
const dateTo = ref<string | null>(null)
const pagination = ref({ page: 1, rowsPerPage: 50, rowsNumber: 0 })
const summary = ref<ConversationStatusOverview>({ idle: 0, ready: 0, running: 0, errors: 0 })
const detailOpen = ref(false)
const selectedMessage = ref<ConversationMessage | null>(null)
const selectedRound = ref<ConversationRoundDetailData | null>(null)
const selectedCalls = ref<LLMCall[]>([])
const detailLoading = ref(false)
const detailError = ref('')
const callsLoading = ref(false)
const callsError = ref('')
let listRequest: AbortController | undefined
let detailRequest: AbortController | undefined
const { resolveTopicRefs, topicTitle } = useTopicRefs()

const columns = computed<QTableColumn<ConversationMessage>[]>(() => [
  { name: 'created_at', label: t('conversation.history.receivedAt'), field: 'created_at', align: 'left', classes: 'gt-xs', headerClasses: 'gt-xs', style: 'width: 165px', headerStyle: 'width: 165px' },
  { name: 'agent', label: t('conversation.history.agent'), field: 'agent_name', align: 'left', style: 'width: 205px', headerStyle: 'width: 205px' },
  { name: 'conversation', label: t('conversation.history.room'), field: 'room_id', align: 'left', classes: 'gt-sm', headerClasses: 'gt-sm', style: 'width: 190px', headerStyle: 'width: 190px' },
  { name: 'exchange', label: t('conversation.history.exchange'), field: row => messageText(row.payload), align: 'left' },
  { name: 'status', label: t('conversation.history.status'), field: 'round_status', align: 'left', style: 'width: 130px', headerStyle: 'width: 130px' },
])

const statusOptions = computed(() => [
  { label: t('conversation.history.allStatuses'), value: null },
  ...(['IDLE', 'READY', 'RUNNING', 'WAITING_APPROVAL', 'PAUSED'] as ConversationStatus[]).map(status => ({
    label: t(`conversation.history.statuses.${status}`),
    value: status,
  })),
])
const metrics = computed<ConversationMetric[]>(() => [
  { key: 'idle', status: 'IDLE', label: t('conversation.history.metrics.idle'), value: summary.value.idle, icon: 'check_circle', tone: 'green' },
  { key: 'ready', status: 'READY', label: t('conversation.history.metrics.ready'), value: summary.value.ready, icon: 'schedule', tone: 'orange' },
  { key: 'running', status: 'RUNNING', label: t('conversation.history.metrics.running'), value: summary.value.running, icon: 'motion_photos_on', tone: 'blue' },
  { key: 'errors', status: null, label: t('conversation.history.metrics.errors'), value: summary.value.errors, icon: 'error', tone: 'red' },
])
const detailTitle = computed(() => t('conversation.history.detail.turn'))

function activeRound(status?: string | null): boolean {
  return ['FROZEN', 'CLAIMED', 'RUNNING'].includes(status || '')
}

// Chat hints only cover subscribed rooms. Recheck the cross-channel history
// within 15 s at rest and keep 3 s updates during activity or admission.
const poller = createVisiblePoller(readHistory, () => {
  const active = summary.value.ready || summary.value.running
    || messages.value.some(item => !item.round_status || activeRound(item.round_status))
    || (detailOpen.value && activeRound(selectedRound.value?.status))
  return active ? 3_000 : 15_000
})
onMounted(() => { void refresh() })
onBeforeUnmount(() => {
  poller.stop()
  listRequest?.abort()
  detailRequest?.abort()
})
watch(detailOpen, open => { if (!open) detailRequest?.abort() })

function refresh(): Promise<void> {
  listRequest?.abort()
  loading.value = true
  error.value = ''
  return poller.refresh()
}

async function readHistory(): Promise<void> {
  const request = listRequest = new AbortController()
  try {
    const page = await conversationService.listMessages({
      page: pagination.value.page,
      pageSize: pagination.value.rowsPerPage,
      agentId: agentFilter.value,
      status: statusFilter.value,
      topicId: topicFilter.value,
      search: search.value,
      errorsOnly: errorsOnly.value,
      dateFrom: dateFrom.value,
      dateTo: dateTo.value,
    }, request.signal)
    if (request.signal.aborted) return
    error.value = ''
    messages.value = page.items
    void resolveTopicRefs(page.items.map(item => item.topic_id))
    summary.value = page.summary
    pagination.value = { page: page.page, rowsPerPage: page.page_size, rowsNumber: page.total }
    if (!detailOpen.value || !selectedMessage.value) return
    const previous = selectedMessage.value
    const next = page.items.find(item => item.id === previous.id)
    if (next && next.round_id !== previous.round_id) {
      openDetail(next)
      return
    }
    if (next) selectedMessage.value = next
    // The final list response can precede the last detail and usage response.
    // Reconcile that transition once even when the new row is already terminal.
    if (next && next.round_status !== previous.round_status) {
      refreshDetail(false)
    } else if (!detailRequest && (activeRound(next?.round_status) || activeRound(selectedRound.value?.status))) {
      refreshDetail(false)
    }
  } catch (reason) {
    if (request.signal.aborted) return
    const denied = isCatalogueAccessDenied(reason)
    if (denied) {
      detailOpen.value = false
      selectedMessage.value = null
      selectedRound.value = null
      selectedCalls.value = []
      messages.value = []
      summary.value = { idle: 0, ready: 0, running: 0, errors: 0 }
      pagination.value.rowsNumber = 0
    }
    if (loading.value || denied) {
      error.value = reason instanceof Error ? reason.message : t('conversation.history.loadError')
    }
  } finally {
    listRequest = undefined
    if (!request.signal.aborted) loading.value = false
  }
}

function filtersChanged(): void {
  pagination.value.page = 1
  void refresh()
}

function statusFilterChanged(): void {
  errorsOnly.value = false
  filtersChanged()
}

function isMetricActive(metric: ConversationMetric): boolean {
  if (metric.key === 'running') return false
  return metric.key === 'errors'
    ? errorsOnly.value
    : !errorsOnly.value && statusFilter.value === metric.status
}

function toggleMetric(metric: ConversationMetric): void {
  if (metric.key === 'errors') {
    errorsOnly.value = !errorsOnly.value
    statusFilter.value = null
  } else {
    errorsOnly.value = false
    statusFilter.value = statusFilter.value === metric.status ? null : metric.status
  }
  filtersChanged()
}

function onRequest(request: TableRequest): void {
  pagination.value = { ...request.pagination, rowsNumber: request.pagination.rowsNumber ?? pagination.value.rowsNumber }
  void refresh()
}

function openDetail(message: ConversationMessage): void {
  detailRequest?.abort()
  selectedMessage.value = message
  selectedRound.value = null
  selectedCalls.value = []
  detailError.value = ''
  callsError.value = ''
  detailOpen.value = true
  if (!message.round_id) {
    detailLoading.value = false
    callsLoading.value = false
    return
  }
  refreshDetail(true)
}

function refreshDetail(showLoading: boolean): void {
  const roundId = selectedMessage.value?.round_id
  if (!roundId) return
  detailRequest?.abort()
  const request = detailRequest = new AbortController()
  void Promise.all([
    refreshSelectedRound(roundId, showLoading, request.signal),
    refreshSelectedCalls(roundId, showLoading, request.signal),
  ]).finally(() => {
    if (detailRequest === request) detailRequest = undefined
  })
}

async function refreshSelectedRound(roundId: string, showLoading: boolean, signal: AbortSignal): Promise<void> {
  if (showLoading) detailLoading.value = true
  try {
    const round = await conversationService.getRound(roundId, signal)
    if (!signal.aborted) {
      const wasActive = activeRound(selectedRound.value?.status)
      selectedRound.value = round
      detailError.value = ''
      if (wasActive !== activeRound(round.status)) poller.schedule()
    }
  } catch (reason) {
    if (signal.aborted) return
    const denied = isCatalogueAccessDenied(reason)
    if (denied) selectedRound.value = null
    if (showLoading || denied) {
      detailError.value = reason instanceof Error
        ? reason.message
        : t('conversation.history.detail.loadError')
    }
  } finally {
    if (!signal.aborted) detailLoading.value = false
  }
}

async function refreshSelectedCalls(roundId: string, showLoading: boolean, signal: AbortSignal): Promise<void> {
  if (showLoading) callsLoading.value = true
  try {
    const calls = await conversationService.llmCalls(roundId, signal)
    if (!signal.aborted) {
      selectedCalls.value = calls
      callsError.value = ''
    }
  } catch (reason) {
    if (signal.aborted) return
    const denied = isCatalogueAccessDenied(reason)
    if (denied) selectedCalls.value = []
    if (showLoading || denied) {
      callsError.value = reason instanceof Error
        ? reason.message
        : t('conversation.history.detail.llmLoadError')
    }
  } finally {
    if (!signal.aborted) callsLoading.value = false
  }
}

async function onRoundDeleted(): Promise<void> {
  detailOpen.value = false
  selectedMessage.value = null
  selectedRound.value = null
  selectedCalls.value = []
  await refresh()
}

function onRoundTopicUpdated(round: ConversationRoundDetailData): void {
  if (selectedMessage.value?.round_id !== round.id) return
  if (detailRequest && detailOpen.value) refreshDetail(false)
  if (listRequest) void refresh()
  selectedRound.value = round
  messages.value = messages.value.map(message => (
    message.round_id === round.id ? { ...message, topic_id: round.topic_id } : message
  ))
  selectedMessage.value = { ...selectedMessage.value, topic_id: round.topic_id }
  void resolveTopicRefs([round.topic_id])
}

function agentName(message: ConversationMessage): string {
  return message.agent_name?.trim()
    || t('conversation.history.unknownAgent', { id: message.agent_id })
}

function senderName(payload: Record<string, unknown>): string {
  const sender = payload.sender
  if (!sender || typeof sender !== 'object') return t('conversation.history.detail.user')
  const data = sender as Record<string, unknown>
  const name = String(data.display_name || data.id || '').trim()
  return name || t('conversation.history.detail.user')
}

function messageText(payload: Record<string, unknown>): string {
  const text = String(payload.text || '').trim()
  return text || t('conversation.history.detail.nonTextMessage')
}

function responsePreview(message: ConversationMessage): string {
  return message.response_text?.trim()
    || message.response_error?.trim()
    || (message.round_id
      ? t('conversation.history.detail.noResponse')
      : t('conversation.history.responsePending'))
}

function isMessageAwaitingResponse(message: ConversationMessage): boolean {
  return activeRound(message.round_status)
    && !message.response_text?.trim()
    && !message.response_error?.trim()
}

function messageStatusLabel(message: ConversationMessage): string {
  if (!message.round_status) return t('conversation.history.detail.pending')
  const key = `conversation.history.detail.roundStatuses.${message.round_status}`
  return te(key) ? t(key) : message.round_status
}

function messageStatusTone(message: ConversationMessage): StatusBadgeTone {
  if (!message.round_status) return 'warning'
  if (['SUCCEEDED', 'COMPLETED'].includes(message.round_status)) return 'success'
  if (['RUNNING', 'CLAIMED'].includes(message.round_status)) return 'active'
  if (message.round_status === 'FROZEN' || message.round_status === 'WAITING_APPROVAL') return 'warning'
  if (['SUPERSEDED', 'CANCELLED', 'PAUSED'].includes(message.round_status)) return 'neutral'
  if (message.round_status === 'INTERRUPTED') return 'warning'
  return 'error'
}

function formatDate(value: string): string {
  return new Intl.DateTimeFormat(locale.value, {
    dateStyle: 'short',
    timeStyle: 'short',
  }).format(new Date(value))
}
</script>

<style scoped>
.conversation-mobile-heading {
  min-width: 0;
}

.conversation-history-card {
  width: 100%;
  overflow: hidden;
}

.conversation-table :deep(.q-table__middle) {
  overflow-x: hidden;
}

.conversation-table :deep(.q-table__grid-content) {
  width: 100%;
  margin: 0;
}

.conversation-table :deep(.q-table__grid-item) {
  min-width: 0;
  max-width: 100%;
  padding: 8px 12px;
}

.conversation-table :deep(table) {
  width: 100%;
  table-layout: fixed;
}

.conversation-table :deep(th),
.conversation-table :deep(td) {
  min-width: 0;
  overflow: hidden;
}

.conversation-table :deep(.conversation-message-row) {
  cursor: pointer;
}

.conversation-table :deep(.conversation-message-row > td) {
  vertical-align: middle;
  padding-block: 12px;
}

.conversation-table :deep(.conversation-message-row > .conversation-detail-cell) {
  padding-block: 3px;
}

.conversation-table :deep(.conversation-message-row:hover),
.conversation-table :deep(.conversation-message-row:focus-visible) {
  background: rgb(25 118 210 / 6%);
  outline: none;
}

.conversation-mobile-card {
  min-width: 0;
  cursor: pointer;
  transition: border-color 160ms ease, box-shadow 160ms ease;
}

.conversation-mobile-card:hover,
.conversation-mobile-card:focus-visible {
  border-color: var(--q-primary);
  box-shadow: 0 3px 12px rgb(25 118 210 / 14%);
  outline: none;
}

.conversation-mobile-room {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
  color: #616161;
  font-size: 0.75rem;
}

.conversation-mobile-exchange {
  min-width: 0;
  padding: 8px 10px;
  border-radius: 6px;
  background: #f5f7fa;
}

.conversation-mobile-exchange--response {
  margin-top: 6px;
  background: #edf7ee;
}

.conversation-mobile-exchange-label {
  margin-bottom: 2px;
  color: #757575;
  font-size: 0.6875rem;
  font-weight: 600;
  letter-spacing: 0.03em;
  text-transform: uppercase;
}

.conversation-mobile-exchange-text {
  display: -webkit-box;
  overflow: hidden;
  overflow-wrap: anywhere;
  line-height: 1.35;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 3;
}

body.body--dark .conversation-mobile-room {
  color: #bdbdbd;
}

body.body--dark .conversation-mobile-exchange {
  background: #252a31;
}

body.body--dark .conversation-mobile-exchange--response {
  background: #203126;
}

.topic-line {
  display: flex;
  min-width: 0;
  margin-bottom: 2px;
}

.exchange-line {
  min-width: 0;
  line-height: 1.3;
}

.exchange-line--response {
  color: #616161;
}

body.body--dark .exchange-line--response {
  color: #bdbdbd;
}

@media (max-width: 599px) {
  .conversation-table :deep(.q-table__grid-item) {
    padding-right: 8px;
    padding-left: 8px;
  }
}
</style>
