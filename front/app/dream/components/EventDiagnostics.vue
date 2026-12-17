<template>
  <q-btn color="primary" icon="query_stats" :label="label('diagnostics')" :disable="disabled" @click="open = true" />
  <q-dialog v-model="open" :aria-label="label('diagnostics')" @before-show="load(1, 50)" @before-hide="reset">
    <q-card class="galaris-dialog-card event-diagnostics">
      <DialogHeader :title="label('diagnostics')" icon="query_stats">
        <template #actions>
          <q-btn flat round dense icon="refresh" :aria-label="label('reload')" :loading="loading" @click="reload" />
        </template>
      </DialogHeader>
      <q-card-section class="galaris-dialog-body" :aria-busy="loading">
        <q-banner v-if="failed" rounded role="alert" class="text-negative">{{ label('diagnosticsFailed') }}</q-banner>
        <q-linear-progress v-if="loading" indeterminate color="primary" />
        <template v-if="report">
          <div class="text-caption q-mb-sm">
            {{ t('dream.events.measured', { date: new Date(report.measured_at).toLocaleString(locale) }) }}
          </div>
          <div>{{ label('delayHint') }}</div>
          <div class="row q-col-gutter-sm q-my-sm">
            <div v-for="level in priorities" :key="level" class="col-12 col-md-4">
              <q-card flat bordered class="full-height">
                <q-card-section>
                  <strong>{{ label('priority.' + level) }}</strong>
                  <div>{{ delays(report.queue[level]) }}</div>
                  <div v-if="report.queue[level].finished_24h" class="text-caption">{{ outcomes(report.queue[level]) }}</div>
                  <div>{{ t('dream.events.expired', { count: report.queue[level].lease_expirations }) }}</div>
                </q-card-section>
              </q-card>
            </div>
          </div>
          <div>{{ t('dream.events.duplicates', { count: report.duplicates_local }) }}</div>
          <q-expansion-item dense icon="storage" :label="t('dream.events.storage', { size: totalSize })">
            <q-list dense>
              <q-item v-for="(bytes, table) in report.storage_bytes" :key="table">
                <q-item-section>{{ label('tables.' + table) }}</q-item-section>
                <q-item-section side>{{ formatFileSize(bytes, locale) }}</q-item-section>
              </q-item>
            </q-list>
          </q-expansion-item>
          <h3 ref="branches" class="text-subtitle1 text-weight-medium q-mb-sm">
            {{ t('dream.events.branches', { count: report.total }) }}
          </h3>
          <p v-if="!report.items.length">{{ label('noHistory') }}</p>
          <q-list v-else bordered separator class="rounded-borders">
            <q-item v-for="row in report.items" :key="[row.level, row.rule_key, row.event_type, row.source, row.action].join('/')">
              <q-item-section>
                <div class="row items-center">
                  <q-item-label class="text-weight-medium col">{{ row.rule_key }} · {{ label('action.' + row.action) }}</q-item-label>
                  <q-btn flat round dense icon="list_alt" color="primary" :disable="loading"
                    :aria-label="label('branchHistory') + ' ' + row.rule_key + ' ' + row.action" @click="showTrace(row)" />
                </div>
                <q-item-label caption>
                  {{ row.event_type }} · {{ row.source }} · {{ label('priority.' + row.level) }}
                </q-item-label>
                <div class="row q-col-gutter-sm q-mt-xs">
                  <div class="col-12 col-md-6">
                    <div>{{ delays(row.metrics) }}</div>
                    <div v-if="row.metrics.finished_24h">{{ outcomes(row.metrics) }}</div>
                    <div>{{ t('dream.events.rate', { count: row.metrics.completed_5m, total: row.metrics.total }) }}</div>
                  </div>
                  <div class="col-12 col-md-6">
                    <div>{{ t('dream.events.wait', { ready: row.metrics.ready, scheduled: row.metrics.scheduled, paused: row.metrics.suspended }) }}</div>
                    <div :class="{ 'text-weight-medium': row.metrics.errors }">
                      <q-icon v-if="row.metrics.errors" name="error" color="negative" aria-hidden="true" />
                      {{ t('dream.events.work', { running: row.metrics.running, errors: row.metrics.errors, count: row.metrics.retried }) }}
                    </div>
                    <div>{{ t('dream.events.expired', { count: row.metrics.lease_expirations }) }}</div>
                    <div v-if="row.metrics.oldest_ready_seconds != null">
                      {{ t('dream.events.age', { seconds: row.metrics.oldest_ready_seconds }) }}
                    </div>
                  </div>
                </div>
              </q-item-section>
            </q-item>
          </q-list>
          <ListPagination :page="report.page" :page-size="report.page_size" :total="report.total" :loading="loading"
            :label="label('diagnostics')" :page-size-label="label('size')" @update:page="load($event, report.page_size)"
            @update:page-size="load(1, $event)" />
        </template>
      </q-card-section>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed, ref, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useEventPage } from './useEventPage'
import { DialogHeader, formatFileSize, ListPagination } from '@/core/util'
import { eventService, type Diagnostics, type Priority, type TraceScope } from '../services/eventService'

const props = defineProps<{ disabled: boolean }>()
const emit = defineEmits<{ denied: []; trace: [scope: TraceScope] }>()
const { t, locale } = useI18n()
const label = (name: string) => t('dream.events.' + name)
const priorities: Priority[] = ['high', 'normal', 'low']
const open = ref(false)
watch(() => props.disabled, disabled => {
  if (!disabled && open.value) void reload()
})
const { report, loading, failed, load, reset, reload } =
  useEventPage(eventService.diagnostics, () => emit('denied'), useTemplateRef<HTMLElement>('branches'))
const totalSize = computed(() => formatFileSize(
  Object.values(report.value?.storage_bytes ?? {}).reduce((sum, bytes) => sum + bytes, 0), locale.value,
))
type Metrics = Diagnostics['queue'][Priority]
function delays(row: Metrics) {
  return row.finished_24h
    ? t('dream.events.delays', { median: row.p50_ms, p95: row.p95_ms })
    : label('noDelays')
}
function outcomes(row: Metrics) {
  return t('dream.events.outcomes', { count: row.finished_24h, skipped: row.skipped_24h, combined: row.coalesced_24h })
}

function showTrace({ level, rule_key, event_type, action, source }: Diagnostics['items'][number]) {
  emit('trace', { level, rule_key, event_type, action, source })
}
</script>

<style scoped>
.event-diagnostics { width: 960px; max-width: 96vw; overflow-wrap: anywhere; }
</style>
