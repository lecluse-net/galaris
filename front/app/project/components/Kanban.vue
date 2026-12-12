<template>
  <div>
    <q-banner v-if="failed" role="alert">
      {{ t('project.saveError') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="emit('changed')" /></template>
    </q-banner>
    <div class="board">
      <section v-for="column in catalog.statuses.filter(item => isBaseStatus(item.code))" :key="column.id" class="lane rounded-borders q-pa-sm"
        :aria-label="catalogLabel(column)" @dragover.prevent @drop.prevent="drop(column.code)">
        <h2 class="text-subtitle1 text-weight-medium q-ma-xs">{{ catalogLabel(column) }}</h2>
        <q-card v-for="task in tasks.filter(item => statusColumn(item.status) === column.code)" :key="task.id"
          flat bordered class="q-mt-sm" :draggable="task.can_write && !task.has_children && !busy"
          @dragstart="dragged = task" @dragend="dragged = undefined">
          <q-item clickable :href="`/project/${task.id}`" @click="openTask(task.id, $event)">
            <q-item-section>
              <q-item-label class="title">#{{ task.id }} {{ task.title }}</q-item-label>
              <q-item-label v-if="!isBaseStatus(task.status)" caption>{{ statusLabel(task) }}</q-item-label>
              <q-item-label caption>{{ task.owner_label }} · {{ task.progress }}%</q-item-label>
              <q-item-label v-if="task.due_date" caption>{{ t('project.due', { date: dateLabel(task.due_date) }) }}</q-item-label>
            </q-item-section>
          </q-item>
          <div v-for="blocker in blockers(task)" :key="blocker.target_id" class="q-px-md text-caption">
            <q-icon name="warning" color="warning" /> {{ t('project.blocker', { id: blocker.target_id }) }}
          </div>
          <q-card-actions align="right">
            <q-btn v-if="task.has_children" no-caps color="primary" icon="account_tree"
              :label="t('project.children', { id: task.id })" :to="{ path: '/project', query: { parent_id: task.id } }" />
            <q-btn v-else-if="task.can_write" flat dense round color="primary" icon="more_horiz"
              :disable="busy" :aria-label="t('project.change', { id: task.id })">
              <q-menu>
                <q-list role="menu">
                  <q-item v-for="target in catalog.statuses.filter(s => canMove(task, s.code))" :key="target.id"
                    v-close-popup clickable role="menuitem" @click="requestMove(task, target.code)">
                    <q-item-section>{{ catalogLabel(target) }}</q-item-section>
                  </q-item>
                </q-list>
              </q-menu>
            </q-btn>
          </q-card-actions>
        </q-card>
      </section>
    </div>
    <div v-if="!tasks.length" class="text-center q-pa-md">{{ t('project.empty') }}</div>
  </div>
</template>
<script setup lang="ts">
import { useTaskLink } from '../useTaskDialog'
import { onBeforeUnmount, ref, shallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { showConfirmationDialog } from '@/core/util'
import { projectService, type ProjectCatalog, type ProjectTask, type TaskStatus } from '../service'
import { isBaseStatus, statusColumn, useProjectLabels } from '../presentation'

const { tasks, catalog } = defineProps<{ tasks: ProjectTask[]; catalog: ProjectCatalog }>()
const emit = defineEmits<{ changed: [] }>()
const { t } = useI18n()
const openTask = useTaskLink()
const { statusOptionLabel: catalogLabel, statusLabel, dateLabel } = useProjectLabels()
const dragged = shallowRef<ProjectTask>()
const busy = ref(false), failed = ref(false)
const blockers = (task: ProjectTask) => task.relations.filter(r => r.relation_type === 'BLOCKED_BY' && r.status !== 'CLOSED')
function canMove(task: ProjectTask, status: TaskStatus) {
  if (!task.can_write || task.has_children || task.status === status) return false
  if (catalog.statuses.find(item => item.code === status)?.archived_at) return false
  if (status === 'CLOSED') return task.status === 'DONE' && task.can_manage
  return task.status !== 'CLOSED' || status !== 'NEW'
}
function drop(status: TaskStatus) {
  if (dragged.value) requestMove(dragged.value, status)
  dragged.value = undefined
}
let active = true
onBeforeUnmount(() => { active = false })
function requestMove(task: ProjectTask, status: TaskStatus) {
  if (!canMove(task, status)) return
  if (status === 'CLOSED' && blockers(task).length) {
    showConfirmationDialog({ message: t('project.blocked') })
      .onOk(() => { if (active) void move(task, status) })
  } else void move(task, status)
}
async function move(task: ProjectTask, status: TaskStatus) {
  if (busy.value || !canMove(task, status)) return
  busy.value = true
  failed.value = false
  try {
    await projectService.mutate(task.id, 'transition', { status }, crypto.randomUUID(), task.lock_version)
    emit('changed')
  } catch {
    failed.value = true
  } finally {
    busy.value = false
  }
}
</script>
<style scoped>
.board { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 230px), 1fr)); gap: 12px; }
.lane { background: var(--solaire-gray-light); }
.body--dark .lane { background: var(--solaire-gray-dark); }
.title { overflow-wrap: anywhere; }
</style>
