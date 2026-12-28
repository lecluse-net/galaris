<template>
  <div class="llm-call" :style="callStyle">
    <div class="llm-call-header row no-wrap">
      <div class="agent-avatar-section flex flex-center">
        <img v-if="agentAvatarUrl" class="agent-photo" :src="agentAvatarUrl" :alt="agentName" />
        <q-icon v-else name="support_agent" :color="workColor.name" size="42px" />
      </div>

      <div class="llm-call-content col q-px-sm q-py-xs">
        <div class="llm-call-summary row items-center q-gutter-xs no-wrap">
          <span class="agent-title ellipsis" :title="`${agentDisplayName} - ${callTitle}`">
            <span class="agent-name">{{ agentDisplayName }}</span>
            <span class="text-grey-7"> - {{ callTitle }}</span>
          </span>
          <q-space />
          <StatusBadge
            v-if="call.status !== 'running'"
            :tone="call.status === 'completed' ? 'success' : 'error'"
            :icon="call.status === 'completed' ? 'check_circle' : 'error'"
            :label="call.status === 'completed' ? $t('work.dispatch.success') : $t('work.dispatch.failure')"
          />
          <q-spinner-dots v-else :color="workColor.name" size="20px" />
          <q-badge v-if="call.duration" color="solaire-blue">
            <q-icon name="timer" size="xs" class="q-mr-xs" />
            {{ formatDuration(call.duration) }}
          </q-badge>
          <LlmCallTokenBadge :call="call" />
          <q-badge
            color="solaire-violet"
            :title="showApiCost
              ? t('llmCalls.inferenceCost', { cost: formatApiCost(call.inference_cost) })
              : undefined"
          >
            <q-icon name="attach_money" size="xs" class="q-mr-xs" />
            {{ formatBilledCost(call.cost) }}
          </q-badge>
        </div>

        <div class="call-identifiers q-mt-xs">
          <q-btn v-if="call.deep_room_id" outline dense no-caps color="primary" icon="forum"
            :label="t('llmCalls.deep')" :title="t('llmCalls.deepOpen')"
            :to="{ path: '/chat', query: { room: call.deep_room_id } }" />
          <q-btn v-if="filterable && call.deep_room_id" flat round dense icon="filter_alt"
            :aria-label="t('llmCalls.deepFilter')" @click="emit('filterDeep', call.deep_room_id)" />
          <template v-if="call.work_id">
            <span class="work-uuid-link" :title="$t('llmCalls.work')" @click="workDialog = true">
              {{ `galaris://work/${call.work_id}` }}
            </span>
            <span class="text-grey-7">/</span>
          </template>
          <button
            type="button"
            class="call-id-copy"
            :title="$t('common.copyShort')"
            :aria-label="$t('common.copy')"
            @click="copyCallId"
          >
            {{ call.id }}
          </button>
        </div>

        <div class="call-meta row items-center q-gutter-xs text-caption text-grey-7 no-wrap">
          <span>{{ formatDate(call.started_at) }}</span>
          <q-badge v-if="apiTokenDisplayName && agentDisplayName !== apiTokenDisplayName" outline :color="workColor.name">
            {{ apiTokenDisplayName }}
          </q-badge>
          <q-badge class="llm-purpose-badge" outline :color="workColor.name">
            {{ callPurposeLabel }}
          </q-badge>
          <q-badge class="llm-model-badge" outline :color="workColor.name">{{ modelLabel }}</q-badge>
          <q-badge
            v-if="reasoningEffortLabel"
            class="llm-outline-badge reasoning-effort-badge"
            :color="reasoningEffortBadgeColor"
            outline
          >
            <q-icon name="psychology" size="xs" class="q-mr-xs" />
            {{ reasoningEffortLabel }}
            <q-tooltip>{{ t('llm.reasoningEffort') }}</q-tooltip>
          </q-badge>
          <q-badge v-if="providerName" class="llm-outline-badge" color="solaire-cyan" outline>
            {{ providerName }}
          </q-badge>
          <q-space />
          <q-btn outline color="primary"

            dense
            size="sm"
            :icon="detailsExpanded ? 'expand_less' : 'expand_more'"
            :label="$t('llmCalls.details')"
            @click="detailsExpanded = !detailsExpanded"
          />
          <LlmCallStopButton :call="call" />
          <q-btn
            v-if="deletable && call.status !== 'running'"
            flat
            dense
            round
            color="negative"
            icon="archive"
            :title="$t('llmCalls.deleteCall')"
            :aria-label="$t('llmCalls.deleteCall')"
            @click.stop="emit('delete', call)"
          />
        </div>
      </div>
    </div>
    <LlmContextWarning :warning="call.usage?.context_warning" />
    <q-slide-transition>
      <div v-show="detailsExpanded" class="details">
        <q-linear-progress v-if="readingReceipt" indeterminate />
        <q-banner v-else-if="receiptError" role="alert">{{ t('llmCalls.loadError') }}</q-banner>
        <LlmCallDetails :call="detail ?? call" />
      </div>
    </q-slide-transition>

    <ResourceDetailDialog v-if="workTarget" :target="workTarget" @close="workDialog = false" />
  </div>
