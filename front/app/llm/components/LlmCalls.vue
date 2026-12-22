<template>
  <div v-if="canRead" class="q-mt-md">
    <q-banner v-if="props.error" rounded class="bg-negative text-white q-mb-md">
      {{ props.error }}
    </q-banner>

    <q-card v-if="visibleLoading && !visibleCalls.length" flat bordered>
      <q-card-section class="text-center text-grey">
        <q-spinner color="solaire-iris" class="q-mr-sm" />{{ $t('work.llmCalls.loading') }}
      </q-card-section>
    </q-card>

    <div v-else-if="visibleCalls.length" class="llm-call-list">
      <LlmCallWorkDetail
        v-for="call in visibleCalls"
        :key="call.id"
        :call="call"
        :deletable="canPurge && Boolean(props.workId)"
        @delete="requestDelete"
      />
    </div>

    <div v-else-if="!props.error" class="text-grey text-center q-pa-md">
      {{ $t('work.llmCalls.noCalls') }}
    </div>
  </div>
</template>

<script setup lang="ts">
import { showConfirmationDialog } from '@/core/util'
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useQuasar } from 'quasar'
import { websocket } from '@/core/websocket'
import { sessionGeneration } from '@/core/api'
import { usePrivilegeStore, privileges } from '@/core/authorize'
import LlmCallWorkDetail from './LlmCallWorkDetail.vue'
import { llmCallService } from '../services/llmCallService'
import type { LLMCall } from '../types'
import { isNewerCallRevision } from '../progress'
import { useLlmCallProgress } from '../useLlmCallProgress'
import { useLlmInvalidation } from '../useLlmInvalidation'

const props = withDefaults(defineProps<{
  workId?: string
  externalCalls?: LLMCall[]
  loading?: boolean
  error?: string
}>(), {
  workId: '',
  externalCalls: () => [],
  loading: false,
  error: '',
})
const { t } = useI18n()
const $q = useQuasar()
const privilegeStore = usePrivilegeStore()
const calls = ref<LLMCall[]>([])
const internalLoading = ref(false)
let generation = 0
let duringRead: Map<string, LLMCall | null> | null = null
let disposed = false
const canPurge = computed(() => privilegeStore.hasPrivilege(privileges.LLM_CALL_PURGE))
const canRead = computed(() => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL]))
const visibleCalls = computed(() => props.workId ? calls.value : props.externalCalls)
const visibleLoading = computed(() => props.workId ? internalLoading.value : props.loading)

async function load(background = false): Promise<void> {
  const request = ++generation
  const workId = props.workId
  const session = sessionGeneration()
  const current = () => !disposed && canRead.value && request === generation && workId === props.workId && session === sessionGeneration()
  if (!background) calls.value = []
  internalLoading.value = Boolean(workId) && canRead.value
  duringRead = null
  if (!workId || !canRead.value) return
  // A slow snapshot can race a completion, a second attempt or an archive.
  // Retain mutations only for the lifetime of this request and Work.
  const changes = new Map<string, LLMCall | null>()
  duringRead = changes
  try {
    const result = await llmCallService.getByWork(workId)
    if (!current()) return
    if (!changes.size) {
      // The server already orders a complete snapshot chronologically.
      calls.value = result
      return
    }
    const merged = new Map(result.map(call => [call.id, call]))
    for (const [id, change] of changes) {
      if (!change) merged.delete(id)
      else if (accepts(merged.get(id), change)) merged.set(id, change)
    }
    calls.value = [...merged.values()].sort(byStart)
  } catch {
    if (current()) {
      calls.value = []
      $q.notify({ type: 'negative', message: t('llmCalls.loadError') })
    }
  } finally {
    if (duringRead === changes) duringRead = null
    if (current()) internalLoading.value = false
  }
}

function byStart(left: LLMCall, right: LLMCall): number {
  return left.started_at.localeCompare(right.started_at)
}

function accepts(current: LLMCall | undefined, incoming: LLMCall): boolean {
  if (!current) return true
  if (current.status !== 'running' && incoming.status === 'running') return false
  return !isNewerCallRevision(current.updated_at, incoming.updated_at)
}

function upsert(call: LLMCall): void {
  if (!canRead.value || !props.workId) return
  if (!isWorkOwnedCall(call)) {
    if (calls.value.some(item => item.id === call.id)) removeCall(call.id)
    return
  }
  const index = calls.value.findIndex(item => item.id === call.id)
  if (!accepts(calls.value[index], call)) return
  duringRead?.set(call.id, call)
  if (index >= 0) calls.value[index] = call
  else calls.value.push(call)
  calls.value.sort(byStart)
}

function isWorkOwnedCall(call: LLMCall): boolean {
  if (!props.workId || call.work_id !== props.workId) return false
  if (!call.correlation_ref && !call.process_run_id) return true
  if (call.work_attempt_id && call.correlation_ref === `work:${call.work_id}:attempt:${call.work_attempt_id}`) return true
  return (!call.correlation_ref || Boolean(call.work_attempt_id))
    && ['agent.exec', 'agent.execution', 'agent.dispatch', 'agent.planning', 'agent.planning_recovery', 'agent.synthesis'].includes(call.purpose ?? '')
}

const onCreate = (response: { data: LLMCall }) => upsert(response.data)
const onUpdate = (response: { data: LLMCall }) => upsert(response.data)
const onDelete = (response: { data: { id: string } }) => removeCall(response.data.id)
useLlmCallProgress(id => calls.value.find(call => call.id === id), upsert)

websocket.createWebsocket()
websocket.onEvent('llm_call', 'create', onCreate)
websocket.onEvent('llm_call', 'update', onUpdate)
websocket.onEvent('llm_call', 'delete', onDelete)

onBeforeUnmount(() => {
  disposed = true
  generation += 1
  websocket.offEvent('llm_call', 'create', onCreate)
  websocket.offEvent('llm_call', 'update', onUpdate)
  websocket.offEvent('llm_call', 'delete', onDelete)
})

watch([() => props.workId, canRead], () => void load(), { immediate: true })
useLlmInvalidation(() => canRead.value && props.workId ? props.workId : null, () => load(true))

function removeCall(callId: string): void {
  duringRead?.set(callId, null)
  calls.value = calls.value.filter(call => call.id !== callId)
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
  const request = generation
  const session = sessionGeneration()
  const current = () => !disposed && request === generation && session === sessionGeneration()
  try {
    await llmCallService.delete(callId)
    if (!current()) return
    removeCall(callId)
    $q.notify({ type: 'positive', message: t('llmCalls.notify.deleted') })
  } catch (reason) {
    if (current()) $q.notify({ type: 'negative', message: t('llmCalls.notify.deleteError') })
  }
}

</script>

<style scoped>
.llm-call-list {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 16px;
  width: 100%;
  min-width: 0;
}
</style>
