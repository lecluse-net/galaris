<template>
  <div class="active-work-node" :class="{ compact }">
    <div
      class="active-work-row"
      :style="rowStyle"
      role="button"
      tabindex="0"
      @click="$emit('select', work.id)"
      @keydown.enter.prevent="$emit('select', work.id)"
      @keydown.space.prevent="$emit('select', work.id)"
    >
      <div class="active-work-icon">
        <q-spinner v-if="isAction" :color="statusColor" size="18px" />
        <q-icon v-else :name="statusIcon" :color="statusColor" size="18px" />
      </div>
      <div class="active-work-time">{{ timestamp }}</div>
      <div v-if="!compact" class="active-work-agent">
        <AgentAvatar v-if="work.agent_id != null" :agent-id="work.agent_id" :name="agentName"
          :has-avatar="agentOption?.has_avatar" :updated-at="agentOption?.updated_at"
          size="24px" color="grey-3" text-color="grey-7" class="active-work-agent-avatar">
          <template #fallback><q-icon name="person" size="16px" /></template>
        </AgentAvatar>
        <q-avatar v-else size="24px" color="grey-3" text-color="grey-7" class="active-work-agent-avatar">
          <q-icon name="person" size="16px" />
        </q-avatar>
        <span class="active-work-agent-name">{{ agentName }}</span>
      </div>
      <div class="active-work-main">
        <div v-if="!compact && work.topic_id" class="active-work-topic-line">
          <TopicBadge
            :topic-id="work.topic_id"
            :title="topicTitles?.[work.topic_id]"
            subject-kind="work"
            :subject-id="work.id"
          />
        </div>
        <div class="active-work-label">
          <q-icon v-if="(depth || 0) > 0" name="subdirectory_arrow_right" size="14px" color="grey-6" class="q-mr-xs" />
          {{ work.label }}
        </div>
        <div v-if="descriptionText" class="active-work-description">{{ descriptionText }}</div>
      </div>
      <div class="active-work-status">
        <StatusBadge :tone="statusTone" :label="statusLabel" class="active-work-badge" />
        <StatusBadge
          v-if="pauseBadge(work)"
          :tone="pauseBadge(work)!.tone"
          :label="$t(pauseBadge(work)!.labelKey)"
          :icon="pauseBadge(work)!.icon"
          class="active-work-badge"
        />
        <WorkRowMenu :work="work" @changed="$emit('changed')" @select="$emit('select', $event)" />
      </div>
    </div>

    <!-- Recursively nested child_work_items -->
    <ActiveWorkNode
      v-for="child in childNodes"
      :key="child.id"
      :work="child"
      :compact="compact"
      :agents="agents"
      :topic-titles="topicTitles"
      :children-map="childrenMap"
      :depth="(depth || 0) + 1"
      @select="$emit('select', $event)"
      @changed="$emit('changed')"
    />
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { AgentAvatar, type AgentSelectionOption } from '@/app/agent'
import { useAgentStore } from '@/app/agent/facade'
import type { Work } from '../types'
import WorkRowMenu from './WorkRowMenu.vue'
import { TopicBadge } from '@/app/topic'
import { StatusBadge, richTextExcerpt } from '@/core/util'
import {
  getWorkOperationalColor,
  getWorkOperationalIcon,
  getWorkStatusTone,
  getWorkDisplayStatus,
  pauseBadge,
  shouldAnimateWorkStatus
} from '../services/workStatusService'

defineOptions({ name: 'ActiveWorkNode' })

const props = defineProps<{
  work: Work
  agents?: Record<number, AgentSelectionOption>
  topicTitles?: Record<string, string>
  childrenMap?: Map<string, Work[]>
  depth?: number
  compact?: boolean
}>()
defineEmits<{ select: [workId: string]; changed: [] }>()

// Direct children from the panel map, indented by depth.
const childNodes = computed<Work[]>(() => props.childrenMap?.get(props.work.id) ?? [])
const rowStyle = computed(() => (props.depth ? { paddingLeft: `${props.depth * 22}px` } : undefined))
const { t, locale } = useI18n()
const agentStore = useAgentStore()

function normalizeText(value: string): string {
  return value.replace(/\s+/g, ' ').trim()
}

function truncate(value: string, maxLength: number): string {
  if (value.length <= maxLength) return value
  return `${value.slice(0, maxLength - 3).trim()}...`
}

function formatDateTime(iso: string | undefined): string {
  if (!iso) return ''
  const d = new Date(iso)
  return d.toLocaleString(locale.value, {
    day: '2-digit',
    month: '2-digit',
    year: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit'
  })
}

function formatEpochSeconds(value: unknown): string {
  const seconds = typeof value === 'number' ? value : Number(value)
  if (!Number.isFinite(seconds) || seconds <= 0) return ''
  return formatDateTime(new Date(seconds * 1000).toISOString())
}