</template>

<script setup lang="ts">
import { ResourceDetailDialog, type ResourceDetailTarget } from '@/core/util'
import { computed, ref, shallowRef, watch } from 'vue'
import { sessionGeneration } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { llmCallService } from '../services/llmCallService'
import { useI18n } from 'vue-i18n'
import { copyToClipboard, useQuasar } from 'quasar'
import { useAgentStore } from '@/app/agent/facade'
import { StatusBadge } from '@/core/util'
import LlmCallDetails from './LlmCallDetails.vue'
import LlmContextWarning from './LlmContextWarning.vue'
import LlmCallTokenBadge from './LlmCallTokenBadge.vue'
import LlmCallStopButton from './LlmCallStopButton.vue'
import { formatApiCost, formatBilledCost } from '../presentation'
import { useCallPresentation } from '../useCallPresentation'
import type { LlmWorkColor } from '../workColors'
import type { LLMCall } from '../types'

const props = withDefaults(defineProps<{
  call: LLMCall
  agentName?: string
  agentAvatarUrl?: string
  workColor: LlmWorkColor
  deletable?: boolean
  filterable?: boolean
}>(), {
  agentName: undefined,
  agentAvatarUrl: undefined,
  deletable: false,
})

const emit = defineEmits<{
  delete: [call: LLMCall]
  filterDeep: [room: string]
}>()

const { t, locale } = useI18n()
const $q = useQuasar()
const agentStore = useAgentStore()
const detailsExpanded = ref(false)
const privilegeStore = usePrivilegeStore()
const detail = shallowRef<LLMCall | null>(null)
const readingReceipt = ref(false)
const receiptError = ref(false)
const canRead = computed(() => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL]))

// History rows carry only operation fingerprints. Open the protected call
// when requested, and never cache its tool data across visits.
watch([detailsExpanded, canRead, () => props.call], async ([open, allowed, call], _, onCleanup) => {
  detail.value = null
  receiptError.value = false
  readingReceipt.value = false
  if (!open || !allowed || call.usage?.trace_retention === 'expired'
    || !(call.conversation_round_id || call.work_id)
    || !call.tool_calls.some(tool => ['completed', 'rejected'].includes(tool.status) && tool.result == null)) return
  const controller = new AbortController()
  const session = sessionGeneration()
  const current = () => !controller.signal.aborted && session === sessionGeneration()
  onCleanup(() => controller.abort())
  readingReceipt.value = true
  try {
    const loaded = await llmCallService.getById(call.id, controller.signal)
    if (current() && loaded.id === call.id) detail.value = loaded
  } catch {
    if (current()) receiptError.value = true
  } finally {
    if (current()) readingReceipt.value = false
  }
})
const workDialog = ref(false)
const workTarget = computed<ResourceDetailTarget | null>(() => workDialog.value && props.call.work_id
  ? { kind: 'work', id: props.call.work_id, title: t('llmCalls.work') } : null)

const { modelLabel, providerName, reasoningEffortLabel, reasoningEffortBadgeColor, callPurposeLabel } = useCallPresentation(() => props.call)
const showApiCost = computed(() => props.call.inference_cost !== props.call.cost)

const callTitle = computed(() => (
  props.call.work_label
  || props.call.process_label
  || callPurposeLabel.value
))

