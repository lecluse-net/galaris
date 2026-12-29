<template>
  <ChatExecutionDetails v-if="visible" :key="roundId ?? roomId" v-model:expanded="expanded"
    :label="summaryLabel" :icon="summaryIcon" :tools="toolNames" :running="Boolean(liveRound?.active)"
    :error="hasError" :warning="rewriting" :execution-time="summaryExecutionTime" :cost="summaryCost"
    @open="loadDetail"
  >
    <template v-if="canControl && actions.length" #controls>
      <q-btn v-for="action in actions" :key="action" flat round dense size="sm"
        :icon="controlIcons[action]" :aria-label="t(`chat.responseControl.${action}`)"
        :disable="pendingAction !== null" :loading="pendingAction === action"
        @click="control(action)">
        <q-tooltip>{{ t(`chat.responseControl.${action}Hint`) }}</q-tooltip>
      </q-btn>
    </template>
    <template #notice>
      <div v-if="controlError" class="trace-error" role="alert">{{ controlError }}</div>
    </template>
        <div v-if="loading && !displayedExecutionResult" class="trace-loading"><q-spinner color="primary" size="22px" /></div>
        <div v-else>
          <div v-if="loadError" class="trace-error">{{ loadError }}</div>
          <ExecutionResultComponent
            :execution-result="displayedExecutionResult"
            :agent-id="roundDetail?.agent_id"
            :failure-message="failureMessage"
            :running="Boolean(liveRound?.active)"
            :suspended="waitingForAuthorization"
            :llm-calls="canReadCalls ? llmCalls : undefined"
            :llm-calls-loading="llmCallsLoading"
            :llm-calls-error="llmCallsError"
            show-memory
            embedded
          >
            <template #details>
              <ConversationExecutionDetails
                :round="roundDetail"
                :status="detailStatus"
                :loading="loading"
                :calls="llmCalls"
                :calls-loading="llmCallsLoading"
                :calls-error="llmCallsError"
              />
            </template>
          </ExecutionResultComponent>
        </div>
  </ChatExecutionDetails>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { isAxiosError } from 'axios'
import { usePrivilegeStore, privileges } from '@/core/authorize'
import { apiErrorDetail, sessionGeneration } from '@/core/api'
import { websocket } from '@/core/websocket'
import {
  conversationService, ConversationExecutionDetails, useConversationCallInvalidation,
  useConversationCallProgress, type ConversationRoundDetail,
} from '@/app/conversation'
import { ExecutionResultComponent, reconcileAIResult, type AIMessage, type ExecutionResult } from '@/app/work'
import type { ConversationActivity, ConversationControlAction, LiveAgentRound } from '../types'
import { chatService } from '../services/chatService'
import { conversationRoundId } from '../liveState'
import ChatExecutionDetails from './ChatExecutionDetails.vue'

const props = defineProps<{
  roomId: string
  viewerAgentId?: number | null
  activity?: ConversationActivity
  liveRound?: LiveAgentRound | null
  allowControl?: boolean
}>()
const emit = defineEmits<{ controlled: [] }>()
const { t } = useI18n()
const privilegeStore = usePrivilegeStore()
const canReadRound = computed(() => privilegeStore.hasAnyPrivilege([privileges.CONVERSATION_ACCESS, privileges.CONVERSATION_CONTROL]))
const canReadCalls = computed(() => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL]))
const pendingAction = ref<ConversationControlAction | null>(null)
const controlError = ref('')
const actions = computed(() => (props.activity?.available_actions ?? []).filter(action => action !== 'respond'))
const canControl = computed(() => props.allowControl && privilegeStore.hasPrivilege(privileges.CHAT_SEND))
const controlIcons: Record<ConversationControlAction, string> = {
  pause: 'pause', stop: 'stop', resume: 'play_arrow', restart: 'replay', respond: 'quickreply',
}
async function control(action: ConversationControlAction): Promise<void> {
  const id = roundId.value
  if (!id || pendingAction.value || !canControl.value) return
  const roomId = props.roomId
  pendingAction.value = action
  controlError.value = ''
  try {
    await chatService.controlResponse(roomId, id, action, Math.max(props.activity?.attempt ?? 0, props.liveRound?.attempt ?? 0))
    if (roomId !== props.roomId || id !== roundId.value) return
    emit('controlled')
  } catch (error) {
    if (roomId !== props.roomId || id !== roundId.value) return
    controlError.value = apiErrorDetail(error) ?? t('chat.responseControl.error')
    emit('controlled')
  } finally {
    if (roomId === props.roomId && id === roundId.value) pendingAction.value = null
  }
}
const expanded = ref(false)
const loading = ref(false)
const loadError = ref('')
const roundDetail = ref<ConversationRoundDetail | null>(null)
const publicResult = ref<(ExecutionResult & { failureMessage?: string }) | null>(null)
const bufferedExecutionResult = ref<{ roundId: string; result: ExecutionResult } | null>(null)
const llmCalls = ref<Awaited<ReturnType<typeof conversationService.llmCalls>>>([])
const llmCallsLoading = ref(false)
const llmCallsError = ref('')
const roundId = computed(() => conversationRoundId(props.activity, props.liveRound))
const waitingForAuthorization = computed(() => {
  if (props.liveRound?.active) return false
  if (props.liveRound?.ai_result.disposition) {
    return props.liveRound.ai_result.disposition === 'waiting_for_authorization'
  }
  return (props.activity?.status ?? roundDetail.value?.status) === 'WAITING_APPROVAL'
})
const detailStatus = computed(() => {
  if (props.activity && ['PAUSED', 'CANCELLED'].includes(props.activity.status)) return props.activity.status
  if (props.liveRound?.active) return 'RUNNING'
  if (waitingForAuthorization.value) return 'WAITING_APPROVAL'
  if (props.liveRound) return props.liveRound.success ? 'SUCCEEDED' : 'FAILED'
  return props.activity?.status ?? roundDetail.value?.status
})
let detailRequest = 0
let archivedDuringRead: Set<string> | null = null
type ConversationLlmCall = Awaited<ReturnType<typeof conversationService.llmCalls>>[number]

