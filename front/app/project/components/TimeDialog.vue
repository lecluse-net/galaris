<template>
  <q-dialog :model-value="true" :maximized="$q.screen.lt.md" :aria-label="t('project.detail.time')" @hide="emit('close')">
    <q-card class="galaris-dialog-card" style="width: 64rem; max-width: 100vw">
      <DialogHeader :title="t('project.detail.time')" icon="timer" />
      <q-card-section class="galaris-dialog-body">
        <p aria-live="polite">{{ t('project.detail.summary', { own: task.minutes, total: task.total_minutes }) }}</p>
        <q-markup-table flat bordered wrap-cells :dense="$q.screen.lt.md">
          <caption class="absolute" style="clip-path: inset(50%)">{{ t('project.detail.time') }}</caption>
          <thead class="text-left">
            <tr>
              <th scope="col" aria-sort="descending">{{ t('project.detail.date') }} <q-icon name="arrow_downward" /></th>
              <th scope="col">{{ t('project.detail.author') }}</th>
              <th scope="col">{{ t('project.detail.amount') }}</th>
              <th v-if="$q.screen.gt.sm" scope="col">{{ t('project.detail.comment') }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="task.can_write">
              <td :colspan="$q.screen.lt.md ? 3 : 4">
                <q-form @submit="log">
                  <div class="row items-center q-col-gutter-sm">
                    <q-input v-model="spentOn" outlined dense required type="date" stack-label class="col-12 col-md-3"
                      :readonly="busy" :label="t('project.detail.date')" />
                    <q-input v-model.number="amount" class="col-5 col-md-2" autofocus outlined dense required type="number" step="any"
                      min="0" :readonly="busy" :label="t('project.detail.amount')" />
                    <q-select v-model="unit" class="col-7 col-md-2" dense outlined emit-value map-options :options="units"
                      :readonly="busy" :label="t('project.detail.unit')" />
                    <q-input v-model="note" class="col" outlined dense :readonly="busy" :label="t('project.detail.comment')" />
                    <div class="col-auto">
                      <q-btn type="submit" color="primary" icon="add" :disable="!valid || busy"
                        :label="t('project.detail.add')" :aria-label="t('project.detail.log')" />
                    </div>
                  </div>
                  <div v-if="unit === 'days' || amount" class="text-caption q-mt-xs" aria-live="polite">
                    <span v-if="unit === 'days'">{{ t('project.detail.dayLength', { hours: hoursPerDay }) }} · </span>
                    {{ t('project.detail.duration', { minutes }) }}
                  </div>
                  <div v-if="failed" role="alert" class="text-negative">{{ t('project.saveError') }}</div>
                </q-form>
              </td>
            </tr>
            <tr v-for="entry in entries" :key="entry.id">
              <td><time :datetime="entry.spent_on">{{ dateLabel(entry.spent_on) }}</time></td>
              <td>{{ actor(entry.author_user_id, entry.author_agent_id) }}
                <div v-if="$q.screen.lt.md" class="text-caption">{{ entry.comment }}</div>
              </td>
              <td>{{ t('project.detail.duration', { minutes: entry.duration_minutes }) }}</td>
              <td v-if="$q.screen.gt.sm">{{ entry.comment }}</td>
            </tr>
            <tr v-if="!entries.length"><td :colspan="$q.screen.lt.md ? 3 : 4">{{ t('project.detail.noTime') }}</td></tr>
          </tbody>
        </q-markup-table>
      </q-card-section>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { date } from 'quasar'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import type { TaskMutation } from '../detailTypes'

import type { ProjectCatalog, ProjectDetail } from '../service'
import { useProjectLabels, useTaskActor } from '../presentation'

const { task, catalog, busy, mutate } = defineProps<{
  task: ProjectDetail; catalog: ProjectCatalog; busy: boolean; mutate: TaskMutation
}>()
const { dateLabel } = useProjectLabels()
const entries = computed(() => [...task.time_entries].sort((a, b) =>
  b.spent_on.localeCompare(a.spent_on) || b.created_at.localeCompare(a.created_at)))
const actor = useTaskActor(() => catalog.principals)
const emit = defineEmits<{ close: [] }>()
const { t } = useI18n()
const hoursPerDay = 8
const factors = { minutes: 1, hours: 60, days: hoursPerDay * 60 }
const units = computed(() => Object.keys(factors).map(value => ({ value, label: t('project.detail.' + value) })))
const unit = ref<keyof typeof factors>('hours')
const amount = ref<number | null>(null)
const spentOn = ref(date.formatDate(new Date(), 'YYYY-MM-DD')), note = ref(''), failed = ref(false)
const minutes = computed(() => Math.round(Number(amount.value) * factors[unit.value]))
const valid = computed(() => spentOn.value && minutes.value > 0 && minutes.value <= 2147483647)
async function log() {
  if (busy || !valid.value) return
  failed.value = false
  if (await mutate('time', { spent_on: spentOn.value, duration_minutes: minutes.value, comment: note.value })) {
    amount.value = null
    note.value = ''
  } else failed.value = true
}
</script>

<style scoped>
td { overflow-wrap: anywhere; }
</style>
