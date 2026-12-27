<template>
  <q-expansion-item v-if="canRead" icon="folder_open" :label="t('nativeProcesses.simulation.loadCase')" @show="refreshTests">
    <q-select v-if="processCode && linked.length" :model-value="linked.find(option => `data://${option.id}` === dataset)"
      :options="linked" option-label="title" outlined dense class="q-mb-sm" :disable="busy || working"
      :label="t('nativeProcesses.simulation.linkedTests')" @update:model-value="selectTest" />
    <div v-if="linkedTotal > linkedSize || linkedSize !== 50" class="row items-center q-gutter-sm q-mb-sm">
      <q-select :model-value="linkedSize" :options="[10, 20, 50, 100, 500]" outlined dense :disable="busy || working"
        :label="t('nativeProcesses.historyPageSize')" @update:model-value="resizeTests" />
      <q-pagination v-if="linkedTotal > linkedSize" v-model="linkedPage" :max="Math.ceil(linkedTotal / linkedSize)"
        :max-pages="5" boundary-links :disable="busy || working" @update:model-value="refreshTests" />
    </div>
    <div class="row items-start q-col-gutter-sm q-mb-sm">
      <q-input v-model="dataset" outlined dense class="col-12 col-md" :label="t('nativeProcesses.simulation.dataset')" :disable="busy || working"
        @update:model-value="choices = []" />
      <div><q-btn color="primary" :loading="working" :disable="busy || !dataset.trim()" :label="t('nativeProcesses.simulation.loadCase')" @click="load" /></div>
      <div v-if="labEdit && processCode && loadedDataset && !linked.some(option => option.id === loadedDataset)">
        <q-btn color="primary" :disable="busy || working" :label="t('nativeProcesses.simulation.linkTest')" @click="linkLoaded" />
      </div>
    </div>
    <q-select v-if="choices.length > 1" outlined dense emit-value map-options :options="choices" :model-value="null"
      :label="t('nativeProcesses.simulation.chooseCase')" :disable="busy || working"
      @update:model-value="(value: EditorSimulationCase) => emit('loaded', value)" />
  </q-expansion-item>
  <q-expansion-item v-if="canSave && candidate && versions.length" icon="bookmark_add" :label="t('nativeProcesses.simulation.saveCase')">
    <div class="row items-start q-col-gutter-sm">
      <q-input v-model="title" outlined dense class="col-12 col-md" maxlength="300" :label="t('nativeProcesses.titleField')" :disable="busy || working" />
      <q-select v-model="version" outlined dense class="col-12 col-md" emit-value map-options :options="versions"
        :label="t('nativeProcesses.simulation.expected')" :disable="busy || working" />
      <div><q-btn color="primary" :loading="working" :disable="busy || !expected || !title.trim()"
        :label="t('nativeProcesses.simulation.saveCase')" @click="save" /></div>
    </div>
    <q-input v-if="savedUri" readonly dense outlined class="q-mt-sm" :model-value="savedUri" :label="t('nativeProcesses.simulation.savedCase')" />
  </q-expansion-item>
  <q-banner v-if="error" role="alert">{{ error }}</q-banner>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { isAxiosError } from 'axios'
import { useI18n } from 'vue-i18n'
import { usePrivilegeStore } from '@/core/authorize'
import { processCampaignService as service, processSimulationEditPrivilege, processSimulationReadPrivilege,
  type EditorSimulationCase, type LinkedProcessTest } from '@/core/util/composition/processSimulationLab'
import type { ProcessSimulation } from '../services/nativeProcessService'

const props = defineProps<{ agentId: number | null; processTitle: string; processCode?: string; busy: boolean;
  candidate: EditorSimulationCase | null; comparison: ProcessSimulation | null }>()
const emit = defineEmits<{ loaded: [value: EditorSimulationCase]; working: [value: boolean] }>()
const { t } = useI18n()
const privileges = usePrivilegeStore()
const labEdit = computed(() => privileges.hasPrivilege(processSimulationEditPrivilege))
const canRead = computed(() => (labEdit.value || privileges.hasPrivilege(processSimulationReadPrivilege))
  && (privileges.hasPrivilege('PROCESS_READ') || privileges.hasPrivilege('PROCESS_ADMIN')))
