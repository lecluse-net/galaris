<template>
  <q-dialog :model-value="true" :aria-label="t('nativeProcesses.simulation.action')" @update:model-value="emit('close')">
    <q-card class="galaris-dialog-card simulation-card">
      <DialogHeader :title="t('nativeProcesses.simulation.action')" :close-label="t('common.close')"
        :close-popup="false" @close="emit('close')" />
      <q-form class="galaris-dialog-form" @submit="submit">
        <q-card-section class="galaris-dialog-body">
          <ProcessSimulationFixtures :agent-id="agentId" :process-title="processTitle" :process-code="definition?.code" :busy="busy" :candidate="lastCase"
            :comparison="outcome" @loaded="loadCase" @working="fixtureWorking = $event" />
          <q-select v-if="starts.length > 1" v-model="start" :options="starts" emit-value map-options outlined dense
            :disable="formBusy" class="q-mb-md" :label="t('nativeProcesses.simulation.start')" />
          <h3 v-if="inputs.length" class="text-subtitle1 q-mt-none">{{ t('nativeProcesses.simulation.inputs') }}</h3>
          <ProcessSimulationValues v-model="input" :variables="inputs" :busy="formBusy" />
          <q-expansion-item v-if="eventSteps.length" icon="alt_route" :label="t('nativeProcesses.simulation.exceptionalEvents')"
            :default-opened="Object.keys(events).length > 0">
            <q-select v-for="step in eventSteps" :key="step.node" :label="step.title" :options="choicesFor(step)" option-label="label"
              :model-value="choicesFor(step).find(choice => sameEvent(choice.value, events[step.node])) ?? null"
              outlined dense clearable class="q-mb-sm" :disable="formBusy" @update:model-value="setEvent(step.node, $event?.value)" />
          </q-expansion-item>
          <div v-for="request in requests" v-show="!Object.hasOwn(events, request.node)" :key="request.node" class="q-mb-md">
            <h3 class="text-subtitle1">{{ t('nativeProcesses.simulation.response', { title: request.title }) }}</h3>
            <ProcessSimulationValues :model-value="responses[request.node] ?? {}" :variables="request.variables" :busy="formBusy"
              @update:model-value="value => responses[request.node] = value" />
            <q-checkbox v-if="!request.variables.length" :model-value="request.node in responses" :disable="formBusy"
              :label="t('nativeProcesses.simulation.acknowledge')" @update:model-value="value => acknowledge(request.node, value)" />
          </div>
          <q-banner v-if="error" role="alert">{{ error }}</q-banner>
          <ProcessSimulationDifference v-if="outcome?.difference" :difference="outcome.difference" />
          <div v-if="comparison.length" class="row q-col-gutter-md" aria-live="polite">
            <section v-for="{ label, result } in comparison" :key="label" class="col-12 col-md">
              <h3 class="text-subtitle1">{{ label }}</h3>
              <div v-if="result.request">{{ t('nativeProcesses.simulation.response', { title: result.request.title }) }}</div>
              <div v-else-if="result.error" class="text-negative">{{ result.error }}</div>
              <div v-if="result.exact_check !== undefined" :class="result.exact_check ? 'text-positive' : 'text-negative'">
                {{ t(loadedCase?.simulation_context.expected_error
                  ? (result.exact_check ? 'nativeProcesses.simulation.errorMatches' : 'nativeProcesses.simulation.errorMismatch')
                  : (result.exact_check ? 'nativeProcesses.simulation.matches' : 'nativeProcesses.simulation.mismatch')) }}
              </div>
              <ol v-if="result.steps.length" class="q-pl-lg">
                <li v-for="(step, index) in result.steps" :key="index">{{ step.title }}</li>
              </ol>
              <template v-if="result.output !== null">
                <h4 class="text-subtitle2 q-mb-sm">{{ t('nativeProcesses.simulation.outputs') }}</h4>
                <pre class="simulation-output">{{ JSON.stringify(result.output, null, 2) }}</pre>
              </template>
            </section>
          </div>
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <ProcessDialogClose @close="emit('close')" />
          <q-btn type="submit" color="primary" :loading="busy" :disable="fixtureWorking" :label="t('nativeProcesses.simulation.action')" />
        </q-card-actions>
      </q-form>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { isAxiosError } from 'axios'