const statusIcon    = computed(() => getWorkOperationalIcon(props.work))
const statusColor   = computed(() => getWorkOperationalColor(props.work))
const statusTone    = computed(() => getWorkStatusTone(getWorkDisplayStatus(props.work)))
const statusLabel   = computed(() => t(`work.status.${getWorkDisplayStatus(props.work)}`))
const isAction      = computed(() => shouldAnimateWorkStatus(props.work))
const timestamp     = computed(() => {
  const messageTime = formatEpochSeconds(props.work.data?.time)
  return messageTime || formatDateTime(props.work.created_at ?? props.work.updated_at)
})
const agent = computed(() => {
  if (props.work.agent_id == null) return null
  return agentStore.agents.find(e => e.id === props.work.agent_id) ?? null
})
const agentOption = computed(() => props.work.agent_id == null ? undefined : props.agents?.[props.work.agent_id])
const agentName = computed(() => {
  if (props.work.agent_id == null) return t('work.list.noAgent')
  if (agentOption.value) return agentOption.value.label
  if (!agent.value) return t('work.list.agentId', { id: props.work.agent_id })
  return `${agent.value.first_name} ${agent.value.last_name}`.trim()
})
const descriptionText = computed(() => {
  const detail = richTextExcerpt(props.work.objective || '')
  return truncate(normalizeText(detail), 220)
})
</script>

<style scoped>
.active-work-node {
  margin-left: 0;
}

.active-work-row {
  display: grid;
  grid-template-columns: 30px 168px minmax(140px, 0.55fr) minmax(260px, 1.45fr) 132px;
  align-items: center;
  gap: 12px;
  min-height: 40px;
  padding: 3px 12px 3px 0;
  border-radius: 4px;
  cursor: pointer;
}

.active-work-row:hover {
  background-color: rgba(0, 0, 0, 0.04);
}

.active-work-row:focus-visible {
  outline: 2px solid var(--q-primary);
  outline-offset: 1px;
}

.active-work-icon {
  width: 30px;
  height: 30px;
  display: flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
}

.active-work-time,
.active-work-agent,
.active-work-label,
.active-work-description,
.active-work-status {
  min-width: 0;
}

.active-work-status {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 4px;
  flex-wrap: wrap;
}

.active-work-time {
  color: #667085;
  font-size: 12px;
  white-space: nowrap;
}

body.body--dark .active-work-time,
body.body--dark .active-work-description {
  color: #98a2b8;
}

body.body--dark .active-work-agent {
  color: #cdd5e0;
}

body.body--dark .active-work-label {
  color: #e3e8f0;
}

.active-work-agent {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  color: #344054;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  user-select: none;
}

.active-work-agent-avatar {
  flex: 0 0 24px;
}

.active-work-agent-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.active-work-main {
  min-width: 0;
}

.active-work-topic-line {
  display: flex;
  min-width: 0;
  margin-bottom: 2px;
}

.active-work-label {
  flex: 0 1 auto;
  color: #101828;
  font-size: 13px;
  font-weight: 600;
  line-height: 1.25;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  user-select: none;
}

.active-work-description {
  margin-top: 2px;
  color: #667085;
  font-size: 12px;
  line-height: 1.25;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  user-select: none;
}

.active-work-badge {
  flex-shrink: 0;
  justify-self: end;
}

.compact { container-type: inline-size; }

@media (min-width: 1024px) {
  .compact > .active-work-row {
    grid-template-columns: 30px 168px minmax(0, 1fr) auto;
  }

  @container (max-width: 450px) {
    .compact > .active-work-row { grid-template-columns: 30px minmax(0, 1fr) auto; gap: 6px; }
    .active-work-main { grid-column: 2; }
    .active-work-status { grid-column: 3; grid-row: 1 / span 2; max-width: 120px; }
    .active-work-time { white-space: normal; }
  }
}

@media (max-width: 1023px) {
  .compact > .active-work-row > .active-work-main { grid-row: 2; }
  .active-work-node {
    margin-bottom: 8px;
  }

  .active-work-row {
    grid-template-columns: 30px 1fr auto;
    gap: 8px;
    align-items: start;
    min-height: 0;
    padding: 10px;
    border: 1px solid #e0e4ea;
    border-radius: 8px;
    background: #fff;
  }

  .active-work-row:hover,
  .active-work-row:focus-visible {
    border-color: var(--q-primary);
    background: rgb(25 118 210 / 4%);
  }

  body.body--dark .active-work-row {
    border-color: #3a3f47;
    background: #1f2329;
  }

  .active-work-time,
  .active-work-agent,
  .active-work-main {
    grid-column: 2;
  }

  .active-work-time {
    grid-row: 1;
  }

  .active-work-agent {
    grid-row: 2;
  }

  .active-work-main {
    grid-row: 3;
  }

  .active-work-status {
    grid-column: 3;
    grid-row: 1 / span 2;
    max-width: 120px;
  }

  .active-work-label,
  .active-work-description {
    white-space: normal;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
  }
}

@media (max-width: 599px) {
  .compact > .active-work-row > .active-work-status { grid-row: 3; }
  .active-work-row {
    grid-template-columns: 24px minmax(0, 1fr);
  }

  .active-work-icon {
    width: 24px;
    height: 24px;
  }

  .active-work-time,
  .active-work-agent,
  .active-work-main,
  .active-work-status {
    grid-column: 2;
  }

  .active-work-time {
    grid-row: 1;
  }

  .active-work-agent {
    grid-row: 2;
  }

  .active-work-main {
    grid-row: 3;
  }

  .active-work-status {
    grid-row: 4;
    justify-content: flex-start;
    max-width: none;
  }
}
</style>