const visible = computed(() => Boolean(props.liveRound || props.activity))
const rewriting = computed(() => !props.activity?.control_action && !props.activity?.response_only
  && !['PAUSED', 'CANCELLED'].includes(props.activity?.status ?? '') && Boolean(
  props.activity?.status === 'SUPERSEDED'
  || props.liveRound?.ai_result.metadata?.interrupted_by_new_input === true,
))
const hasError = computed(() => !waitingForAuthorization.value && !['PAUSED', 'CANCELLED'].includes(props.activity?.status ?? '') && !rewriting.value && Boolean(
  props.liveRound && !props.liveRound.active && !props.liveRound.success
  || props.activity && ['FAILED', 'ERROR_RESOLVED', 'CANCELLED'].includes(props.activity.status),
))
const summaryIcon = computed(() => props.activity?.status === 'PAUSED' ? 'pause' : props.activity?.status === 'CANCELLED' ? 'stop' : waitingForAuthorization.value ? 'hourglass_top' : rewriting.value ? 'autorenew' : hasError.value ? 'error' : props.liveRound?.active ? 'psychology' : 'settings_suggest')
const failureMessage = computed(() => hasError.value && !loading.value
  ? roundDetail.value?.last_error || publicResult.value?.failureMessage || undefined
  : undefined)
const summaryLabel = computed(() => {
  if (props.activity?.control_action === 'pause') return t('chat.responseControl.pausing')
  if (props.activity?.control_action === 'stop') return t('chat.responseControl.stopping')
  if (props.activity?.control_action === 'respond') return t('chat.responseControl.responding')
  if (props.activity?.status === 'PAUSED') return t('chat.responseControl.paused')
  if (props.activity?.status === 'CANCELLED') return t('chat.responseControl.stopped')
  if (waitingForAuthorization.value) return t('conversation.history.statuses.WAITING_APPROVAL')
  if (props.liveRound?.active && props.activity?.response_only) return t('chat.responseControl.responding')
  if (rewriting.value) return t('chat.rewritingResponse')
  if (hasError.value) return t('chat.executionProblem')
  if (props.liveRound?.active) return ''
  return t('chat.executionDetail')
})
const displayedExecutionResult = computed(() => {
  const saved = roundDetail.value?.execution_result ?? publicResult.value
  const live = bufferedExecutionResult.value?.roundId === roundId.value
    ? bufferedExecutionResult.value.result : null
  // The public Chat reply and the saved provider text use independent stream IDs.
  // Once delivered, keep the saved text and merge only missing live tool steps.
  const delivered = !props.liveRound?.active && saved?.messages?.some(message => message.type === 'text' && message.content)
  const result = delivered && live
    ? reconcileAIResult({ ...live, result: '', messages: live.messages?.filter(message => message.type === 'tool') }, saved)
    : reconcileAIResult(saved, live)
  if (!result) return null
  const hasDetail = Boolean(
    (result.messages?.length ?? 0)
    || result.prompt
    || result.system_prompt
    || result.result
    || result.tools_used.length
    || result.execution_time > 0
    || result.cost > 0,
  )
  return hasDetail ? result : null
})
const toolNames = computed(() => {
  const result = displayedExecutionResult.value
  const names = (result?.messages ?? [])
    .filter(message => message.type === 'tool')
    .map(message => message.tool_name || 'tool')
  const isVnc = (name: string) => /^(?:mcp__galaris__|mcp_galaris_|galaris_)*vnc_/.test(name)
  let hasVnc = expanded.value && names.some(isVnc)
  for (const name of [...(props.activity?.tools_used ?? []), ...(result?.tools_used ?? [])]) {
    if (!names.includes(name)) names.push(name)
  }
  return names.flatMap(name => {
    if (!isVnc(name)) return [name]
    if (hasVnc) return []
    hasVnc = true
    return ['VNC']
  })
})
const summaryExecutionTime = computed(() => Math.max(
  props.activity?.execution_time ?? 0, displayedExecutionResult.value?.execution_time ?? 0,
))
const summaryCost = computed(() => Math.max(
  props.activity?.cost ?? 0, displayedExecutionResult.value?.cost ?? 0,
))

