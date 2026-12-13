<template>
  <q-markup-table flat bordered separator="cell" :dense="$q.screen.lt.md" class="tasks" :aria-label="t('project.cards.tasks')">
    <thead class="text-left">
      <tr>
        <th class="text-right" scope="col">#</th>
        <template v-if="$q.screen.gt.sm">
          <th scope="col">{{ t('project.trackerFilter') }}</th>
          <th scope="col">{{ t('project.statusFilter') }}</th>
          <th scope="col">{{ t('project.priorityFilter') }}</th>
        </template>
        <th scope="col" class="subject">{{ t('project.subject') }}</th>
        <template v-if="$q.screen.gt.sm">
          <th scope="col">{{ t('project.owner') }}</th>
          <th scope="col">{{ t('project.modified') }}</th>
        </template>
        <th scope="col" :aria-label="t('project.view')" />
      </tr>
    </thead>
    <tbody>
      <template v-for="task in tasks" :key="task.id">
        <tr class="cursor-pointer" @click="openTask(task.id, $event)">
          <td class="text-right">
            <q-btn v-if="task.has_children" round flat dense color="primary"
              :aria-label="t(expanded.has(task.id) ? 'project.collapse' : 'project.expand', { id: task.id })"
              :aria-expanded="expanded.has(task.id)" :icon="expanded.has(task.id) ? 'expand_more' : 'chevron_right'"
              @click.stop="expanded.has(task.id) ? expanded.delete(task.id) : expanded.add(task.id)" />
            <a class="text-primary" :href="'/project/' + task.id" @click.stop="openTask(task.id, $event)">{{ task.id }}</a>
          </td>
          <template v-if="$q.screen.gt.sm">
            <td>{{ types.get(task.tracker_id) }}</td>
            <td class="status">{{ statusLabel(task) }}</td>
            <td>{{ priorityLabel(task.priority) }}</td>
          </template>
          <td class="subject">
            <a class="text-weight-medium" :href="'/project/' + task.id" @click.stop="openTask(task.id, $event)">{{ task.title }}</a>
            <div v-if="$q.screen.lt.md" class="text-caption">
              {{ types.get(task.tracker_id) }} · {{ statusLabel(task) }} · {{ priorityLabel(task.priority) }} · {{ task.owner_label }}
            </div>
            <div v-if="task.due_date" class="text-caption">{{ t('project.due', { date: dateLabel(task.due_date) }) }}</div>
          </td>
          <template v-if="$q.screen.gt.sm">
            <td class="owner">{{ task.owner_label }}</td>
            <td><time :datetime="task.updated_at || task.created_at">{{ formatted.format(new Date(task.updated_at || task.created_at)) }}</time></td>
          </template>
          <td class="text-right">
            <q-btn v-if="task.has_children" flat dense round color="primary" icon="account_tree"
              :aria-label="t('project.branch', { id: task.id })" :to="{ path: '/project', query: { parent_id: task.id } }" @click.stop>
              <q-tooltip>{{ t('project.branch', { id: task.id }) }}</q-tooltip>
            </q-btn>
            <q-btn flat dense round color="primary" :icon="task.can_write ? 'edit' : 'visibility'"
              :aria-label="t('project.cards.task') + ' #' + task.id" @click.stop="openTask(task.id)" />
          </td>
        </tr>
        <tr v-if="expanded.has(task.id)">
          <td :colspan="$q.screen.lt.md ? 3 : 8" class="branch">
            <TaskChildren :project-id="projectId" :parent-id="task.id" :trackers="trackers" />
          </td>
        </tr>
      </template>
    </tbody>
  </q-markup-table>
</template>
<script setup lang="ts">
import { useTaskLink } from '../useTaskDialog'
import { computed, defineAsyncComponent, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useProjectLabels } from '../presentation'
import type { CatalogItem, ProjectTask } from '../service'

const { trackers } = defineProps<{ tasks: ProjectTask[]; projectId?: number; trackers: CatalogItem[] }>()
const TaskChildren = defineAsyncComponent(() => import('./TaskChildren.vue'))
const { t, locale } = useI18n()
const openTask = useTaskLink()
const { catalogLabel, statusLabel, priorityLabel, dateLabel } = useProjectLabels()
const types = computed(() => new Map(trackers.map(item => [item.id, catalogLabel(item)])))
const formatted = computed(() => new Intl.DateTimeFormat(locale.value, { dateStyle: 'short', timeStyle: 'short' }))
const expanded = ref(new Set<number>())
</script>
<style scoped>
.tasks .subject { width: 100%; white-space: normal; overflow-wrap: anywhere; }
.tasks .owner { white-space: normal; min-width: 7rem; overflow-wrap: anywhere; }
.tasks .status { min-width: 6rem; max-width: 10rem; white-space: normal; overflow-wrap: anywhere; }
.tasks .branch { padding: 0 0 0 12px; white-space: normal; }
.tasks a { color: inherit; text-decoration: none; }
.tasks a:hover { text-decoration: underline; }
</style>
