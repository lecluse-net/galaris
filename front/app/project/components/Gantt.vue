<template>
  <section class="timeline" tabindex="0" :aria-label="t('project.gantt')">
    <div class="labels">
      <a v-for="row in rows" :key="row.task.id" class="label" :href="`/project/${row.task.id}`" @click="openTask(row.task.id, $event)">
        <span class="ellipsis text-primary" :title="row.task.title">#{{ row.task.id }} {{ row.task.title }}</span>
        <span class="text-caption">{{ row.dates }}</span>
        <span v-if="row.conflicts.length" class="text-caption ellipsis" role="alert" :title="row.conflicts.join(', ')">
          <q-icon name="warning" color="warning" /> {{ row.conflicts.join(', ') }}
        </span>
      </a>
    </div>
    <div class="plot">
      <svg :width="width" :height="rows.length * height" aria-hidden="true">
        <defs>
          <marker :id="marker" markerWidth="7" markerHeight="7" refX="6" refY="3" orient="auto">
            <path d="M0 0 L6 3 L0 6 Z" fill="var(--solaire-iris-accent)" />
          </marker>
        </defs>
        <g v-for="row in rows" :key="row.task.id">
          <line x1="0" :x2="width" :y1="row.y + height/2" :y2="row.y + height/2" stroke="var(--solaire-gray-accent)" opacity=".3" />
          <rect v-if="row.task.start_date && row.task.due_date" :x="row.left" :y="row.y - 8"
            :width="row.right - row.left" height="16" rx="4" fill="var(--solaire-blue-accent)" />
          <circle v-else-if="row.task.due_date" :cx="row.right" :cy="row.y" r="7" fill="var(--solaire-blue-accent)" />
        </g>
        <path v-for="arrow in arrows" :key="arrow.key" :d="arrow.path" fill="none" stroke="var(--solaire-iris-accent)"
          stroke-width="2" :marker-end="`url(#${marker})`" />
      </svg>
    </div>
  </section>
</template>
<script setup lang="ts">
import { useTaskLink } from '../useTaskDialog'
import { computed, useId } from 'vue'
import { useI18n } from 'vue-i18n'
import type { ProjectTask } from '../service'
import { useProjectLabels } from '../presentation'

const { tasks } = defineProps<{ tasks: ProjectTask[] }>()
const { t } = useI18n()
const openTask = useTaskLink()
const { dateLabel } = useProjectLabels()
const marker = useId()
const width = 720, height = 88
const rows = computed(() => {
  const dates = tasks.flatMap(task => [task.start_date, task.due_date]).filter((d): d is string => !!d).map(Date.parse)
  const start = Math.min(...dates)
  const span = Math.max(...dates) - start + 86400000
  const x = (date: string | null, end = false) => date ? 24 + (Date.parse(date) - start + (end ? 86400000 : 0)) / span * (width - 48) : 0
  return tasks.map((task, index) => {
    const dates = [task.start_date, task.due_date].filter((d): d is string => !!d).map(dateLabel)
    const conflicts = task.relations.filter(r => r.relation_type === 'FOLLOWS' && r.due_date && task.start_date && r.due_date > task.start_date)
      .map(r => t('project.conflict', { id: r.target_id }))
    const right = x(task.due_date, true)
    return {
      task, y: (index + 0.5) * height, right, left: task.start_date ? Math.min(x(task.start_date), right - 4) : right - 7,
      conflicts, dates: dates.length === 2 ? dates.join(' – ') : dates.length ? t(task.due_date ? 'project.due' : 'project.start', { date: dates[0] }) : t('project.noDates'),
    }
  })
})
const arrows = computed(() => {
  const positions = new Map(rows.value.map(row => [row.task.id, row]))
  return rows.value.flatMap(from => from.task.relations.flatMap(link => {
    const to = positions.get(link.target_id)
    if (link.relation_type !== 'PRECEDES' || !from.task.due_date || !to?.task.due_date) return []
    const middle = from.y + Math.sign(to.y - from.y) * 28
    return [{
      key: `${from.task.id}-${to.task.id}`,
      path: `M${from.right} ${from.y} h14 V${middle} H${to.left - 14} V${to.y} H${to.left}`,
    }]
  }))
})
</script>
<style scoped>
.timeline { display: flex; overflow: auto; }
.labels { flex: 0 0 min(82%, 330px); min-width: 0; }
.label { height: 88px; display: flex; flex-direction: column; justify-content: center; padding: 0 8px; text-decoration: none; color: inherit; }
.plot { flex: none; }
</style>
