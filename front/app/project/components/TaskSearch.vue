<template>
  <q-select class="task-search" dark dense outlined use-input hide-dropdown-icon behavior="menu"
    :model-value="null" :options="options" :input-debounce="180" :disable="busy"
    :placeholder="t('project.search')" :aria-label="t('project.search')" option-value="id"
    @new-value="byNumber" @input-value="cancelNumber" @blur="cancelNumber"
    :option-label="label" @filter="filter" @filter-abort="cancel" @update:model-value="select">
    <template #prepend><q-icon name="search" color="white" /></template>
    <template #no-option>
      <q-item><q-item-section>{{ t(failed ? 'project.cards.error' : 'project.cards.empty') }}</q-item-section></q-item>
    </template>
  </q-select>
</template>

<script setup lang="ts">
import { onBeforeUnmount, shallowRef, ref } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { projectService, type ProjectTask } from '../service'

const { busy, current } = defineProps<{ busy: boolean; current: number }>()
const emit = defineEmits<{ select: [id: number] }>()
const { t } = useI18n()
const options = shallowRef<ProjectTask[]>([])
const failed = ref(false)
let request: AbortController | undefined
const cancel = () => request?.abort()
onBeforeUnmount(cancel)
const quasar = useQuasar()
let lookup: AbortController | undefined
const cancelNumber = () => lookup?.abort()
onBeforeUnmount(cancelNumber)

async function byNumber(text: string, done: (value: ProjectTask) => void) {
  const number = /^#?\s*(\d+)$/.exec(text.trim())?.[1]
  if (!number || busy) return
  cancelNumber()
  const controller = lookup = new AbortController()
  try {
    const task = await projectService.get(Number(number), controller.signal)
    if (!controller.signal.aborted && task.id === Number(number)) done(task)
  } catch {
    if (!controller.signal.aborted) quasar.notify({ type: 'warning', message: t('project.cards.unavailable') })
  }
}

function label(task: ProjectTask) { return '#' + task.id + ' ' + task.title }
function select(task: ProjectTask | null) {
  if (task && !busy && task.id !== current) emit('select', task.id)
}

async function filter(value: string, update: (apply: () => void) => void) {
  cancel()
  const controller = request = new AbortController()
  const search = value.trim().replace(/^#\s*(?=\d+$)/, '')
  try {
    const { items } = await projectService.list({ search: search || undefined, page_size: 50 }, controller.signal)
    if (controller.signal.aborted) return
    update(() => {
      failed.value = false
      options.value = items.filter(item => item.id !== current)
        .sort((a, b) => Number(String(b.id) === search) - Number(String(a.id) === search))
    })
  } catch {
    if (!controller.signal.aborted) update(() => { options.value = []; failed.value = true })
  }
}
</script>

<style scoped>
.task-search { width: min(36vw, 420px); }
@media (max-width: 700px) {
  .task-search { order: 1; width: 100%; }
}
</style>
