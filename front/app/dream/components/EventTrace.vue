<template>
  <q-dialog v-model="open" :aria-label="label('trace')" @before-show="load(1, 50)" @before-hide="reset" @hide="emit('close')">
    <q-card class="galaris-dialog-card event-trace">
      <DialogHeader :title="label('trace')" icon="list_alt">
        <template #actions>
          <q-btn flat round dense icon="refresh" :aria-label="label('reload')" :loading="loading" :disable="busy" @click="reload" />
        </template>
      </DialogHeader>
      <q-card-section class="galaris-dialog-body" :aria-busy="loading || busy">
        <div ref="start" class="text-weight-medium">{{ title }}</div>
        <q-toggle v-if="!('errors_only' in scope)" :model-value="errorsOnly" :disable="loading || busy"
          :label="label('errorsOnly')" @update:model-value="filterErrors" />
        <q-banner v-if="error || failed" rounded role="alert" class="text-negative">{{ label(error || 'failure') }}</q-banner>
        <q-linear-progress v-if="loading || busy" indeterminate color="primary" />
        <EventDeliveryList v-if="report" traced :deliveries="report" :editable="editable" :busy="loading || busy"
          @page="load" @retry="emit('retry', $event)" />
      </q-card-section>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed, ref, useTemplateRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import { eventService, type TraceScope } from '../services/eventService'
import EventDeliveryList from './EventDeliveryList.vue'
import { useEventPage } from './useEventPage'

const props = defineProps<{ scope: TraceScope; editable?: boolean; busy?: boolean; error?: string }>()
const emit = defineEmits<{ close: []; denied: []; retry: [id: string] }>()
const { t } = useI18n()
const label = (name: string) => t('dream.events.' + name)
const open = ref(true)
const errorsOnly = ref(false)
const title = computed(() => {
  const scope = props.scope
  if ('occurrence_id' in scope) return t('dream.events.occurrence', { id: scope.occurrence_id })
  if ('receipt_id' in scope) return t('dream.events.receiptTrace', { id: scope.receipt_id })
  if ('errors_only' in scope) return label('showErrors')
  const rule = scope.rule_key + ' · ' + scope.event_type
  return 'action' in scope
    ? [rule, scope.source, label('priority.' + scope.level), label('action.' + scope.action)].join(' · ')
    : rule
})
const { report, loading, failed, load, reset, reload } = useEventPage(
  (page, size, signal) => eventService.trace(props.scope, errorsOnly.value, page, size, signal),
  () => emit('denied'),
  useTemplateRef<HTMLElement>('start'),
)
function filterErrors(value: boolean) {
  errorsOnly.value = value
  const size = report.value?.page_size ?? 50
  reset()
  void load(1, size)
}
</script>

<style scoped>
.event-trace { width: 840px; max-width: 96vw; overflow-wrap: anywhere; }
</style>
