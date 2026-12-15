<template>
  <q-form :id="formId" class="q-gutter-y-sm" @submit="save">
    <div class="task-fields">
      <TaskContextFields :parent-task="parentTask" @keydown.enter.capture="submitField">
        <q-select v-model="draft.tracker_id" outlined dense emit-value map-options option-value="id"
          :readonly="saving" :options="catalog.trackers" :option-label="catalogLabel" :option-disable="archived" :label="t('project.trackerFilter')" />
        <ProjectSelect v-model="draft.project_id" :options="catalog.projects.filter(p => p.can_write)" :readonly="saving" />
      </TaskContextFields>
      <q-input v-model="draft.title" :autofocus="!task || $q.screen.gt.sm" outlined dense required maxlength="400" :readonly="saving"
        input-class="text-h6 text-weight-bold" :label="t('project.title')" />
      <div class="classification">
        <CategorySelect v-model="draft.category_id" :categories="catalog.categories" :readonly="saving" @keydown.enter.capture="submitField" />
        <q-select v-model="draft.priority" outlined dense :label="t('project.priorityFilter')" @keydown.enter.capture="submitField"
          :readonly="saving" :options="priorities" :option-label="priorityLabel" />
        <OwnerSelect class="assignee" :model-value="assignee" :options="owners" :current="currentOwner"
          :label="t('project.owner')" :readonly="!!task && !task.can_transfer" :disable="busy" @update:model-value="assign" />
      </div>
      <div class="schedule">
        <div class="dates" @keydown.enter.capture="submitField">
          <q-input v-model="draft.start_date" type="date" stack-label outlined dense :readonly="saving" :label="t('project.detail.start')" />
          <q-input v-model="draft.due_date" type="date" stack-label outlined dense :readonly="saving" :label="t('project.detail.due')" />
        </div>
        <TaskTracking ref="tracking" :task="task" :catalog="catalog" :busy="busy" :mutate="mutate" @time="emit('time')" />
      </div>
    </div>
    <SharingPanel v-if="task?.sharing" :state="task.sharing" :editable="task.can_manage" :saving="busy"
      @save="draft => mutate('share', { ...draft })" />
    <RichTextEditor v-model="draft.description" toolbar-mode="expanded" min-height="180px"
      :readonly="saving" :aria-label="t('project.detail.description')" />
    <div v-if="conflict" role="alert" class="text-negative">{{ t('project.saveError') }}</div>
  </q-form>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useAuthStore } from '@/core/user'
import { OwnerSelect, ownerKey, SharingPanel, type OwnerOption } from '@/app/share'
import { RichTextEditor } from '@/core/util'
import type { CatalogItem, Priority, ProjectCatalog, ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'
import CategorySelect from './CategorySelect.vue'
import TaskTracking from './TaskTracking.vue'
import ProjectSelect from './ProjectSelect.vue'
import TaskContextFields from './TaskContextFields.vue'
import { useProjectLabels } from '../presentation'

const { task, projectId, catalog, busy, mutate, parentTask } = defineProps<{
  parentTask?: { id: number; title?: string }
  formId: string; projectId?: number; task?: ProjectDetail; catalog: ProjectCatalog; busy: boolean; mutate: TaskMutation
}>()
const emit = defineEmits<{ time: [] }>()
const tracking = ref<InstanceType<typeof TaskTracking>>()
const { t } = useI18n()
const { priorityLabel, catalogLabel } = useProjectLabels()
const priorities: Priority[] = ['LOW', 'NORMAL', 'HIGH']
const archived = (item: CatalogItem) => !!item?.archived_at
const auth = useAuthStore()
const owners = computed<OwnerOption[]>(() => catalog.principals.flatMap(p =>
  p.kind === 'team' ? [] : [{ ...p, kind: p.kind }]))
const currentOwner = computed<OwnerOption | undefined>(() => {
  if (!task) return undefined
  const id = task.owner_user_id ?? task.owner_agent_id
  if (id) return { id, kind: task.owner_user_id ? 'user' : 'agent', label: task.owner_label }
  return undefined
})
const chosen = ref<OwnerOption>()
const assignee = computed(() => {
  const owner = currentOwner.value ?? chosen.value
  return owner ? ownerKey(owner) : 'user:' + auth.user?.id
})
function ownerFields(owner: OwnerOption) {
  return owner.kind === 'user' ? { owner_user_id: owner.id } : { owner_agent_id: owner.id }
}
function assign(key: string) {
  const owner = owners.value.find(item => ownerKey(item) === key)
  if (!owner || key === assignee.value || busy) return
  if (!task) chosen.value = owner
  else if (task.can_transfer) void mutate('transfer', ownerFields(owner))
}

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
    if (!task) {
      await mutate('create', {
        ...changes.value, ...tracking.value?.creationFields(), project_id: draft.value.project_id,
        ...(chosen.value ? ownerFields(chosen.value) : {}),
      })
    } else if (await mutate('edit', changes.value)) reset()
  } finally {
    saving.value = false
  }
}
defineExpose({ canSave, dirty, reset })
</script>

<style scoped>
.task-fields { container-type: inline-size; }
.task-fields, .classification, .schedule, .dates {
  display: grid;
  gap: 8px;
  grid-template-columns: minmax(0, 1fr);
}
.classification { grid-template-columns: minmax(0, 3fr) minmax(0, 2fr) minmax(0, 3fr); }
.schedule { grid-template-columns: minmax(0, 3fr) minmax(0, 7fr); }
@container (max-width: 650px) {
  .schedule { grid-template-columns: minmax(0, 1fr); }
}
@container (max-width: 500px) {
  .classification { grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); }
  .assignee { grid-column: 1 / -1; }
}
</style>
