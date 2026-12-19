<template>
  <q-select dense outlined :class="{ 'compact-search': compact }" use-input hide-dropdown-icon behavior="menu"
    :model-value="selected ?? null" :hide-selected="!!fieldLabel" :fill-input="!!fieldLabel" :options="options" :input-debounce="180" :disable="busy"
    :label="fieldLabel" :placeholder="compact || fieldLabel ? undefined : t('project.search')"
    :aria-label="fieldLabel || t('project.search')" option-value="id"
    @new-value="byNumber" @input-value="cancelNumber" @blur="cancelNumber"
    :option-label="label" @filter="filter" @filter-abort="cancel" @update:model-value="select">
    <template #prepend><q-icon name="search" :size="compact ? '18px' : undefined" /></template>
    <template v-if="$slots.append" #append><slot name="append" /></template>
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

const { busy, current, accept, compact, fieldLabel, selected } = defineProps<{
  busy: boolean
  current?: number
  fieldLabel?: string
  selected?: { id: number; title?: string }
  compact?: boolean
  accept?: (task: ProjectTask) => boolean
}>()
const emit = defineEmits<{ select: [task: ProjectTask] }>()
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

function label(task: { id: number; title?: string } | null) {
  if (!task) return ''
  return task.title ? '#' + task.id + ' ' + task.title : '#' + task.id
}
function eligible(task: ProjectTask) {
  return task.id !== current && (!accept || accept(task))
}
function select(task: ProjectTask | null) {
  if (!task || busy) return
  if (eligible(task)) emit('select', task)
  else quasar.notify({ type: 'warning', message: t('project.cards.unavailable') })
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
      options.value = items.filter(eligible)
        .sort((a, b) => Number(String(b.id) === search) - Number(String(a.id) === search))
    })
  } catch {
    if (!controller.signal.aborted) update(() => { options.value = []; failed.value = true })
  }
}
</script>

<style scoped>
.compact-search { flex: 0 1 200px; min-width: 0; }
.compact-search :deep(.q-field__control),
.compact-search :deep(.q-field__marginal) { height: 32px; min-height: 32px; }
.compact-search :deep(.q-field__native) { min-height: 32px; padding-block: 0; }
</style>
