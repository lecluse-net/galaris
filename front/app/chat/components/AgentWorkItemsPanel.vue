<template>
  <section class="agent-work_items-panel" :class="{ 'agent-work_items-panel--embedded': embedded }">
    <q-toolbar v-if="!embedded" class="agent-work_items-toolbar">
      <q-btn v-if="showBack" flat round dense icon="arrow_back" :aria-label="t('chat.backToConversation')" @click="$emit('back')" />
      <q-icon name="psychology" color="primary" size="21px" class="q-mr-sm" />
      <q-toolbar-title class="agent-work_items-title">
        <div>{{ t('chat.work_items') }}</div>
        <div v-if="canRead" class="agent-work_items-count">{{ t('chat.workCount', { count: total }) }}</div>
      </q-toolbar-title>
      <q-badge rounded :color="connected ? 'positive' : 'grey-6'" class="agent-work_items-live">
        <q-icon name="fiber_manual_record" size="8px" class="q-mr-xs" />
        {{ t(connected ? 'chat.workItemsLive' : 'chat.workItemsReconnecting') }}
      </q-badge>
      <q-btn v-if="canRead" flat round dense icon="refresh" :loading="loading" :aria-label="t('chat.refreshWorkItems')" @click="load(true)" />
    </q-toolbar>
    <q-separator v-if="!embedded" />

    <PanelState v-if="!canRead" class="agent-work_items-state" state="forbidden" :message="t('chat.workItemsUnavailable')" />
    <PanelState v-else-if="error && !work_items.length" class="agent-work_items-state" state="error" :message="error"
      :retry-label="t('chat.retryWorkItems')" @retry="load(true)" />
    <div v-else class="agent-work_items-scroll-zone">
      <q-scroll-area ref="workScrollArea" class="agent-work_items-scroll" @scroll="onWorkScroll">
        <PanelState v-if="loading && !work_items.length && !hasCompletedInitialWorkLoad" class="agent-work_items-state" state="loading" />
        <PanelState v-else-if="!work_items.length" class="agent-work_items-state" state="empty" icon="psychology" :message="t('chat.noAgentWorkItems')" />
        <q-list v-else class="agent-work-list">
          <div v-if="loadingOlder" class="agent-work_items-load-older"><q-spinner color="primary" size="20px" /></div>
          <q-item
            v-for="row in flatWorkItems"
            :key="row.work.id"
            clickable
            class="agent-work-row"
            :class="{
              'agent-work-row--collapsed': !isWorkExpanded(row.work),
              'agent-work-row--error': getWorkDisplayStatus(row.work) === 'ERROR',
            }"
            :style="rowStyle(row.depth)"
            :aria-label="t('chat.openWork', { label: workDisplayLabel(row.work) })"
            @click="openWork(row.work.id)"
          >
            <q-item-section class="agent-work-main">
              <div class="agent-work-header" :class="{ 'agent-work-header--collapsed': !isWorkExpanded(row.work) }">
              <div class="agent-work-avatar" :class="{ 'agent-work-avatar--collapsed': !isWorkExpanded(row.work) }">
                <InternalAgentAvatar
                  v-if="isWorkExpanded(row.work) && row.work.agent_id != null"
                  :agent-id="row.work.agent_id"
                  :name="workAgentName(row.work)"
                  size="42px"
                />
                <q-avatar v-else-if="isWorkExpanded(row.work)" size="42px" color="grey-3" text-color="grey-7" icon="person_off" />
                <span
                  class="agent-work-status-dot"
                  role="img"
                  :aria-label="t(pauseBadge(row.work)?.labelKey ?? `work.status.${getWorkDisplayStatus(row.work)}`)"
                >
                  <q-spinner v-if="shouldAnimateWorkStatus({ ...row.work, operationalState: activitySnapshots[row.work.id]?.operational.operational_state })" :color="getWorkOperationalColor(row.work)" size="14px" />
                  <q-icon v-else :name="getWorkOperationalIcon(row.work)" :color="getWorkOperationalColor(row.work)" size="15px" />
                </span>
              </div>
              <div class="agent-work-heading">
                <div class="agent-work-title-row">
                  <ActionContextMenu target=".agent-work-row" :actions="workContextActions(row.work)" />
                  <button
                    type="button"
                    class="agent-work-expansion-toggle"
                    :aria-expanded="isWorkExpanded(row.work)"
                    :aria-label="t(isWorkExpanded(row.work) ? 'chat.collapseWork' : 'chat.expandWork')"
                    @click.stop="toggleWork(row.work)"
                  >
                    <q-icon :name="isWorkExpanded(row.work) ? 'expand_less' : 'expand_more'" size="18px" />
                    <span class="agent-work-label">{{ workDisplayLabel(row.work) }}</span>
                  </button>
                  <div v-if="canEdit && isWorkExpanded(row.work)" class="agent-work-actions" @click.stop>
                    <q-btn
                      v-if="canPauseWork(row.work)"
                      flat
                      round
                      dense
                      size="sm"
                      color="solaire-orange"
                      icon="pause"
                      class="agent-work-action"
                      :loading="workAction(row.work.id) === 'pause'"
                      :disable="workAction(row.work.id) !== null"
                      :aria-label="t('work.detail.pauseTooltip')"
                      @click.stop="pauseWork(row.work)"
                    >
                      <q-tooltip>{{ t('work.detail.pauseTooltip') }}</q-tooltip>
                    </q-btn>
                    <q-btn
                      v-if="canResumeWork(row.work)"
                      flat
                      round
                      dense
                      size="sm"
                      color="positive"
                      icon="play_arrow"
                      class="agent-work-action"
                      :loading="workAction(row.work.id) === 'resume'"
                      :disable="workAction(row.work.id) !== null"
                      :aria-label="t('work.detail.resumeTooltip')"
                      @click.stop="resumeWork(row.work)"
                    >
                      <q-tooltip>{{ t('work.detail.resumeTooltip') }}</q-tooltip>
                    </q-btn>
                    <q-btn
                      v-if="canForceTerminateWork(row.work)"
                      flat
                      round
                      dense
                      size="sm"
                      color="negative"
                      icon="cancel"
                      class="agent-work-action"
                      :loading="workAction(row.work.id) === 'force-terminate'"
                      :disable="workAction(row.work.id) !== null"
                      :aria-label="t('work.detail.forceTerminateTooltip')"
                      @click.stop="confirmWorkForceTerminate(row.work)"
                    >
                      <q-tooltip>{{ t('work.detail.forceTerminateTooltip') }}</q-tooltip>
                    </q-btn>
                    <q-btn
                      v-if="!canForceTerminateWork(row.work)"
                      flat
                      round
                      dense
                      size="sm"
                      color="negative"
                      icon="delete"
                      class="agent-work-action"
                      :loading="workAction(row.work.id) === 'delete'"
                      :disable="workAction(row.work.id) !== null"
                      :aria-label="t('work.detail.deleteServicetip')"
                      @click.stop="confirmWorkDelete(row.work)"
                    >
                      <q-tooltip>{{ t('work.detail.deleteServicetip') }}</q-tooltip>
                    </q-btn>
                  </div>
                  <q-icon
                    v-if="isWorkExpanded(row.work) && pauseBadge(row.work)"
                    :name="pauseBadge(row.work)!.icon"
                    :color="pauseBadge(row.work)!.waiting ? 'solaire-blue' : 'solaire-orange'"
                    size="17px"
                    class="agent-work-pause-icon"
                  ><q-tooltip>{{ t(pauseBadge(row.work)!.labelKey) }}</q-tooltip></q-icon>
                  <q-btn outline

                    dense
                    no-caps
                    color="primary"
                    icon="info_outline"
                    :label="t('chat.details')"
                    class="agent-work-details"
                    @click.stop="openWork(row.work.id)"
                  />
                </div>
                <WorkActivitySummary
                  v-if="isWorkExpanded(row.work)"
                  :activity="activitySnapshots[row.work.id]"
                  :outcome="row.work.outcome"
                  :unavailable="activityUnavailable"
                  compact-waits
                  hide-delegated-waits
                />
                <CompactWorkOperations
                  v-if="isWorkExpanded(row.work)"
                  display="summary"
                  :execution-result="resultFor(row.work) ?? undefined"
                  :status="row.work.status"
                  :paused="row.work.paused"
                  :operational-state="activitySnapshots[row.work.id]?.operational.operational_state"
                  class="agent-work-previous-operations"
                />
                </div>
              </div>
              <CompactWorkOperations
                v-if="isWorkExpanded(row.work)"
                display="operations"
                :execution-result="resultFor(row.work) ?? undefined"
                :status="row.work.status"
                :paused="row.work.paused"
                :operational-state="activitySnapshots[row.work.id]?.operational.operational_state"
                class="agent-work-operations"
              />
              <div v-if="isWorkExpanded(row.work)" class="agent-work-meta">
                <time :datetime="row.work.created_at">{{ formatTimestamp(row.work) }}</time>
                <TopicBadge
                  v-if="row.work.topic_id"
                  :topic-id="row.work.topic_id"
                  :title="topicTitle(row.work.topic_id)"
                  subject-kind="work"
                  :subject-id="row.work.id"
                  class="agent-work-topic"
                />
              </div>
            </q-item-section>
          </q-item>
        </q-list>
        <div v-if="error && work_items.length" class="agent-work_items-inline-error text-negative"><q-icon name="warning" size="14px" /> {{ error }}</div>
      </q-scroll-area>
      <transition name="scroll-to-bottom">
        <q-btn
          v-if="showScrollToBottom"
          class="scroll-to-bottom-button"
          flat
          round
          dense
          icon="keyboard_arrow_down"
          :aria-label="t('chat.scrollToBottom')"
          @click="scrollWorkItemsToBottom"
        ><q-tooltip>{{ t('chat.scrollToBottom') }}</q-tooltip></q-btn>
      </transition>
    </div>

    <q-dialog v-model="detailDialogOpen" transition-show="slide-up" transition-hide="slide-down">
      <q-card class="work-detail-dialog galaris-detail-dialog galaris-dialog-card">
        <q-card-section class="galaris-dialog-title row items-center justify-between">
          <div class="text-h6">{{ t('work.detailTitle') }}</div>
          <q-btn v-close-popup icon="close" flat round dense :aria-label="t('common.close')" />
        </q-card-section>
        <q-card-section class="work-detail-content galaris-dialog-body">
          <WorkDetail
            :work-id="selectedWorkId"
            @refresh="refreshWorkDetail"
            @delete="confirmWorkDelete"
            @work-change="selectedWorkId = $event"
          />
        </q-card-section>
      </q-card>
    </q-dialog>
  </section>
