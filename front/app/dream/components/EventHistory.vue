<template>
  <section class="q-mt-lg">
    <div class="row items-center q-col-gutter-md q-my-sm">
      <h2 class="text-h6 col-12 col-md q-my-none">{{ label('history') }}</h2>
      <div v-if="Object.values(history.queue).some(q => q.errors)">
        <q-btn color="negative" icon="error" :label="label('showErrors')" :disable="busy" @click="emit('trace', { errors_only: true })" />
      </div>
      <div><EventDiagnostics :disabled="busy" @denied="emit('denied')" @trace="emit('trace', $event)" /></div>
    </div>
    <div>{{ t('dream.events.calls', { count: direct.launched, errors: direct.failed }) }}</div>
    <div v-if="direct.samples" class="text-caption">
      {{ t('dream.events.timings', { count: direct.samples, median: direct.p50_us, p95: direct.p95_us }) }}
    </div>
    <div class="row q-col-gutter-md q-my-sm">
      <div v-for="(q, level) in history.queue" :key="level" class="col-12 col-md-4">
        <q-card flat bordered>
          <q-card-section>
            <strong>{{ label('priority.' + level) }}</strong>
            <div>{{ t('dream.events.wait', { ready: q.ready, scheduled: q.scheduled, paused: q.suspended }) }}</div>
            <div>{{ t('dream.events.work', { running: q.running, errors: q.errors, count: q.retried }) }}</div>
            <div>{{ t('dream.events.rate', { count: q.completed_5m, total: q.total }) }}</div>
            <div v-if="q.oldest_ready_seconds != null" class="text-weight-medium">
              {{ t('dream.events.age', { seconds: q.oldest_ready_seconds }) }}
            </div>
          </q-card-section>
        </q-card>
      </div>
    </div>
    <EventDeliveryList :deliveries="history" :editable="editable" :busy="busy" @retry="emit('retry', $event)"
      @page="(page, size) => emit('page', page, size)" @receipt="emit('receipt', $event)" @trace="emit('trace', $event)" />
  </section>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import EventDeliveryList from './EventDeliveryList.vue'
import type { Catalog, History, TraceScope } from '../services/eventService'
import EventDiagnostics from './EventDiagnostics.vue'

defineProps<{ history: History; direct: Catalog['direct']; editable: boolean; busy: boolean }>()
const emit = defineEmits<{ retry: [id: string]; page: [page: number, size: number]; denied: []; receipt: [id: string]; trace: [scope: TraceScope] }>()
const { t } = useI18n()
const label = (name: string) => t('dream.events.' + name)
</script>