import { DialogHeader } from '@/core/util'
import type { EditorSimulationCase, SimulationEvent } from '@/core/util/composition/processSimulationLab'
import ProcessDialogClose from './ProcessDialogClose.vue'
import ProcessSimulationDifference from './ProcessSimulationDifference.vue'
import ProcessSimulationFixtures from './ProcessSimulationFixtures.vue'
import ProcessSimulationValues from './ProcessSimulationValues.vue'
import { nativeProcessService as service, type BpmnGraph, type DefinitionRevisionContext, type ProcessSimulation,
  type ProcessSimulationRequest, type ProcessSimulationStep, type ProcessVariable } from '../services/nativeProcessService'
import { integerReferenceTypes } from '../variableTypes'

const props = defineProps<{ graph: BpmnGraph; definition?: DefinitionRevisionContext; agentId: number | null; processTitle: string }>()
const emit = defineEmits<{ close: [] }>()
const { t } = useI18n()
const starts = props.graph.nodes.filter(node => node.kind === 'start' && !node.start_event)
  .map(node => ({ label: node.title || node.id, value: node.id }))
const start = ref(starts[0]?.value)
const inputs = computed(() => {
  const names = props.graph.nodes.find(node => node.id === start.value)?.inputs ?? []
  return (props.graph.variables ?? []).filter(variable => names.includes(variable.name))
})
const input = ref<Record<string, string | null>>(Object.create(null) as Record<string, string | null>)
const responses = ref<Record<string, Record<string, string | null>>>(Object.create(null) as Record<string, Record<string, string | null>>)
const requests = shallowRef<ProcessSimulationRequest[]>([])
const eventSteps = shallowRef<ProcessSimulationStep[]>([])
const events = shallowRef<Record<string, SimulationEvent>>({})
const outcome = shallowRef<ProcessSimulation | null>(null)
const loadedCase = shallowRef<EditorSimulationCase | null>(null)
const lastCase = shallowRef<EditorSimulationCase | null>(null)
const busy = ref(false)
const fixtureWorking = ref(false)
const formBusy = computed(() => busy.value || fixtureWorking.value)
const error = ref('')
const controller = new AbortController()
onBeforeUnmount(() => controller.abort())
watch(start, () => {
  input.value = Object.create(null) as Record<string, string | null>
  responses.value = Object.create(null) as Record<string, Record<string, string | null>>
  requests.value = []
  eventSteps.value = []
  events.value = {}
  outcome.value = null
  loadedCase.value = null
  error.value = ''
}, { flush: 'sync' })
watch([input, responses, events], () => { lastCase.value = null; outcome.value = null }, { deep: true, flush: 'sync' })
const comparison = computed(() => outcome.value === null ? [] : [
  ...(outcome.value.saved ? [{ label: t('nativeProcesses.simulation.saved'), result: outcome.value.saved }] : []),
  { label: t('nativeProcesses.simulation.draft'), result: outcome.value.draft },
])

function acknowledge(node: string, value: boolean): void {
  if (value) responses.value[node] = {}
  else delete responses.value[node]
}

function sameEvent(a: SimulationEvent, b: SimulationEvent | undefined): boolean {
  return a.kind === b?.kind && (a.boundary_id ?? null) === (b?.boundary_id ?? null)
}

function choicesFor(step: ProcessSimulationStep) {
  return (step.events ?? []).map(event => ({ label: t(`nativeProcesses.simulation.events.${event.kind}`, { title: event.title }),
    value: { kind: event.kind, ...(event.boundary_id ? { boundary_id: event.boundary_id } : {}) } }))
}

function setEvent(node: string, event?: SimulationEvent): void {
  if (event) {
    events.value = { ...events.value, [node]: event }
    return
  }
  const next = { ...events.value }
  delete next[node]
  events.value = next
}

function formValues(raw: Record<string, unknown>): Record<string, string | null> {
  return Object.fromEntries(Object.entries(raw).map(([name, value]) =>
    [name, value === null || typeof value === 'string' ? value : JSON.stringify(value)]))
}