</template>

<script setup lang="ts">
import { ActionContextMenu, PanelState, useResourceCopy, type ContextAction } from '@/core/util'
import { showConfirmationDialog } from '@/core/util'
import { computed, nextTick, onBeforeUnmount, ref, useTemplateRef, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { websocket } from '@/core/websocket'
import {
  canRetryWork,
  getWorkDisplayStatus,
  getWorkOperationalColor,
  getWorkOperationalIcon,
  isManuallyPaused,
  pauseBadge,
  shouldAnimateWorkStatus,
  WorkDetail,
  WorkActivitySummary,
  useWorkActivity,
  useWorkStore,
  workModelError,
  type Work,
} from '@/app/work'
import { TopicBadge, useTopicRefs } from '@/app/topic'
import { chatService } from '../services/chatService'
import type { ConversationWork } from '../types'
import CompactWorkOperations from './CompactWorkOperations.vue'
import InternalAgentAvatar from './InternalAgentAvatar.vue'

const props = withDefaults(defineProps<{ roomId: string; fromMessageId?: string | null; waitingForMessages?: boolean; conversationAgentId?: number | null; viewerAgentId?: number | null; canRead?: boolean; showBack?: boolean; embedded?: boolean }>(), {
  fromMessageId: null,
  conversationAgentId: null,
  viewerAgentId: null,
  canRead: false,
  showBack: false,
  embedded: false,
})
const emit = defineEmits<{ back: []; 'has-items': [value: boolean] }>()

const $q = useQuasar()
const { t, locale } = useI18n()
const { action: copyReferenceAction } = useResourceCopy()
const workStore = useWorkStore()
const privilegeStore = usePrivilegeStore()
const work_items = ref<ConversationWork[]>([])
const { snapshots: activitySnapshots, unavailable: activityUnavailable, resultFor } = useWorkActivity(() => work_items.value)
const agentNames = ref<Map<number, string>>(new Map())
const total = ref(0)
const loading = ref(false)
const loadingOlder = ref(false)
const hasCompletedInitialWorkLoad = ref(false)
const page = ref(1)
const error = ref('')
const selectedWorkId = ref<string | null>(null)
const detailDialogOpen = ref(false)
const pendingWorkActions = ref<Record<string, WorkAction | undefined>>({})
const workExpansionOverrides = ref<Record<string, boolean | undefined>>({})
const showScrollToBottom = ref(false)
const connected = websocket.isConnected
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.WORK_EDIT))
const { resolveTopicRefs, topicTitle } = useTopicRefs()
let requestSequence = 0
let refreshTimer: ReturnType<typeof setTimeout> | null = null
let refreshPending = false
let scrollFrame: number | null = null
let scrollVisibilityFrame: number | null = null
let workScrollResizeObserver: ResizeObserver | null = null
let pendingBottomScroll = false
let subscribed = false
const createdWorkIdsAwaitingRefresh = new Set<string>()
const WORK_PAGE_SIZE = 10
const WORK_BOTTOM_THRESHOLD = 24

