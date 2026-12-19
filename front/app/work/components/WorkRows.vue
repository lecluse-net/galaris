<template>
  <ActiveWorkNode
    v-for="work in rootWorkItems"
    :key="work.id"
    :work="work"
    :agents="agents"
    :topic-titles="topicTitles"
    :compact="compact"
    :children-map="childrenByParent"
    @select="$emit('select', $event)"
    @changed="$emit('changed')"
  />
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { AgentSelectionOption } from '@/app/agent'
import type { Work } from '../types'
import ActiveWorkNode from './ActiveWorkNode.vue'

const props = defineProps<{
  works: Work[]
  agents?: Record<number, AgentSelectionOption>
  topicTitles?: Record<string, string>
  compact?: boolean
}>()
defineEmits<{ select: [workId: string]; changed: [] }>()

function displayedAt(work: Work): number {
  const messageSeconds = Number(work.data?.time)
  if (Number.isFinite(messageSeconds) && messageSeconds > 0) {
    return messageSeconds * 1000
  }
  const timestamp = Date.parse(work.created_at ?? '')
  return Number.isFinite(timestamp) ? timestamp : 0
}

function compareByDisplayedDate(left: Work, right: Work, direction: 1 | -1): number {
  const dateOrder = (displayedAt(left) - displayedAt(right)) * direction
  if (dateOrder !== 0) return dateOrder
  return left.id.localeCompare(right.id) * direction
}

// Build the best-effort tree from the loaded page, grouping children by parent and
// rendering as roots only work_items without a loaded parent. This keeps orphaned
// children visible when their parent is outside the current page.
const childrenByParent = computed(() => {
  const map = new Map<string, Work[]>()
  for (const t of props.works) {
    if (t.parent_id) {
      const arr = map.get(t.parent_id)
      if (arr) arr.push(t)
      else map.set(t.parent_id, [t])
    }
  }
  // Child work items are read chronologically, from the oldest to the newest.
  for (const children of map.values()) {
    children.sort((left, right) => compareByDisplayedDate(left, right, 1))
  }
  return map
})
const rootWorkItems = computed(() => {
  return buildRootWorkItems(props.works)
})


function buildRootWorkItems(work_items: Work[]): Work[] {
  const ids = new Set(work_items.map(work => work.id))
  return work_items
    .filter(work => !work.parent_id || !ids.has(work.parent_id))
    .sort((left, right) => compareByDisplayedDate(left, right, -1))
}
</script>