function eventData<T>(response: { data?: T } | T): T {
  return typeof response === 'object' && response !== null && 'data' in response && response.data !== undefined
    ? response.data
    : response as T
}

function mergeLlmCalls(
  snapshot: readonly ConversationLlmCall[],
  live: readonly ConversationLlmCall[],
): ConversationLlmCall[] {
  const calls = new Map(snapshot.map(call => [call.id, call]))
  for (const call of live) calls.set(call.id, call)
  return [...calls.values()].sort((left, right) => left.started_at.localeCompare(right.started_at))
}

function upsertLlmCall(call: ConversationLlmCall): void {
  if (!expanded.value || !canReadCalls.value || call.conversation_round_id !== roundId.value) return
  llmCalls.value = mergeLlmCalls(
    llmCalls.value.filter(item => item.id !== call.id),
    [call],
  )
}

const onLlmCallCreate = (
  response: { data?: ConversationLlmCall } | ConversationLlmCall,
) => upsertLlmCall(eventData(response))
const onLlmCallUpdate = (
  response: { data?: ConversationLlmCall } | ConversationLlmCall,
) => upsertLlmCall(eventData(response))
useConversationCallProgress(id => llmCalls.value.find(call => call.id === id), upsertLlmCall)
const onLlmCallDelete = (response: { data?: { id: string } } | { id: string }) => {
  const { id } = eventData(response)
  archivedDuringRead?.add(id)
  llmCalls.value = llmCalls.value.filter(call => call.id !== id)
}
const onLlmCallCleanup = () => { if (expanded.value) void loadDetail() }
useConversationCallInvalidation(() => expanded.value && canReadCalls.value && roundId.value ? `${props.roomId}/${roundId.value}` : null, loadDetail)

// Chat participants may read a room's public steps without permission to
// supervise the agent. Do not fetch prompts or sealed tool data for them.
async function readTrace(room: string, id: string) {
  if (canReadRound.value) {
    try {
      return { round: await conversationService.getRound(id), result: null }
    } catch (error) {
      // A shared room can belong to an agent outside the viewer's scope.
      if (!isAxiosError(error) || ![403, 404].includes(error.response?.status ?? 0)) throw error
    }
  }
  const activity = await chatService.activityDetail(room, id, props.viewerAgentId)
  const failureMessage = activity.interactions.find(step => step.kind === 'error')?.content
  const messages = activity.interactions.filter(step => step.kind !== 'error').map((step): AIMessage => {
    const tool = step.kind === 'tool_call' || step.kind === 'thinking'
    return {
      type: tool ? 'tool' : 'text',
      content: step.content,
      tool_name: step.kind === 'thinking' ? 'thinking' : step.tool_name ?? undefined,
      tool_call_external_id: step.tool_call_external_id,
      success: step.success,
      execution_time: step.execution_time,
      cost: step.cost,
    }
  })
  const result: ExecutionResult = {
    prompt: '', system_prompt: '', messages,
    tools_used: activity.tools_used, result: activity.result, success: activity.success,
    execution_time: activity.execution_time, cost: activity.cost,
  }
  return { round: null, result: { ...result, failureMessage } }
}

