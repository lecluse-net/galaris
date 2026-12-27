<template>
  <q-dialog :model-value="true" :aria-label="t('nativeProcesses.simulation.runTests')" @update:model-value="emit('close')">
    <q-card class="galaris-dialog-card regression-card">
      <DialogHeader :title="t('nativeProcesses.simulation.runTests')" :close-label="t('common.close')"
        :close-popup="false" @close="emit('close')" />
      <q-card-section class="galaris-dialog-body" aria-live="polite">
        <q-linear-progress v-if="busy" indeterminate color="primary" :aria-label="t('nativeProcesses.simulation.runTests')" />
        <q-banner v-if="error" role="alert">{{ t('nativeProcesses.simulation.testError') }}</q-banner>
        <div v-if="!busy && !error && !results.length">{{ t('nativeProcesses.simulation.noTests') }}</div>
        <q-list separator>
          <q-expansion-item v-for="(item, index) in results" :key="index" :label="item.title" :caption="item.message"
            :icon="item.passed ? 'check_circle' : 'warning'">
            <div v-if="item.result" class="q-pa-sm">
              <ProcessSimulationDifference v-if="item.result.difference" :difference="item.result.difference" />
              <div v-if="item.result.draft.error">{{ item.result.draft.error }}</div>
              <div>{{ t(item.result.draft.error_code ? 'nativeProcesses.simulation.expectedResult' : 'nativeProcesses.simulation.expectedOutput') }}</div>
              <pre>{{ JSON.stringify(item.expected, null, 2) }}</pre>
              <div>{{ t('nativeProcesses.simulation.outputs') }}</div>
              <pre>{{ JSON.stringify(item.result.draft.output, null, 2) }}</pre>
            </div>
          </q-expansion-item>
        </q-list>
      </q-card-section>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <ProcessDialogClose @close="emit('close')" />
        <q-btn v-if="error" color="primary" :label="t('nativeProcesses.retry')" :disable="busy" @click="run" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import { processCampaignService as lab } from '@/core/util/composition/processSimulationLab'
import ProcessDialogClose from './ProcessDialogClose.vue'
import ProcessSimulationDifference from './ProcessSimulationDifference.vue'
import { nativeProcessService as service, type BpmnGraph, type DefinitionRevisionContext, type ProcessSimulation } from '../services/nativeProcessService'

const props = defineProps<{ graph: BpmnGraph; definition: DefinitionRevisionContext }>()
const emit = defineEmits<{ close: []; finished: [failures: number] }>()
const { t } = useI18n()
const results = shallowRef<{ title: string; passed: boolean; message: string; expected?: unknown; result?: ProcessSimulation }[]>([])
const busy = ref(false), error = ref(false)
const controller = new AbortController()
onBeforeUnmount(() => controller.abort())
onMounted(run)

async function run(): Promise<void> {
  if (busy.value) return
  const signal = controller.signal
  busy.value = true
  error.value = false
  results.value = []
  const encountered = new Set<string>()
  try {
    for (let page = 1; ; page++) {
      const list = await lab.editorTests(props.definition.code, page, signal)
      for (const dataset of list.items) {
        if (encountered.has(dataset.id)) continue
        encountered.add(dataset.id)
        try {
          const cases = await lab.editorCases(dataset.id, signal)
          for (const [index, test] of cases.entries()) {
            const title = cases.length === 1 ? dataset.title : `${dataset.title} · ${t('nativeProcesses.simulation.caseNumber', { number: index + 1 })}`
            try {
              const result = await service.simulate({ graph: props.graph, definition: props.definition,
                input: test.input, responses: test.responses, events: test.simulation_context.events,
                start_event_id: test.simulation_context.start_event_id ?? undefined, expected: test.expected,
                expected_error: test.simulation_context.expected_error }, signal)
              const passed = result.draft.exact_check === true
              if (signal.aborted) return
              results.value = [...results.value, { title, passed, result, expected: test.simulation_context.expected_error ?? test.expected,
                message: t(passed ? 'nativeProcesses.simulation.matches' : 'nativeProcesses.simulation.mismatch') }]
            } catch {
              if (signal.aborted) return
              results.value = [...results.value, { title, passed: false, message: t('nativeProcesses.simulation.testError') }]
            }
          }
        } catch {
          if (signal.aborted) return
          results.value = [...results.value, { title: dataset.title, passed: false, message: t('nativeProcesses.simulation.testError') }]
        }
      }
      if (page * 50 >= list.total || !list.items.length) break
    }
    emit('finished', results.value.filter(item => !item.passed).length)
  } catch {
    if (!signal.aborted) { error.value = true; emit('finished', Math.max(1, results.value.filter(item => !item.passed).length)) }
  } finally {
    if (!signal.aborted) busy.value = false
  }
}
</script>

<style scoped>
.regression-card { width: 850px; max-width: 95vw; }
pre { white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