type WorkSnapshotEvent = { data?: Work }
type WorkDeleteEvent = { data?: { id?: string } }
type FlatWork = { work: ConversationWork; depth: number }
type WorkAction = 'run' | 'retry' | 'pause' | 'resume' | 'force-terminate' | 'delete'
type WorkScrollArea = {
  $el: HTMLElement
  setScrollPosition: (axis: 'vertical', offset: number, duration?: number) => void
  getScrollTarget: () => HTMLElement
}
type WorkScrollInfo = { verticalPosition: number; verticalSize: number; verticalContainerSize: number }

const workScrollArea = useTemplateRef<WorkScrollArea>('workScrollArea')
const hasOlderWorkItems = computed(() => work_items.value.length < total.value)

function displayedAt(work: Work): number {
  const messageSeconds = Number(work.data?.time)
  if (Number.isFinite(messageSeconds) && messageSeconds > 0) return messageSeconds * 1_000
  const timestamp = Date.parse(work.created_at ?? work.updated_at ?? '')
  return Number.isFinite(timestamp) ? timestamp : 0
}

function sortOldest(left: ConversationWork, right: ConversationWork): number {
  return displayedAt(left) - displayedAt(right) || left.id.localeCompare(right.id)
}

const flatWorkItems = computed<FlatWork[]>(() => {
  const byId = new Map(work_items.value.map(work => [work.id, work]))
  const children = new Map<string, ConversationWork[]>()
  const roots: ConversationWork[] = []
  for (const work of work_items.value) {
    const parentId = work.tree_parent_id
    if (!parentId || !byId.has(parentId) || parentId === work.id) {
      roots.push(work)
      continue
    }
    const siblings = children.get(parentId) ?? []
    siblings.push(work)
    children.set(parentId, siblings)
  }
  roots.sort(sortOldest)
  for (const siblings of children.values()) siblings.sort(sortOldest)

  const rows: FlatWork[] = []
  const visited = new Set<string>()
  function visit(work: ConversationWork, depth: number): void {
    if (visited.has(work.id)) return
    visited.add(work.id)
    rows.push({ work, depth })
    for (const child of children.get(work.id) ?? []) visit(child, depth + 1)
  }
  for (const root of roots) visit(root, 0)
  for (const work of [...work_items.value].sort(sortOldest)) visit(work, 0)
  return rows
})

function rowStyle(depth: number): Record<string, string> {
  return { paddingLeft: `${7 + Math.min(depth, 5) * 20}px` }
}

function isWorkInProgress(work: Work): boolean {
  return !['SUCCESS', 'ERROR'].includes(work.status)
}