async function loadDetail(): Promise<void> {
  const currentRoundId = roundId.value
  const room = props.roomId
  if (!currentRoundId) return
  const request = ++detailRequest
  const session = sessionGeneration()
  const previous = new Map(llmCalls.value.map(call => [call.id, call]))
  const archived = new Set<string>()
  archivedDuringRead = canReadCalls.value ? archived : null
  loading.value = true
  llmCallsLoading.value = canReadCalls.value
  loadError.value = ''
  llmCallsError.value = ''
  const [roundResult, callsResult] = await Promise.allSettled([
    readTrace(room, currentRoundId),
    canReadCalls.value ? conversationService.llmCalls(currentRoundId) : [],
  ])
  if (archivedDuringRead === archived) archivedDuringRead = null
  if (request !== detailRequest || currentRoundId !== roundId.value || room !== props.roomId || session !== sessionGeneration()) return
  if (roundResult.status === 'fulfilled') {
    roundDetail.value = roundResult.value.round
    publicResult.value = roundResult.value.result
  } else {
    roundDetail.value = null
    publicResult.value = null
    loadError.value = apiErrorDetail(roundResult.reason) ?? t('chat.error')
  }
  if (callsResult.status === 'fulfilled') {
    // Keep only events newer than this snapshot request. Older local rows can
    // otherwise mask a terminal state or resurrect a call no longer visible.
    const changed = llmCalls.value.filter(call => previous.get(call.id) !== call)
    llmCalls.value = mergeLlmCalls(callsResult.value, changed).filter(call => !archived.has(call.id))
  } else {
    llmCalls.value = []
    llmCallsError.value = apiErrorDetail(callsResult.reason) ?? t('chat.error')
  }
  loading.value = false
  llmCallsLoading.value = false
}

// Preserve the selected tab, but never replay protected receipts from a
// previous opening while the next authorization check is in flight.
watch(expanded, open => {
  if (open) return
  detailRequest += 1
  archivedDuringRead = null
  llmCalls.value = []
  loading.value = false
  llmCallsLoading.value = false
})

watch([canReadRound, canReadCalls], () => {
  detailRequest += 1
  roundDetail.value = null
  publicResult.value = null
  llmCalls.value = []
  if (expanded.value) void loadDetail()
})

watch([() => props.roomId, () => props.viewerAgentId, roundId], () => {
  pendingAction.value = null
  controlError.value = ''
  detailRequest += 1
  loading.value = false
  llmCallsLoading.value = false
  roundDetail.value = null
  publicResult.value = null
  llmCalls.value = []
  expanded.value = false
  loadError.value = ''
  llmCallsError.value = ''
})

watch(
  [() => props.liveRound?.active, () => props.activity?.status],
  ([active, status], [previousActive, previousStatus]) => {
    if (!expanded.value) return
    if ((active === false && previousActive === true) || status !== previousStatus) {
      void loadDetail()
    }
  },
)

watch(
  [roundId, () => props.liveRound?.ai_result],
  ([currentRoundId, liveResult]) => {
    if (!currentRoundId) {
      bufferedExecutionResult.value = null
      return
    }
    if (!liveResult) {
      if (bufferedExecutionResult.value?.roundId !== currentRoundId) {
        bufferedExecutionResult.value = null
      }
      return
    }
    const previous = bufferedExecutionResult.value?.roundId === currentRoundId
      ? bufferedExecutionResult.value.result
      : null
    bufferedExecutionResult.value = {
      roundId: currentRoundId,
      result: reconcileAIResult(previous, liveResult) ?? liveResult,
    }
  },
  { immediate: true },
)

onMounted(() => {
  websocket.createWebsocket()
  websocket.onEvent('llm_call', 'create', onLlmCallCreate)
  websocket.onEvent('llm_call', 'update', onLlmCallUpdate)
  websocket.onEvent('llm_call', 'delete', onLlmCallDelete)
  websocket.onEvent('llm_call', 'cleanup', onLlmCallCleanup)
})

onBeforeUnmount(() => {
  detailRequest += 1
  websocket.offEvent('llm_call', 'create', onLlmCallCreate)
  websocket.offEvent('llm_call', 'update', onLlmCallUpdate)
  websocket.offEvent('llm_call', 'delete', onLlmCallDelete)
  websocket.offEvent('llm_call', 'cleanup', onLlmCallCleanup)
})
</script>

<style scoped>
.trace-loading { display: flex; min-height: 44px; align-items: center; justify-content: center; color: var(--chat-text-muted, #7b8493); }
.trace-error { padding: 8px; color: #a52f36; font-size: .72rem; }
</style>
