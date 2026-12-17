<template>
  <p v-if="!deliveries.items.length">{{ label('noHistory') }}</p>
  <q-list v-else bordered separator class="rounded-borders">
    <q-item v-for="item in deliveries.items" :key="item.id">
      <q-item-section>
        <q-item-label>
          <StatusBadge :tone="item.status === 'error' ? 'error' : item.status === 'success' ? 'success' : 'neutral'"
            :label="label(item.suspended ? 'paused' : 'status.' + item.status)" />
          {{ item.rule_key }} · {{ label('action.' + item.action) }}
        </q-item-label>
        <q-item-label>{{ item.source }} · {{ item.event_type }} · {{ label('priority.' + item.level) }}</q-item-label>
        <q-item-label caption>
          {{ t('dream.events.attempts', { count: item.attempts, revision: item.ruleset_id, date: format(item.updated_at) }) }}
          <template v-if="item.reason"> · {{ reasonLabel(item.reason) }}</template>
          <template v-if="item.lease_expirations"> · {{ t('dream.events.expired', { count: item.lease_expirations }) }}</template>
        </q-item-label>
        <q-item-label caption>{{ t('dream.events.occurrence', { id: item.occurrence_id }) }}</q-item-label>
        <q-item-label v-if="item.status === 'retry'" caption>{{ t('dream.events.next', { date: format(item.available_at) }) }}</q-item-label>
        <template v-if="traced">
          <q-item-label v-if="item.original" class="q-mt-sm">
            {{ label('original') }} · {{ item.original.source ?? label('allSources') }}
            <template v-if="item.original.connection_id"> · {{ t('dream.events.account', { id: item.original.connection_id }) }}</template>
            <div>{{ item.original.actions.map(a => label('action.' + a)).join(' · ') }}</div>
          </q-item-label>
          <q-item-label v-else caption>{{ label('missingOriginal') }}</q-item-label>
        </template>
      </q-item-section>
      <q-item-section v-if="!traced || (editable && item.status === 'error')" side>
        <q-btn v-if="!traced" flat round icon="list_alt" color="primary" :disable="busy"
          :aria-label="label('occurrenceHistory') + ' ' + item.rule_key + ' ' + item.action"
          @click="emit('trace', { occurrence_id: item.occurrence_id })" />
        <q-btn v-if="!traced && item.dream_receipt_id" flat round icon="receipt_long" color="primary" :disable="busy"
          :aria-label="label('openReceipt') + ' ' + item.rule_key + ' ' + item.action"
          @click="emit('receipt', item.dream_receipt_id)" />
        <q-btn v-if="editable && item.status === 'error'" flat round icon="replay" color="primary" :disable="busy"
          :aria-label="label('retry') + ' ' + item.rule_key + ' ' + item.action" @click="confirmRetry(item.id)" />
      </q-item-section>
    </q-item>
  </q-list>
  <ListPagination :page="deliveries.page" :page-size="deliveries.page_size" :total="deliveries.total" :loading="busy"
    :label="label('history')" :page-size-label="label('size')" @update:page="emit('page', $event, deliveries.page_size)"
    @update:page-size="emit('page', 1, $event)" />
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { ListPagination, showConfirmationDialog, StatusBadge } from '@/core/util'
import type { Delivery, History, TraceScope, TracedDelivery } from '../services/eventService'

type DeliveryPage = Pick<History, 'page' | 'page_size' | 'total'> & {
  items: Array<Delivery & Partial<Pick<TracedDelivery, 'original'>>>
}
const props = defineProps<{ deliveries: DeliveryPage; editable: boolean; busy: boolean; traced?: boolean }>()
const emit = defineEmits<{
  retry: [id: string]; page: [page: number, size: number]; receipt: [id: string]; trace: [scope: TraceScope]
}>()
const { t, te, locale } = useI18n()
const label = (name: string) => t('dream.events.' + name)
const reasonLabel = (reason: string) => te('dream.events.reason.' + reason)
  ? label('reason.' + reason) : label('reason.unknown')
const format = (date: string) => new Date(date).toLocaleString(locale.value)

function confirmRetry(id: string) {
  showConfirmationDialog({ title: label('retry'), message: label('retryHint'), cancel: true, ok: { label: label('retry'), outline: false } })
    .onOk(() => {
      if (props.editable && !props.busy && props.deliveries.items.some(item => item.id === id && item.status === 'error')) {
        emit('retry', id)
      }
    })
}
</script>