async function loadCase(test: EditorSimulationCase): Promise<void> {
  if (busy.value) return
  const event = test.simulation_context.start_event_id
  if (event && !starts.some(option => option.value === event)) {
    error.value = t('nativeProcesses.simulation.missingStart')
    return
  }
  if (event) start.value = event
  loadedCase.value = test
  input.value = formValues(test.input)
  responses.value = Object.fromEntries(Object.entries(test.responses).map(([name, values]) => [name, formValues(values)]))
  events.value = test.simulation_context.events ?? {}
  requests.value = []
  eventSteps.value = []
  await run(test)
}

async function submit(): Promise<void> {
  if (!fixtureWorking.value) await run()
}

function parse(fields: ProcessVariable[], values: Record<string, string | null>): Record<string, unknown> {
  const result: Record<string, unknown> = Object.create(null) as Record<string, unknown>
  for (const variable of fields) {
    if (!Object.hasOwn(values, variable.name)) continue
    const value = values[variable.name]
    try {
      if (value === null || value === undefined) result[variable.name] = value
      else if (variable.type === 'bool') result[variable.name] = value === 'true'
      else if (['int', 'float', ...integerReferenceTypes].includes(variable.type)) {
        const number = Number(value)
        if (!value.trim() || !Number.isFinite(number) || variable.type !== 'float' && !Number.isSafeInteger(number)) throw new Error()
        result[variable.name] = number
      } else result[variable.name] = ['array', 'object'].includes(variable.type) ? JSON.parse(value) : value
    } catch {
      throw new Error(t('nativeProcesses.inputs.issue', { name: variable.label || variable.name, error: t('nativeProcesses.inputs.invalid') }))
    }
  }
  return result
}

async function run(replay?: EditorSimulationCase): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const candidate: EditorSimulationCase = replay ?? {
      input: { ...Object.fromEntries(Object.entries(loadedCase.value?.input ?? {})
        .filter(([name]) => !inputs.value.some(variable => variable.name === name))), ...parse(inputs.value, input.value) },
      responses: { ...loadedCase.value?.responses, ...Object.fromEntries(requests.value
        .filter(request => Object.hasOwn(responses.value, request.node)).map(request =>
          [request.node, parse(request.variables, responses.value[request.node] ?? {})])) },
      simulation_context: { start_event_id: start.value ?? null,
        ...(Object.keys(events.value).length ? { events: events.value } : {}) },
    }
    const result = await service.simulate({ graph: props.graph, definition: props.definition, start_event_id: start.value,
      input: candidate.input, responses: candidate.responses, expected: loadedCase.value?.expected,
      events: candidate.simulation_context.events, expected_error: loadedCase.value?.simulation_context.expected_error }, controller.signal)
    if (controller.signal.aborted) return
    lastCase.value = candidate
    outcome.value = result
    const visited = new Map(eventSteps.value.map(step => [step.node, step]))
    for (const step of [...(result.saved?.steps ?? []), ...result.draft.steps]) {
      if (!step.events?.length) continue
      const existing = visited.get(step.node)?.events ?? []
      visited.set(step.node, { ...step, events: [...existing,
        ...step.events.filter(event => !existing.some(option => sameEvent(event, option)))] })
    }
    eventSteps.value = [...visited.values()]
    const updated = new Map(requests.value.map(request => [request.node, request]))
    for (const request of [result.draft.request, result.saved?.request]) {
      if (!request) continue
      const existing = updated.get(request.node)
      updated.set(request.node, existing ? { ...existing, variables: [
        ...existing.variables, ...request.variables.filter(field => !existing.variables.some(item => item.name === field.name)),
      ] } : request)
    }
    requests.value = [...updated.values()]
  } catch (cause) {
    if (controller.signal.aborted) return
    const detail = isAxiosError<{ detail?: unknown }>(cause) ? cause.response?.data.detail : undefined
    error.value = typeof detail === 'string' ? detail : cause instanceof Error ? cause.message : t('nativeProcesses.error')
  } finally {
    busy.value = false
  }
}
</script>

<style scoped>
.simulation-card { width: 850px; max-width: 95vw; }
.simulation-output { white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