const canSave = computed(() => canRead.value && labEdit.value && props.agentId !== null)
const dataset = ref(''), savedUri = ref(''), error = ref(''), working = ref(false)
const title = ref(props.processTitle)
const choices = shallowRef<{ value: EditorSimulationCase; label: string }[]>([])
const linked = shallowRef<LinkedProcessTest[]>([])
const linkedTotal = ref(0), linkedPage = ref(1), linkedSize = ref(50)
const loadedDataset = ref('')
watch(dataset, () => { loadedDataset.value = '' }, { flush: 'sync' })
const version = ref<'saved' | 'draft'>('saved')
const versions = computed(() => (['saved', 'draft'] as const)
  .filter(side => props.comparison?.[side]?.status === 'success' || props.comparison?.[side]?.error_code)
  .map(side => ({ value: side, label: t(`nativeProcesses.simulation.${side}`) })))
const expected = computed(() => props.comparison?.[version.value] ?? null)
watch(versions, options => {
  if (!options.some(option => option.value === version.value)) version.value = options[0]?.value ?? 'saved'
})
const controller = new AbortController()
let saveCommand: { payload: string; key: string } | null = null
onBeforeUnmount(() => controller.abort())

async function perform(work: () => Promise<void>): Promise<void> {
  if (working.value || props.busy) return
  working.value = true
  emit('working', true)
  error.value = ''
  try { await work() }
  catch (cause) {
    if (controller.signal.aborted) return
    const detail = isAxiosError<{ detail?: unknown }>(cause) ? cause.response?.data.detail : undefined
    error.value = typeof detail === 'string' ? detail : t('nativeProcesses.error')
  } finally {
    working.value = false
    emit('working', false)
  }
}

async function load(): Promise<void> {
  await perform(async () => {
    const id = dataset.value.trim().replace(/^data:\/\//, '')
    const cases = await service.editorCases(id, controller.signal)
    if (controller.signal.aborted) return
    loadedDataset.value = id
    choices.value = cases.map((value, index) => ({ value, label: t('nativeProcesses.simulation.caseNumber', { number: index + 1 }) }))
    if (choices.value.length === 1) emit('loaded', choices.value[0]!.value)
  })
}

async function readTests(code: string): Promise<void> {
  const page = await service.editorTests(code, linkedPage.value, controller.signal, linkedSize.value)
  if (!controller.signal.aborted) { linked.value = page.items; linkedTotal.value = page.total }
}

async function refreshTests(): Promise<void> {
  const code = props.processCode
  if (code) await perform(() => readTests(code))
}

async function resizeTests(size: number): Promise<void> {
  linkedSize.value = size
  linkedPage.value = 1
  await refreshTests()
}

function selectTest(test: LinkedProcessTest): void {
  dataset.value = `data://${test.id}`
  choices.value = []
}

async function linkLoaded(): Promise<void> {
  const code = props.processCode, id = loadedDataset.value
  if (!code || !id) return
  await perform(async () => {
    await service.linkEditorTest(code, id, controller.signal)
    loadedDataset.value = ''
    await readTests(code)
  })
}

async function save(): Promise<void> {
  const { candidate, agentId } = props
  if (!candidate || agentId === null || expected.value === null || !title.value.trim()) return
  const result = expected.value
  const data = { agent_id: agentId, title: title.value.trim(), process_code: props.processCode,
    cases: [{ ...candidate, expected: result.output,
      simulation_context: { ...candidate.simulation_context, expected_error: result.error_code } }] }
  await perform(async () => {
    const payload = JSON.stringify(data)
    if (saveCommand?.payload !== payload) saveCommand = { payload, key: crypto.randomUUID() }
    const saved = await service.dataset({ ...data, invocation_key: saveCommand.key }, controller.signal)
    if (!controller.signal.aborted) {
      savedUri.value = saved.dataset_uri
      dataset.value = saved.dataset_uri
      choices.value = []
      if (props.processCode) await readTests(props.processCode)
    }
  })
}
</script>