function isWorkExpanded(work: Work): boolean {
  return workExpansionOverrides.value[work.id] ?? isWorkInProgress(work)
}

function toggleWork(work: Work): void {
  workExpansionOverrides.value[work.id] = !isWorkExpanded(work)
  updateScrollButtonVisibility()
}

function workAgentName(work: ConversationWork): string {
  if (work.agent_id == null) return t('work.list.noAgent')
  return agentNames.value.get(work.agent_id) ?? t('work.list.agentId', { id: work.agent_id })
}

function workDisplayLabel(work: ConversationWork): string {
  if (
    props.conversationAgentId == null
    || work.agent_id == null
    || work.agent_id === props.conversationAgentId
  ) return work.label
  return t('chat.delegatedWorkLabel', { agent: workAgentName(work), title: work.label })
}

watch([
  () => props.canRead && work_items.value.some(work => work.agent_id != null),
  () => props.viewerAgentId,
  () => privilegeStore.privileges,
], async ([assigned], _, onCleanup) => {
  agentNames.value.clear()
  if (!assigned) return
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  try {
    const catalog = await chatService.recipients('', null, controller.signal)
    if (controller.signal.aborted) return
    agentNames.value = new Map(catalog.agents.map(agent => [agent.agent_id, agent.display_name]))
  } catch {
    // The work item list remains usable with the translated agent ID as a fallback.
  }
})

