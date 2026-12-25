<template>
  <ChatExecutionDetails
    :key="submission.id" :label="t('chat.executionDetail')" :icon="summaryIcon" :tools="[]"
    :badge-label="t('chat.deep.mode')"
    :running="active" :error="failed" :expandable="!!reflection || toolBlocks.length > 0"
    :execution-time="usage?.seconds" :cost="usage?.inference_cost ?? usage?.cost ?? undefined"
  >
    <template #status>
      <span v-if="showStatus" class="text-caption" role="status">
        {{ t(submission.approvals.length ? 'chat.deep.approval' : thinking ? 'chat.thinking' : stateKey) }}
      </span>
    </template>
    <template v-if="canStop" #controls>
      <q-btn
        flat round dense size="sm" icon="stop" :aria-label="t('chat.deep.stop')"
        @click="emit('stop')"
      >
        <q-tooltip>{{ t('chat.deep.stop') }}</q-tooltip>
      </q-btn>
    </template>
    <template #notice>
      <q-btn v-for="approval in submission.approvals" :key="approval" outline dense no-caps color="primary"
        icon="policy" :label="t('chat.deep.approval')" :to="{ path: '/permissions', query: { request: approval } }" />
    </template>
    <template #default>
      <div v-if="reflection" :style="{ height: thoughtHeight + 'px' }"
        ref="thought" class="deep-thinking" role="region" tabindex="0" :aria-label="t('chat.interactionThinking')">
        <div class="deep-thinking-title text-caption text-weight-medium">
          <q-icon name="psychology" size="18px" />
          {{ t('chat.interactionThinking') }}
        </div>
        <div class="deep-thinking-text">{{ reflection }}</div>
      </div>
      <HeightResizeHandle v-if="reflection" class="thinking-resizer" :label="t('chat.resizeThinking')"
        :height="thoughtHeight" :limits="[84, 2400]" @resize="thoughtHeight = $event" @reset="thoughtHeight = 300" />
      <DeepActivityItem v-for="block in toolBlocks" :key="block.id" :block="block" :blocks="activity.children" />
    </template>
  </ChatExecutionDetails>
  <div v-if="showResponse && renderedBlocks.length" class="deep-response">
    <q-btn
      v-if="hiddenBlocks" outline dense no-caps color="primary" :label="t('chat.deep.previous')"
      @click="visibleBlocks += 8"
    />
    <SafeMessageContent
      v-for="(block, index) in renderedBlocks" :key="textBlocks.length - renderedBlocks.length + index"
      :content="block" fold-javascript :streaming="submission.state === 'running' && index === renderedBlocks.length - 1"
      :room-id="roomId" :viewer-agent-id="viewerAgentId"
      :message-id="submission.state === 'completed' && textBlocks.length === 1 ? submission.response_message_id : null"
    />
  </div>
  <p v-if="failureText" class="deep-response deep-failure" role="status">{{ failureText }}</p>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { HeightResizeHandle } from '@/core/util'
import ChatExecutionDetails from './ChatExecutionDetails.vue'
import SafeMessageContent from './SafeMessageContent.vue'
import DeepActivityItem from './DeepActivityItem.vue'
import { isDeepFailure, projectDeepActivity } from '../deepActivity'
import type { DeepEvent, DeepSubmission } from '../types'

const props = defineProps<{
  roomId?: string
  viewerAgentId?: number | null
  submission: DeepSubmission
  events: DeepEvent[]
  showResponse: boolean
  controllable: boolean
}>()
const emit = defineEmits<{ stop: [] }>()
const { t, te } = useI18n()
const usage = computed(() => props.submission.usage)
const stateKey = computed(() => props.submission.state === 'running' && props.submission.stop_requested
  ? 'chat.deep.stopping'
  : `chat.deep.${props.submission.state}`)
const inProgress = computed(() => ['queued', 'running', 'steering'].includes(props.submission.state))
const active = computed(() => props.showResponse && inProgress.value)
const canStop = computed(() => active.value && props.controllable && !props.submission.stop_requested
  && ['queued', 'running'].includes(props.submission.state))
const showStatus = computed(() => props.submission.approvals.length || (inProgress.value ? active.value : props.submission.state !== 'completed'))
const failed = computed(() => isDeepFailure(props.submission))
const failureText = computed(() => {
  if (props.submission.state !== 'failed') return ''
  const failure = props.submission.failure
  if (failure?.code === 'http' && failure.http_status) {
    return t('chat.deep.failure.http', { status: failure.http_status })
  }
  const key = `chat.deep.failure.${failure?.code ?? 'unrecorded'}`
  return failure?.code !== 'http' && te(key) ? t(key) : t('chat.deep.failure.runtime')
})
const summaryIcon = computed(() => failed.value ? 'error' : props.submission.approvals.length ? 'hourglass_top' : 'settings_suggest')
const activity = computed(() => projectDeepActivity(props.events))
const thinking = computed(() => {
  const last = props.events.at(-1)
  return props.submission.state === 'running' && last?.payload.type === 'thinking' && last.payload.activity_state === 'running'
})
const toolBlocks = computed(() => activity.value.roots.filter(block => !block.thinking))
const reflection = computed(() => activity.value.roots.filter(block => block.thinking)
  .map(block => block.output).filter(output => output.trim()).join('\n\n'))
const thought = useTemplateRef<HTMLElement>('thought')
const thoughtHeight = ref(300)
watch(() => props.submission.id, () => { thoughtHeight.value = 300 })
watch(reflection, async () => {
  const element = thought.value
  if (!active.value || (element && element.scrollHeight - element.scrollTop - element.clientHeight > 24)) return
  await nextTick()
  if (thought.value) thought.value.scrollTop = thought.value.scrollHeight
})
const textBlocks = computed(() => activity.value.text)
const visibleBlocks = ref(8)
const renderedBlocks = computed(() => textBlocks.value.slice(-visibleBlocks.value))
const hiddenBlocks = computed(() => textBlocks.value.length > visibleBlocks.value)
</script>

<style scoped>
.deep-thinking {
  box-sizing: border-box;
  overflow: auto;
  scrollbar-gutter: stable;
  padding: 0 12px 12px;
  background: inherit;
}
.thinking-resizer { border-top: 1px solid var(--chat-border, rgba(53, 69, 94, .16)); margin-bottom: 14px; }
.deep-thinking-title {
  position: sticky;
  top: 0;
  padding: 8px 0;
  color: var(--chat-text-secondary);
  background: inherit;
}
.deep-thinking-text { white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.55; }
.deep-failure { margin: 0; color: var(--q-negative); }
.body--dark .deep-failure { color: var(--solaire-red-accent); }
</style>
