<template>
  <section :aria-label="t('project.detail.related')">
    <div class="row no-wrap items-center q-gutter-x-sm">
      <h3 class="text-subtitle1 text-weight-bold q-my-none">{{ t('project.detail.related') }}</h3>
      <template v-if="task.can_write">
        <q-space />
        <q-select v-model="relation" class="col-shrink text-caption" borderless dense emit-value map-options
          :aria-label="t('project.detail.relation')" :options="relationTypes.map(value => ({ value, label: t('project.relation.' + value) }))" />
        <TaskSearch :key="relation" compact class="text-caption" :current="task.id" :busy="busy"
          :accept="eligible" @select="mutate('link', { target_id: $event.id, relation_type: relation })" />
        <q-btn flat round dense color="primary" icon="add" :disable="busy" :aria-label="t('project.newTask')" @click="emit('create', relation)">
          <q-tooltip>{{ t('project.newTask') }}</q-tooltip>
        </q-btn>
      </template>
    </div>
    <q-table v-if="rows.length" flat dense wrap-cells row-key="key" :rows="rows" :columns="columns"
      :pagination="{ rowsPerPage: 50 }" :rows-per-page-options="[10, 20, 50, 100, 500]" :hide-bottom="rows.length <= 10">
      <template #body-cell-title="scope">
        <q-td :props="scope">
          <a :href="'/project/' + scope.row.id" @click="openTask(scope.row.id, $event)">{{ scope.row.title }}</a>
        </q-td>
      </template>
      <template #body-cell-actions="scope">
        <q-td :props="scope">
          <q-btn flat round dense icon="link_off" color="negative" :disable="busy"
            :aria-label="t('project.detail.unlink', { name: scope.row.title })" @click="remove(scope.row)" />
        </q-td>
      </template>
    </q-table>
  </section>
</template>

<script setup lang="ts">
import { useTaskLink } from '../useTaskDialog'
import { computed, ref } from 'vue'
import type { QTableColumn } from 'quasar'
import { useI18n } from 'vue-i18n'
import { showConfirmationDialog } from '@/core/util'
import TaskSearch from './TaskSearch.vue'
import type { ProjectDetail, ProjectTask } from '../service'
import { relationTypes, type TaskMutation, type RelationType } from '../detailTypes'

const { task, busy, mutate } = defineProps<{ task: ProjectDetail; busy: boolean; mutate: TaskMutation }>()
const { t } = useI18n()
const openTask = useTaskLink()
const emit = defineEmits<{ create: [relation: RelationType] }>()
const relation = ref<RelationType>('RELATED')

const rows = computed(() => task.relations.map(link => ({
  key: link.relation_type + link.target_id, id: link.target_id, title: link.title,
  type: t('project.relation.' + link.relation_type), relation: link.relation_type,
})))
type LinkRow = typeof rows.value[number]
const idColumnStyle = 'width: 72px; min-width: 72px; max-width: 72px; white-space: nowrap'
const columns = computed<QTableColumn<LinkRow>[]>(() => {
  const fields: QTableColumn<LinkRow>[] = [
    { name: 'id', field: 'id', label: '#', align: 'center', sortable: true, headerStyle: idColumnStyle, style: idColumnStyle },
    { name: 'title', field: 'title', label: t('project.subject'), align: 'left', sortable: true },
    { name: 'type', field: 'type', label: t('project.detail.relation'), align: 'left', sortable: true },
  ]
  if (task.can_write) fields.push({ name: 'actions', field: 'key', label: t('common.actions'), align: 'right' })
  return fields
})

function eligible(candidate: ProjectTask) {
  return candidate.can_write && !task.relations.some(link => link.target_id === candidate.id && link.relation_type === relation.value)
}

function remove(row: LinkRow) {
  showConfirmationDialog({ message: t('project.detail.unlink', { name: row.title }), color: 'negative' })
    .onOk(() => {
      void mutate('unlink', { target_id: row.id, relation_type: row.relation })
    })
}
</script>
