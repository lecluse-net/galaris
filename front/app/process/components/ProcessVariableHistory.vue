<template>
  <q-dialog :model-value="true" :aria-label="heading" @update:model-value="emit('close')">
    <q-card class="galaris-dialog-card variable-history-card">
      <DialogHeader :title="heading" :close-label="t('common.close')" :close-popup="false" @close="emit('close')" />
      <q-card-section class="galaris-dialog-body" aria-live="polite">
        <q-linear-progress v-if="busy" indeterminate color="primary" :aria-label="heading" />
        <q-banner v-if="error" role="alert">{{ t('nativeProcesses.variableHistory.error') }}</q-banner>
        <div v-if="!busy && !error && !items.length">{{ t('nativeProcesses.variableHistory.empty') }}</div>
        <q-list separator>
          <q-item v-for="entry in items" :key="entry.id" class="q-px-none">
            <q-item-section>
              <q-item-label>{{ entry.title || t(`nativeProcesses.variableHistory.origin.${entry.origin}`) }}</q-item-label>
              <q-item-label caption>{{ new Date(entry.at).toLocaleString(locale) }}
                <span v-if="entry.iteration != null"> · {{ t('nativeProcesses.variableHistory.iteration', { number: entry.iteration + 1 }) }}</span>
                <span v-if="entry.origin === 'scope'"> · {{ t('nativeProcesses.variableHistory.origin.scope') }}</span>
              </q-item-label>
              <div class="row q-col-gutter-md q-mt-xs">
                <div class="col-12 col-md-6"><strong>{{ t('nativeProcesses.variableHistory.before') }}</strong><pre>{{ display(entry.previous) }}</pre></div>
                <div class="col-12 col-md-6"><strong>{{ t('nativeProcesses.variableHistory.after') }}</strong><pre>{{ display(entry.value) }}</pre></div>
              </div>
              <div v-if="entry.node_key && entry.occurrence_id">
                <q-btn dense color="primary" :label="t('nativeProcesses.variableHistory.openStep')" @click="emit('openStep', entry)" />
              </div>
            </q-item-section>
          </q-item>
        </q-list>
      </q-card-section>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <ProcessDialogClose @close="emit('close')" />
        <q-select v-if="before !== null || size !== 50" :model-value="size" :options="[10, 20, 50, 100, 500]" outlined dense
          :disable="busy" :label="t('nativeProcesses.historyPageSize')" @update:model-value="resize" />
        <q-btn v-if="before !== null || error" color="primary" :loading="busy"
          :label="t(error ? 'nativeProcesses.retry' : 'nativeProcesses.variableHistory.more')" @click="load" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import ProcessDialogClose from './ProcessDialogClose.vue'
import { nativeProcessService as service, type ProcessVariableChange } from '../services/nativeProcessService'

const props = defineProps<{ runId: string; agentId?: number | null; name: string; label: string; formatValue: (value: unknown) => string }>()
const emit = defineEmits<{ close: []; openStep: [entry: ProcessVariableChange] }>()
const { t, locale } = useI18n()
const heading = computed(() => t('nativeProcesses.variableHistory.title', { name: props.label }))
const busy = ref(false), error = ref(false), before = ref<number | null>(null)
const size = ref(50)
const items = shallowRef<ProcessVariableChange[]>([])
const controller = new AbortController()
onBeforeUnmount(() => controller.abort())
onMounted(load)

function display(value: unknown): string {
  return value === null ? t('nativeProcesses.variables.unset') : props.formatValue(value)
}

async function load(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = false
  try {
    const result = await service.variableHistory(props.runId, props.name, props.agentId, before.value, controller.signal, size.value)
    if (controller.signal.aborted) return
    items.value = [...items.value, ...result.items]
    before.value = result.before
  } catch { if (!controller.signal.aborted) error.value = true }
  finally { if (!controller.signal.aborted) busy.value = false }
}

async function resize(pageSize: number): Promise<void> {
  if (busy.value) return
  size.value = pageSize
  before.value = null
  items.value = []
  await load()
}
</script>

<style scoped>
.variable-history-card { width: 760px; max-width: 95vw; }
pre { white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