const apiTokenDisplayName = computed(() => {
  if (props.call.api_token_label == null) return null
  return props.call.api_token_label.trim()
    ? t('llmCalls.apiToken', { name: props.call.api_token_label })
    : t('llmCalls.unnamedApiToken')
})
const agentDisplayName = computed(() => {
  const agent = props.call.agent_id
    ? agentStore.agents.find(item => item.id === props.call.agent_id)
    : undefined
  if (!agent) {
    return props.call.agent_name || props.agentName || apiTokenDisplayName.value || t('llmCalls.internalService')
  }
  return `${agent.first_name} ${agent.last_name}`.trim()
})
const callStyle = computed(() => ({
  '--work-color': props.workColor.hex,
  '--work-color-soft': `${props.workColor.hex}12`,
}))

function formatDuration(seconds: number): string {
  if (seconds < 1) return `${Math.round(seconds * 1000)}ms`
  return `${seconds.toFixed(2)}s`
}

function formatDate(value: string): string {
  return new Intl.DateTimeFormat(locale.value, { dateStyle: 'short', timeStyle: 'medium' }).format(new Date(value))
}

async function copyCallId(): Promise<void> {
  try {
    await copyToClipboard(props.call.id)
    $q.notify({ type: 'positive', message: t('common.copied') })
  } catch (error) {
    console.error('Unable to copy LLM call ID', error)
    $q.notify({ type: 'negative', message: t('common.copyError') })
  }
}
</script>

<style scoped>
.llm-call {
  border: 1px solid color-mix(in srgb, var(--work-color) 38%, transparent);
  border-left: 5px solid var(--work-color);
  border-radius: 8px;
  overflow: hidden;
  background: linear-gradient(135deg, var(--work-color-soft), transparent 42%);
}

.llm-call-header {
  min-height: 80px;
}

.agent-avatar-section {
  width: 92px;
  flex: 0 0 92px;
  overflow: hidden;
  background: color-mix(in srgb, var(--work-color) 12%, transparent);
  border-right: 1px solid color-mix(in srgb, var(--work-color) 22%, transparent);
}

.agent-photo {
  width: 100%;
  height: 100%;
  min-height: 80px;
  object-fit: cover;
  display: block;
}

.llm-call-content {
  min-width: 0;
}

.call-meta {
  min-height: 28px;
}

.llm-model-badge,
.llm-outline-badge {
  height: 20px;
}

.llm-purpose-badge {
  height: auto;
  min-height: 20px;
  max-width: 100%;
  padding-block: 3px;
  white-space: normal;
  line-height: 1.2;
  overflow-wrap: anywhere;
  text-align: left;
}

.call-meta :deep(.q-btn) {
  min-height: 28px;
}

.agent-title {
  min-width: 0;
  font-size: 1rem;
  font-weight: 600;
}

.agent-name {
  color: var(--work-color);
}

.call-identifiers {
  display: flex;
  align-items: baseline;
  gap: 6px;
  min-width: 0;
  color: var(--work-color);
  font-family: monospace;
  font-size: 0.78rem;
  overflow-wrap: anywhere;
}

.call-id-copy {
  padding: 0;
  border: 0;
  background: transparent;
  color: inherit;
  cursor: pointer;
  font: inherit;
  overflow-wrap: anywhere;
}

.call-id-copy:hover,
.call-id-copy:focus-visible {
  text-decoration: underline;
}

.work-uuid-link {
  color: var(--work-color);
  text-decoration: none;
  cursor: pointer;
}

.work-uuid-link:hover {
  text-decoration: underline;
}

.details {
    background-color: white;
}

body.body--dark .details {
    background-color: #1d1d1d;
}

@media (max-width: 1023px) {
  .llm-call-header {
    min-height: 64px;
  }

  .agent-avatar-section {
    width: 64px;
    flex-basis: 64px;
  }

  .agent-photo {
    min-height: 64px;
  }

  .llm-call-summary,
  .call-meta {
    flex-wrap: wrap !important;
    row-gap: 4px;
  }

  .llm-call-content > .row > .q-space,
  .call-meta > .q-space {
    display: none;
  }

  .agent-title {
    flex: 1 1 100%;
  }

  .call-identifiers {
    align-items: flex-start;
    flex-wrap: wrap;
    font-size: 0.7rem;
  }

  .call-meta > span:first-child {
    flex: 1 1 100%;
  }

  .call-meta :deep(.q-btn) {
    margin-left: 0;
  }
}
</style>
