<template>
  <q-form :id="formId" class="q-gutter-y-sm" @submit="save">
    <q-input v-model="draft.title" :autofocus="!task || $q.screen.gt.sm" outlined dense required maxlength="400" :readonly="saving"
      input-class="text-h6 text-weight-bold" :label="t('project.title')" />
    <ProjectSelect v-model="draft.project_id"
      :options="catalog.projects.filter(p => p.can_write)" :readonly="saving" />
    <div v-if="$slots.default" class="q-pb-sm"><slot /></div>
    <div class="row q-col-gutter-sm" @keydown.enter.capture="submitField">
      <q-select v-model="draft.priority" outlined dense class="col-6 col-md-4" :label="t('project.priorityFilter')"
        :readonly="saving" :options="priorities" :option-label="priorityLabel" />
      <q-select v-model="draft.tracker_id" outlined dense emit-value map-options class="col-6 col-md-4" option-value="id"
        :readonly="saving" :options="catalog.trackers" :option-label="catalogLabel" :option-disable="archived" :label="t('project.trackerFilter')" />
      <q-select v-model="draft.category_id" outlined dense clearable emit-value map-options class="col-12 col-md-4" option-value="id"
        :readonly="saving" :options="catalog.categories" option-label="label" :option-disable="archived" :label="t('project.category')" />
      <q-input v-model="draft.start_date" class="col-6" type="date" stack-label outlined dense :readonly="saving" :label="t('project.detail.start')" />
      <q-input v-model="draft.due_date" class="col-6" type="date" stack-label outlined dense :readonly="saving" :label="t('project.detail.due')" />
    </div>
    <SharingPanel v-if="task?.sharing" :state="task.sharing" :editable="task.can_manage" :saving="busy"
      @save="draft => mutate('share', { ...draft })" />
    <div class="text-subtitle1 text-weight-bold">{{ t('project.detail.description') }}</div>
    <RichTextEditor v-model="draft.description" toolbar-mode="simple" min-height="180px"
      :readonly="saving" :aria-label="t('project.detail.description')" />
    <div v-if="conflict" role="alert" class="text-negative">{{ t('project.saveError') }}</div>
  </q-form>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { SharingPanel } from '@/app/share'
import { RichTextEditor } from '@/core/util'
import type { CatalogItem, Priority, ProjectCatalog, ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'
import ProjectSelect from './ProjectSelect.vue'
import { useProjectLabels } from '../presentation'

const { task, projectId, catalog, busy, mutate } = defineProps<{
  formId: string; projectId?: number; task?: ProjectDetail; catalog: ProjectCatalog; busy: boolean; mutate: TaskMutation
}>()
const { t } = useI18n()
const { priorityLabel, catalogLabel } = useProjectLabels()
const priorities: Priority[] = ['LOW', 'NORMAL', 'HIGH']
const archived = (item: CatalogItem) => !!item?.archived_at
function properties() {
  if (!task) return {
    project_id: projectId, title: '', priority: 'NORMAL' as const, tracker_id: catalog.trackers.find(item => item.is_default)?.id,
    category_id: null, description: '', start_date: null, due_date: null,
  }
  const { title, priority, tracker_id, category_id, description, start_date, due_date } = task
  return { project_id: task.project_id, title, priority, tracker_id, category_id, description: description ?? '', start_date, due_date }
}

const baseline = ref(properties())
const draft = ref(properties())
const saving = ref(false)
const changes = computed(() => {
  const fields = { ...draft.value, title: draft.value.title.trim(), start_date: draft.value.start_date || null, due_date: draft.value.due_date || null }
  return Object.fromEntries(Object.entries(fields).filter(([key, value]) => baseline.value[key as keyof typeof fields] !== value))
})
const dirty = computed(() => Object.keys(changes.value).length > 0)
const conflict = computed(() => {
  const current = properties()
  return Object.keys(changes.value).some(key => current[key as keyof typeof current] !== baseline.value[key as keyof typeof current])
})
const canSave = computed(() => dirty.value && !conflict.value && !!draft.value.title.trim() && !busy && !saving.value)

function submitField(event: KeyboardEvent) {
  const field = event.target
  if (event.isComposing || event.defaultPrevented || !(field instanceof HTMLElement)) return
  if (!field.matches('input[type="date"], [role="combobox"][aria-expanded="false"]')) return
  if (field.getAttribute('role') === 'combobox' && !canSave.value) return
  event.preventDefault()
  field.closest('form')?.requestSubmit()
}

function reset() {
  baseline.value = properties()
  draft.value = properties()
}

// Refresh untouched fields when another action updates the task. Never replace local edits.
watch(() => task, () => {
  if (saving.value) return
  const current = properties()
  const pending = changes.value
  function sync<K extends keyof typeof current>(field: K) {
    if (field in pending) return
    draft.value[field] = current[field]
    baseline.value[field] = current[field]
  }
  for (const field of Object.keys(current) as (keyof typeof current)[]) sync(field)
})
async function save() {
  if (!canSave.value) return
  saving.value = true
  try {
    if (!task) await mutate('create', { ...changes.value, project_id: draft.value.project_id })
    else if (await mutate('edit', changes.value)) reset()
  } finally {
    saving.value = false
  }
}
defineExpose({ canSave, dirty, reset })
</script>
