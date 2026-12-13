<template>
  <div class="tracking">
    <div class="controls row items-center no-wrap">
      <q-select class="col" dense outlined emit-value map-options option-value="code"
        :model-value="status" :options="statuses" :option-label="statusOptionLabel"
        :display-value="task ? statusLabel(task) : undefined" :label="t('project.statusFilter')"
        :readonly="task?.has_children" :disable="busy" @update:model-value="transition" />
      <template v-if="task && !task.has_children">
        <q-btn v-if="status === 'CLOSED'" outline class="bg-white" :color="actionColor" :disable="busy" :label="t('project.detail.reopen')" @click="transition('DONE')" />
        <q-btn v-else-if="status !== 'DONE'" outline class="bg-white" :color="actionColor" :disable="busy" :label="t('project.detail.finish')" @click="transition('DONE')" />
        <q-btn v-else-if="task.can_manage" outline class="bg-white" :color="actionColor" :disable="busy" :label="t('project.detail.close')" @click="transition('CLOSED')" />
      </template>
    </div>
    <div class="controls row items-center">
      <div class="col" :class="$q.screen.lt.md ? 'q-pl-lg' : 'q-pl-sm'">
        <div class="row items-center justify-between text-caption">
          <span class="progress-label">{{ t('project.detail.progressLabel') }}</span>
          <strong>{{ progress }}%</strong>
        </div>
        <q-slider v-model="progress" dense :min="0" :max="100" :step="1" :disable="busy"
          :readonly="task?.has_children || status === 'CLOSED'" :aria-label="t('project.detail.progress')"
          :aria-valuetext="progress + '%'" @change="applyProgress" />
      </div>
      <q-btn v-if="task" outline :color="$q.dark.isActive ? 'solaire-orange' : 'warning'" class="bg-white solaire-warning-action" no-caps :disable="busy" @click="emit('time')"
        :aria-label="t('project.detail.time') + ' · ' + t('project.detail.duration', { minutes: task.minutes })">
        <q-icon name="timer" class="q-mr-xs" />
        <span class="time-label">{{ t('project.detail.time') }} ·&nbsp;</span>{{ t('project.detail.duration', { minutes: task.minutes }) }}
      </q-btn>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { showConfirmationDialog } from '@/core/util'
import type { ProjectCatalog, ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'
import { statusColumn, useProjectLabels } from '../presentation'

const { task, catalog, busy, mutate } = defineProps<{
  task?: ProjectDetail; catalog: ProjectCatalog; busy: boolean; mutate: TaskMutation
}>()
const emit = defineEmits<{ time: [] }>()
const { t } = useI18n()
const $q = useQuasar()
const actionColor = computed(() => $q.dark.isActive ? 'solaire-green' : 'solaire-iris')
const { statusLabel, statusOptionLabel } = useProjectLabels()
const initialStatus = ref('NEW')
const status = computed(() => task?.status ?? initialStatus.value)
const progress = ref(task?.progress ?? 0)
watch(() => task, updated => { if (updated) progress.value = updated.progress })
const statuses = computed(() => catalog.statuses.filter(item => !item.archived_at
  && (item.code !== 'CLOSED' || !task || task.can_manage || status.value === 'CLOSED')))

function transition(next: string) {
  if (busy || task?.has_children || next === status.value) return
  if (!task) {
    initialStatus.value = next
    progress.value = next === 'NEW' ? 0 : next === 'DONE' || next === 'CLOSED' ? 100 : Math.min(progress.value, 99)
    return
  }
  const snapshot = task
  if (next === 'CLOSED' && task.relations.some(link => link.relation_type === 'BLOCKED_BY' && link.status !== 'CLOSED')) {
    showConfirmationDialog({ message: t('project.blocked') }).onOk(() => {
      if (task === snapshot) void mutate('transition', { status: next })
    })
  } else void mutate('transition', { status: next })
}
function applyProgress(value: number) {
  if (busy || task?.has_children || status.value === 'CLOSED' || value === task?.progress) return
  const next = value === 100 ? 'DONE' : statusColumn(status.value) === 'IN_PROGRESS' ? status.value : 'IN_PROGRESS'
  if (task) void mutate('transition', { status: next, progress: value })
  else initialStatus.value = next
}
function creationFields() {
  return { status: status.value, progress: progress.value }
}
defineExpose({ creationFields })
</script>

<style scoped>
.tracking { container-type: inline-size; }
.controls { gap: 12px; }
.controls + .controls { margin-top: 8px; }
.controls > .col { min-width: 70px; }
@container (max-width: 440px) {
  .time-label { display: none; }
  .controls { gap: 8px; }
}
@container (max-width: 360px) {
  .progress-label { display: none; }
}
</style>
