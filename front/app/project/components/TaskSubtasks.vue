<template>
  <section :aria-label="t('project.detail.subtasks')">
    <div class="row no-wrap items-center q-gutter-x-sm">
      <h3 class="text-subtitle1 text-weight-bold q-my-none">{{ t('project.detail.subtasks') }}</h3>
      <template v-if="task.can_write">
        <q-space />
        <TaskSearch compact class="text-caption" :current="task.id" :busy="busy"
          :accept="eligible" @select="emit('move', $event, task)" />
        <q-btn flat round dense color="primary" icon="add" :disable="busy" :aria-label="t('project.newTask')" @click="emit('create')">
          <q-tooltip>{{ t('project.newTask') }}</q-tooltip>
        </q-btn>
      </template>
    </div>
    <q-table v-if="task.subtasks?.length" flat dense wrap-cells row-key="id" :rows="task.subtasks" :columns="columns"
      :pagination="{ rowsPerPage: 50 }" :rows-per-page-options="[10, 20, 50, 100, 500]" :hide-bottom="task.subtasks.length <= 10">
      <template #body-cell-title="scope">
        <q-td :props="scope">
          <a :href="'/project/' + scope.row.id" @click="openTask(scope.row.id, $event)">{{ scope.row.title }}</a>
        </q-td>
      </template>
      <template #body-cell-actions="scope">
        <q-td :props="scope">
          <q-btn v-if="scope.row.can_write" flat round dense icon="link_off" color="primary" :disable="busy"
            :aria-label="t('project.detail.detachChild', { name: scope.row.title })"
            @click="emit('move', { ...scope.row, parent_id: task.id }, null)">
            <q-tooltip>{{ t('project.detail.detachChild', { name: scope.row.title }) }}</q-tooltip>
          </q-btn>
        </q-td>
      </template>
    </q-table>
    <q-btn v-if="(task.subtasks?.length ?? 0) > 10" color="primary" icon="account_tree" :label="t('project.branch', { id: task.id })"
      :to="{ path: '/project', query: { parent_id: task.id } }" />
  </section>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { type QTableColumn } from 'quasar'
import { useI18n } from 'vue-i18n'
import type { ProjectDetail, ProjectTask } from '../service'
import type { Subtask } from '../detailTypes'
import TaskSearch from './TaskSearch.vue'
import { useProjectLabels } from '../presentation'
import { useTaskLink } from '../useTaskDialog'

const { task, busy } = defineProps<{
  task: ProjectDetail; busy: boolean
}>()
const { t } = useI18n()
const { statusLabel } = useProjectLabels()
const idColumnStyle = 'width: 72px; min-width: 72px; max-width: 72px; white-space: nowrap'
const columns = computed<QTableColumn<Subtask>[]>(() => {
  const fields: QTableColumn<Subtask>[] = [
    { name: 'id', field: 'id', label: '#', align: 'center', sortable: true, headerStyle: idColumnStyle, style: idColumnStyle },
    { name: 'title', field: 'title', label: t('project.subject'), align: 'left', sortable: true },
    { name: 'owner', field: 'owner_label', label: t('project.owner'), align: 'left', sortable: true },
    { name: 'status', field: statusLabel, label: t('project.statusFilter'), align: 'left', sortable: true },
    { name: 'progress', field: 'progress', label: t('project.detail.progressLabel'), align: 'right', sortable: true,
      format: value => value + '%' },
  ]
  if (task.can_write && task.subtasks?.some(child => child.can_write)) {
    fields.push({ name: 'actions', field: 'id', label: t('common.actions'), align: 'right' })
  }
  return fields
})
const openTask = useTaskLink()
const emit = defineEmits<{
  create: []
  move: [child: Subtask & { parent_id: number | null }, destination: ProjectTask | null]
}>()

function eligible(child: ProjectTask) {
  return child.can_write && child.parent_id !== task.id && !task.ancestors.some(parent => parent.id === child.id)
}
</script>