function formatTimestamp(work: Work): string {
  const timestamp = displayedAt(work)
  if (!timestamp) return ''
  const value = new Date(timestamp)
  const today = new Date()
  const sameDay = value.toDateString() === today.toDateString()
  return new Intl.DateTimeFormat(locale.value, sameDay
    ? { hour: '2-digit', minute: '2-digit' }
    : { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' }
  ).format(value)
}

function workAction(workId: string): WorkAction | null {
  return pendingWorkActions.value[workId] ?? null
}

function executionExpected(work: Work): boolean {
  if (work.execution_expected === false) return false
  return work.coordination_type !== 'await_reply'
    && work.is_coordination !== true
    && !work.data?.awaiting_reply
}

function canPauseWork(work: Work): boolean {
  return executionExpected(work)
    && !isManuallyPaused(work)
    && !['SUCCESS', 'ERROR'].includes(work.status)
}

function canResumeWork(work: Work): boolean {
  return executionExpected(work)
    && isManuallyPaused(work)
    && !['SUCCESS', 'ERROR'].includes(work.status)
}

function canRunWork(work: Work): boolean {
  return canPauseWork(work) && (work.status === 'CREATE' || work.paused)
}

function canForceTerminateWork(work: Work): boolean {
  return !['SUCCESS', 'ERROR'].includes(work.status)
}

function applyLocalWorkSnapshot(snapshot: Work): void {
  work_items.value = work_items.value.map(work => work.id === snapshot.id
    ? { ...work, ...snapshot, tree_parent_id: work.tree_parent_id, directly_linked: work.directly_linked }
    : work)
}

async function startWork(work: Work, action: 'run' | 'retry'): Promise<void> {
  if (!canEdit.value || workAction(work.id)) return
  if (action === 'run' ? !canRunWork(work) : !canRetryWork(work)) return
  pendingWorkActions.value[work.id] = action
  try {
    const updated = action === 'run'
      ? await workStore.runWork(work.id)
      : await workStore.retryWork(work.id, work.revision)
    if (updated.id === work.id) applyLocalWorkSnapshot(updated)
    else openWork(updated.id)
    $q.notify({
      message: t(`work.notify.${action}Success`),
      color: 'positive',
      icon: action === 'run' ? 'play_circle' : 'replay',
      timeout: 3000,
      position: 'top',
    })
    scheduleRefresh()
  } catch (caught) {
    $q.notify({
      message: workModelError(caught) || apiErrorDetail(caught) || t(`work.notify.${action}Error`),
      color: 'negative',
      icon: 'error',
      timeout: 5000,
      position: 'top',
    })
  } finally {
    delete pendingWorkActions.value[work.id]
  }
}

async function pauseWork(work: Work): Promise<void> {
  if (!canEdit.value || !canPauseWork(work) || workAction(work.id)) return
  pendingWorkActions.value[work.id] = 'pause'
  try {
    const updated = await workStore.pauseWork(work.id)
    applyLocalWorkSnapshot(updated)
    $q.notify({
      message: t('work.notify.pauseSuccess'),
      color: 'positive',
      icon: 'pause_circle',
      timeout: 3000,
      position: 'top',
    })
    scheduleRefresh()
  } catch (caught) {
    $q.notify({
      message: apiErrorDetail(caught) || t('work.notify.pauseError'),
      color: 'negative',
      icon: 'error',
      timeout: 5000,
      position: 'top',
    })
  } finally {
    delete pendingWorkActions.value[work.id]
  }
}

async function resumeWork(work: Work): Promise<void> {
  if (!canEdit.value || !canResumeWork(work) || workAction(work.id)) return
  pendingWorkActions.value[work.id] = 'resume'
  try {
    const updated = await workStore.resumeWork(work.id)
    applyLocalWorkSnapshot(updated)
    $q.notify({
      message: t('work.notify.resumeSuccess'),
      color: 'positive',
      icon: 'play_circle',
      timeout: 3000,
      position: 'top',
    })
    scheduleRefresh()
  } catch (caught) {
    $q.notify({
      message: workModelError(caught) || apiErrorDetail(caught) || t('work.notify.resumeError'),
      color: 'negative',
      icon: 'error',
      timeout: 5000,
      position: 'top',
    })
  } finally {
    delete pendingWorkActions.value[work.id]
  }
}

function confirmWorkForceTerminate(work: Work): void {
  if (!canEdit.value || !canForceTerminateWork(work) || workAction(work.id)) return
  showConfirmationDialog({
    title: t('work.detail.forceTerminateConfirmTitle'),
    message: t('work.detail.forceTerminateConfirmMessage', { label: work.label }),
    cancel: true,
    flatActions: true,
    ok: {
      label: t('work.detail.forceTerminateConfirmAction'),
      color: 'negative',
    },
  }).onOk(() => {
    void forceTerminateWork(work)
  })
}

async function forceTerminateWork(work: Work): Promise<void> {
  if (!canEdit.value || !canForceTerminateWork(work) || workAction(work.id)) return
  pendingWorkActions.value[work.id] = 'force-terminate'
  try {
    const updated = await workStore.forceTerminateWork(work.id, work.revision)
    applyLocalWorkSnapshot(updated)
    $q.notify({
      message: t('work.notify.forceTerminateSuccess'),
      color: 'positive',
      icon: 'check_circle',
      timeout: 4000,
      position: 'top',
    })
    scheduleRefresh()
  } catch (caught) {
    $q.notify({
      message: apiErrorDetail(caught) || t('work.notify.forceTerminateError'),
      color: 'negative',
      icon: 'error',
      timeout: 5000,
      position: 'top',
    })
  } finally {
    delete pendingWorkActions.value[work.id]
  }
}

async function load(reset = true, scrollAfterLoad = false): Promise<void> {
  const sequence = ++requestSequence
  // This request supersedes any older-page request, including on live refresh.
  loadingOlder.value = false
  if (!props.canRead) {
    work_items.value = []
    total.value = 0
    page.value = 1
    error.value = ''
    loading.value = false
    hasCompletedInitialWorkLoad.value = true
    return
  }
  loading.value = true
  // An empty room can still have managed work. Wait for the first message
  // page to distinguish it from a room whose boundary is not known yet.
  if (props.waitingForMessages) return
  try {
    const knownIds = new Set(work_items.value.map(work => work.id))
    const requestedPageSize = reset ? WORK_PAGE_SIZE : Math.max(WORK_PAGE_SIZE, page.value * WORK_PAGE_SIZE)
    const tree = await chatService.work_items(
      props.roomId,
      props.fromMessageId,
      1,
      requestedPageSize,
      props.viewerAgentId,
    )
    if (sequence !== requestSequence) return
    work_items.value = tree.items
    total.value = tree.total
    if (reset) page.value = 1
    error.value = ''
    const scrollForCreatedWork = tree.items.some(work => createdWorkIdsAwaitingRefresh.has(work.id))
    const scrollForNewWork = tree.items.some(work => !knownIds.has(work.id))
    createdWorkIdsAwaitingRefresh.clear()
    if (scrollAfterLoad || scrollForCreatedWork || scrollForNewWork) scrollWorkItemsToBottom()
  } catch (caught) {
    if (sequence === requestSequence) error.value = apiErrorDetail(caught) ?? t('chat.workItemsLoadError')
  } finally {
    if (sequence === requestSequence) {
      loading.value = false
      hasCompletedInitialWorkLoad.value = true
      flushRefresh()
    }
  }
}

async function loadOlderWorkItems(): Promise<void> {
  if (loading.value || loadingOlder.value || !hasOlderWorkItems.value) return
  const sequence = requestSequence
  const scrollTarget = workScrollArea.value?.getScrollTarget()
  const previousHeight = scrollTarget?.scrollHeight ?? 0
  const previousPosition = scrollTarget?.scrollTop ?? 0
  loadingOlder.value = true
  try {
    const nextPage = page.value + 1
    const tree = await chatService.work_items(
      props.roomId,
      props.fromMessageId,
      nextPage,
      WORK_PAGE_SIZE,
      props.viewerAgentId,
    )
    if (sequence !== requestSequence) return
    const knownIds = new Set(work_items.value.map(work => work.id))
    work_items.value = [...work_items.value, ...tree.items.filter(work => !knownIds.has(work.id))]
    total.value = tree.total
    page.value = nextPage
    error.value = ''
    await nextTick()
    await new Promise<void>(resolve => window.requestAnimationFrame(() => resolve()))
    const newHeight = workScrollArea.value?.getScrollTarget().scrollHeight ?? previousHeight
    workScrollArea.value?.setScrollPosition('vertical', previousPosition + newHeight - previousHeight, 0)
  } catch (caught) {
    if (sequence === requestSequence) error.value = apiErrorDetail(caught) ?? t('chat.workItemsLoadError')
  } finally {
    if (sequence === requestSequence) {
      loadingOlder.value = false
      flushRefresh()
    }
  }
}

function onWorkScroll(info: WorkScrollInfo): void {
  const atBottom = info.verticalSize - info.verticalContainerSize - info.verticalPosition <= WORK_BOTTOM_THRESHOLD
  showScrollToBottom.value = info.verticalSize > info.verticalContainerSize && !atBottom
  if (info.verticalPosition <= 24) void loadOlderWorkItems()
}

function updateScrollButtonVisibility(): void {
  void nextTick(() => {
    if (scrollVisibilityFrame !== null) window.cancelAnimationFrame(scrollVisibilityFrame)
    scrollVisibilityFrame = window.requestAnimationFrame(() => {
      const scrollTarget = workScrollArea.value?.getScrollTarget()
      if (scrollTarget) {
        const atBottom = scrollTarget.scrollHeight - scrollTarget.clientHeight - scrollTarget.scrollTop <= WORK_BOTTOM_THRESHOLD
        showScrollToBottom.value = scrollTarget.scrollHeight > scrollTarget.clientHeight && !atBottom
      }
      scrollVisibilityFrame = null
    })
  })
}

function disconnectWorkScrollResizeObserver(): void {
  workScrollResizeObserver?.disconnect()
  workScrollResizeObserver = null
}

function observeWorkScrollResize(): void {
  if (workScrollResizeObserver) return
  const scrollArea = workScrollArea.value
  if (!scrollArea) return
  workScrollResizeObserver = new ResizeObserver(() => {
    if (pendingBottomScroll) scrollWorkItemsToBottom()
  })
  workScrollResizeObserver.observe(scrollArea.$el)
}

function scrollWorkItemsToBottom(): void {
  pendingBottomScroll = true
  showScrollToBottom.value = false
  void nextTick(() => {
    observeWorkScrollResize()
    if (scrollFrame !== null) window.cancelAnimationFrame(scrollFrame)
    scrollFrame = window.requestAnimationFrame(() => {
      const scrollArea = workScrollArea.value
      const scrollTarget = scrollArea?.getScrollTarget()
      if (!scrollArea || !scrollTarget || scrollArea.$el.clientHeight === 0 || scrollTarget.clientHeight === 0) {
        scrollFrame = null
        return
      }
      scrollArea.setScrollPosition('vertical', scrollTarget.scrollHeight, 0)
      scrollFrame = window.requestAnimationFrame(() => {
        const currentScrollArea = workScrollArea.value
        const currentScrollTarget = currentScrollArea?.getScrollTarget()
        if (currentScrollArea && currentScrollTarget) {
          currentScrollArea.setScrollPosition('vertical', currentScrollTarget.scrollHeight, 0)
          pendingBottomScroll = false
          disconnectWorkScrollResizeObserver()
          updateScrollButtonVisibility()
        }
        scrollFrame = null
      })
    })
  })
}

defineExpose({ scrollToBottom: scrollWorkItemsToBottom })

function scheduleRefresh(): void {
  if (!props.canRead) return
  refreshPending = true
  // A steady stream of work events must still allow the list to refresh.
  refreshTimer ??= setTimeout(() => {
    refreshTimer = null
    flushRefresh()
  }, 250)
}

function flushRefresh(): void {
  if (!refreshPending || refreshTimer !== null || loading.value || loadingOlder.value) return
  refreshPending = false
  void load(false)
}

function clearRefresh(): void {
  if (refreshTimer !== null) window.clearTimeout(refreshTimer)
  refreshTimer = null
  refreshPending = false
}

function applyWorkEventSnapshot(event: WorkSnapshotEvent): void {
  if (event.data) {
    workStore.applyWorkSnapshot(event.data)
    work_items.value = work_items.value.map(work => work.id === event.data!.id
      ? { ...work, ...event.data, tree_parent_id: work.tree_parent_id, directly_linked: work.directly_linked }
      : work)
  }
}

function onWorkCreate(event: WorkSnapshotEvent): void {
  applyWorkEventSnapshot(event)
  if (event.data) createdWorkIdsAwaitingRefresh.add(event.data.id)
  scheduleRefresh()
}

function onWorkUpdate(event: WorkSnapshotEvent): void {
  applyWorkEventSnapshot(event)
  scheduleRefresh()
}

function onWorkDelete(event: WorkDeleteEvent): void {
  const id = event.data?.id
  if (id) {
    work_items.value = work_items.value.filter(work => work.id !== id)
    delete workExpansionOverrides.value[id]
    if (selectedWorkId.value === id) detailDialogOpen.value = false
  }
  scheduleRefresh()
}

function onWorkMutation(): void { scheduleRefresh() }
function onConnect(): void { scheduleRefresh() }

function subscribe(): void {
  if (subscribed) return
  websocket.createWebsocket()
  websocket.onEvent('work', 'create', onWorkCreate)
  websocket.onEvent('work', 'update', onWorkUpdate)
  websocket.onEvent('work', 'delete', onWorkDelete)
  websocket.onEvent('work', 'restore', onWorkMutation)
  websocket.onEvent('work', 'cleanup', onWorkMutation)
  websocket.onConnect(onConnect)
  subscribed = true
}

function unsubscribe(): void {
  if (!subscribed) return
  websocket.offEvent('work', 'create', onWorkCreate)
  websocket.offEvent('work', 'update', onWorkUpdate)
  websocket.offEvent('work', 'delete', onWorkDelete)
  websocket.offEvent('work', 'restore', onWorkMutation)
  websocket.offEvent('work', 'cleanup', onWorkMutation)
  websocket.offConnect(onConnect)
  subscribed = false
}

function workContextActions(work: Work): ContextAction[] {
  const actions: ContextAction[] = [
    { key: 'details', icon: 'info_outline', label: t('chat.details'), run: () => openWork(work.id) },
    { key: 'expansion', icon: isWorkExpanded(work) ? 'unfold_less' : 'unfold_more', label: t(isWorkExpanded(work) ? 'chat.collapseWork' : 'chat.expandWork'), run: () => toggleWork(work) },
    copyReferenceAction(`galaris://work/${work.id}`),
  ]
  if (!canEdit.value) return actions
  const disabled = workAction(work.id) !== null
  if (canRunWork(work)) actions.push({ key: 'run', icon: 'play_arrow', label: t('work.detail.run'), disabled, run: () => startWork(work, 'run') })
  if (canPauseWork(work)) actions.push({ key: 'pause', icon: 'pause', label: t('work.detail.pauseTooltip'), disabled, run: () => pauseWork(work) })
  if (canResumeWork(work)) actions.push({ key: 'resume', icon: 'play_arrow', label: t('work.detail.resumeTooltip'), disabled, run: () => resumeWork(work) })
  if (canRetryWork(work)) actions.push({ key: 'retry', icon: 'replay', label: t('work.detail.retry'), disabled, run: () => startWork(work, 'retry') })
  if (canForceTerminateWork(work)) actions.push({ key: 'terminate', icon: 'cancel', label: t('work.detail.forceTerminateTooltip'), negative: true, disabled, run: () => confirmWorkForceTerminate(work) })
  else actions.push({ key: 'delete', icon: 'delete', label: t('work.detail.deleteServicetip'), negative: true, separator: true, disabled, run: () => confirmWorkDelete(work) })
  return actions
}
function openWork(workId: string): void {
  selectedWorkId.value = workId
  detailDialogOpen.value = true
}

function refreshWorkDetail(): void {
  // WorkDetail owns its detailed refresh lifecycle; the tree reconciles independently.
}

function confirmWorkDelete(work: Work): void {
  showConfirmationDialog({
    title: t('work.deleteConfirm'),
    message: `${t('work.deleteMessage', { label: work.label })}\n${t('work.deleteReversible')}`,
    cancel: { outline: false },
    ok: { label: t('common.delete'), color: 'negative' },
  }).onOk(() => {
    void deleteWork(work)
  })
}

async function deleteWork(work: Work): Promise<void> {
  if (!canEdit.value || workAction(work.id)) return
  pendingWorkActions.value[work.id] = 'delete'
  try {
    await workStore.deleteWork(work.id)
    work_items.value = work_items.value.filter(item => item.id !== work.id)
    if (selectedWorkId.value === work.id) {
      detailDialogOpen.value = false
      selectedWorkId.value = null
    }
    $q.notify({ type: 'positive', message: t('work.notify.deleted') })
    scheduleRefresh()
  } catch (caught) {
    $q.notify({ type: 'negative', message: apiErrorDetail(caught) ?? t('work.notify.deleteError') })
  } finally {
    delete pendingWorkActions.value[work.id]
  }
}

watch(() => props.canRead && work_items.value.length > 0, value => emit('has-items', value), { immediate: true, flush: 'sync' })

watch(
  () => [props.roomId, props.fromMessageId, props.viewerAgentId, props.canRead, props.waitingForMessages] as const,
  ([roomId, , viewerAgentId, canRead], previous) => {
    clearRefresh()
    if (roomId !== previous?.[0] || viewerAgentId !== previous?.[2] || canRead !== previous?.[3]) {
      work_items.value = []
      total.value = 0
      detailDialogOpen.value = false
      selectedWorkId.value = null
    }
    workExpansionOverrides.value = {}
    createdWorkIdsAwaitingRefresh.clear()
    showScrollToBottom.value = false
    if (canRead) subscribe()
    else unsubscribe()
    page.value = 1
    void load(true, true)
  },
  { immediate: true },
)
watch(work_items, () => {
  updateScrollButtonVisibility()
}, { flush: 'post' })
watch(() => work_items.value.map(work => work.topic_id), ids => { void resolveTopicRefs(ids) }, { immediate: true })

onBeforeUnmount(() => {
  requestSequence += 1
  clearRefresh()
  if (scrollFrame !== null) window.cancelAnimationFrame(scrollFrame)
  if (scrollVisibilityFrame !== null) window.cancelAnimationFrame(scrollVisibilityFrame)
  disconnectWorkScrollResizeObserver()
  unsubscribe()
})
</script>

<style scoped>
.agent-work_items-panel { display: flex; width: 100%; min-width: 0; max-width: 100%; flex: 1 1 auto; flex-direction: column; min-height: 0; overflow-x: hidden; color: var(--chat-text, #252b36); background: var(--chat-surface, #fff); }
.agent-work_items-toolbar { flex: 0 0 auto; min-height: 58px; padding: 0 8px 0 12px; }
.agent-work_items-title { min-width: 0; color: var(--chat-text-secondary, #344054); font-size: .9rem; font-weight: 600; line-height: 1.15; }
.agent-work_items-count { margin-top: 2px; color: var(--chat-work-text-subtle, #667085); font-size: .73rem; font-weight: 400; }
.agent-work_items-live { flex: 0 0 auto; padding: 2px 5px; font-size: .68rem; font-weight: 500; }
.agent-work_items-scroll-zone { position: relative; display: flex; width: 100%; min-width: 0; flex: 1 1 auto; min-height: 0; }
.agent-work_items-scroll { width: 100%; min-width: 0; max-width: 100%; flex: 1 1 auto; min-height: 0; overflow-x: hidden; }
.agent-work_items-scroll :deep(.q-scrollarea__container),
.agent-work_items-scroll :deep(.q-scrollarea__content) { width: 100%; min-width: 0 !important; max-width: 100%; overflow-x: hidden; }
.agent-work_items-scroll :deep(.q-scrollarea__bar--h),
.agent-work_items-scroll :deep(.q-scrollarea__thumb--h) { display: none; }
.agent-work_items-state { min-height: 170px; padding: 20px; }
.agent-work-list { position: relative; width: 100%; min-width: 0; max-width: 100%; padding: 3px 0; overflow-x: hidden; }
.agent-work_items-load-older { position: absolute; top: 5px; left: 50%; z-index: 2; display: flex; align-items: center; justify-content: center; transform: translateX(-50%); pointer-events: none; }
.agent-work-row { --chat-work-font-size: .875rem; box-sizing: border-box; width: 100%; min-width: 0; max-width: 100%; min-height: 64px; padding-top: 7px; padding-right: 8px; padding-bottom: 7px; overflow: hidden; border-left: 3px solid transparent; border-bottom: 1px solid var(--chat-border, rgba(35, 46, 66, .065)); font-size: var(--chat-work-font-size); }
.agent-work-row:hover { background: var(--chat-surface-hover, #f7f8fa); }
.agent-work-row--collapsed { min-height: 0; padding-top: 2px; padding-bottom: 2px; }
.agent-work-row--error { border-left-color: var(--q-negative); background: var(--chat-danger-soft, rgba(193, 0, 21, .035)); }
.agent-work-main { min-width: 0; max-width: 100%; overflow: hidden; }
.agent-work-header { display: grid; min-width: 0; grid-template-columns: 42px minmax(0, 1fr); align-items: start; column-gap: 7px; }
.agent-work-header--collapsed { grid-template-columns: 18px minmax(0, 1fr); }
.agent-work-avatar { position: relative; width: 42px; height: 42px; }
.agent-work-avatar--collapsed { width: 18px; height: 18px; margin-top: 2px; }
.agent-work-avatar--collapsed .agent-work-status-dot { position: static; background: transparent; box-shadow: none; }
.agent-work-status-dot { position: absolute; right: -3px; bottom: -3px; display: flex; width: 18px; height: 18px; align-items: center; justify-content: center; border-radius: 50%; background: var(--chat-surface, #fff); box-shadow: 0 0 0 1px var(--chat-border-strong, rgba(35, 46, 66, .12)); }
.agent-work-heading { min-width: 0; }
.agent-work-title-row { display: flex; min-width: 0; align-items: flex-start; gap: 3px; }
.agent-work-expansion-toggle { display: flex; min-width: 0; flex: 1 1 auto; align-items: flex-start; gap: 2px; padding: 2px 0; border: 0; border-radius: 3px; color: inherit; background: transparent; font: inherit; text-align: left; cursor: pointer; }
.agent-work-expansion-toggle:focus-visible { outline: 2px solid var(--q-primary); outline-offset: 1px; }
.agent-work-expansion-toggle > .q-icon { flex: 0 0 auto; margin-top: -1px; color: var(--chat-work-text-subtle, #667085); }
.agent-work-label { flex: 1 1 auto; min-width: 0; color: var(--chat-text, #273142); font-size: var(--chat-work-font-size); font-weight: 700; line-height: 1.25; overflow-wrap: anywhere; word-break: break-word; white-space: normal; }
.agent-work-actions { display: flex; flex: 0 0 auto; align-items: center; gap: 1px; margin: -3px -2px 0 1px; }
.agent-work-action { min-width: 24px; min-height: 24px; }
.agent-work-pause-icon { flex: 0 0 auto; margin-top: 1px; }
.agent-work-details { flex: 0 0 auto; min-height: 25px; padding: 0 4px; font-size: .72rem; }
.agent-work-previous-operations { margin-top: 2px; }
.agent-work-operations { margin-top: 6px; }
.agent-work-meta { display: flex; min-width: 0; max-width: 100%; flex-wrap: wrap; align-items: center; gap: 5px; margin-top: 4px; color: var(--chat-work-text-subtle, #667085); font-size: var(--chat-work-font-size); line-height: 1.1; overflow-wrap: anywhere; }
.agent-work-topic { min-width: 0; max-width: 100%; }
.agent-work_items-panel--embedded .agent-work-actions { flex-wrap: wrap; justify-content: flex-end; }
.agent-work_items-inline-error { padding: 6px 9px; font-size: .75rem; }
.scroll-to-bottom-button { position: absolute; right: 14px; bottom: 12px; z-index: 2; color: var(--chat-text-muted); background: color-mix(in srgb, var(--chat-surface-raised) 88%, transparent); border: 1px solid var(--chat-border-strong); box-shadow: 0 2px 8px color-mix(in srgb, var(--chat-shadow) 70%, transparent); opacity: .78; backdrop-filter: blur(5px); transition: color .15s ease, opacity .15s ease, background-color .15s ease; }
.scroll-to-bottom-button:hover,
.scroll-to-bottom-button:focus-visible { color: var(--q-primary); background: var(--chat-surface-raised); opacity: 1; }
.scroll-to-bottom-enter-active,
.scroll-to-bottom-leave-active { transition: opacity .15s ease, transform .15s ease; }
.scroll-to-bottom-enter-from,
.scroll-to-bottom-leave-to { opacity: 0; transform: translateY(6px); }
.work-detail-dialog { display: flex; width: min(96vw, 1500px); height: calc(100vh - 32px); max-width: 1500px; flex-direction: column; }
.work-detail-content { flex: 1; overflow: auto; padding: 0; }
</style>
