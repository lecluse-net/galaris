<template>
  <q-dialog :model-value="true" :aria-label="heading" @hide="emit('close')">
    <q-card class="galaris-dialog-card" style="width: 580px; max-width: 94vw">
      <DialogHeader :title="heading" icon="folder" />
      <q-form class="galaris-dialog-form" @submit="save">
        <q-card-section class="galaris-dialog-body q-gutter-y-md">
          <q-linear-progress v-if="loading" indeterminate :aria-label="t('common.loading')" />
          <q-banner v-if="failed" role="alert" class="text-negative">
            {{ t('project.detail.failed') }}
            <template v-if="id && !project" #action>
              <q-btn color="primary" :label="t('common.retry')" @click="load" />
            </template>
          </q-banner>
          <template v-if="!id || project">
            <div class="row items-center no-wrap q-gutter-x-sm">
              <q-btn flat round :disable="readonly" :aria-label="t('project.projectIcon')" @click="picking = true">
                <LibraryIcon :icon="fields.icon" />
                <LibraryIconPicker v-model="picking" :current-icon="fields.icon" :busy="busy" :save="chooseIcon" />
              </q-btn>
              <q-input v-model="fields.label" class="col" autofocus dense outlined required maxlength="150"
                :readonly="readonly" :label="t('project.projectName')" />
            </div>
            <q-input v-model="fields.description" outlined autogrow :readonly="readonly" :label="t('project.detail.description')" />
            <SharingPanel v-if="project" :state="project.sharing" :editable="project.can_manage" :saving="busy" @save="share" />
          </template>
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn v-if="project?.can_manage" flat round color="negative" icon="delete" :disable="busy"
            :aria-label="t('common.delete')" @click="remove" />
          <q-space />
          <q-btn v-close-popup color="primary" :label="t('common.cancel')" />
          <q-btn v-if="!id || project?.can_manage" type="submit" color="primary" :label="t('common.save')"
            :disable="busy || !fields.label.trim()" />
        </q-card-actions>
      </q-form>
    </q-card>
  </q-dialog>
</template>
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader, LibraryIcon, LibraryIconPicker, showConfirmationDialog } from '@/core/util'
import { SharingPanel, type SharingDraft } from '@/app/share'
import { projectService, type Project, type ProjectFields } from '../service'

const { id } = defineProps<{ id?: number }>()
const emit = defineEmits<{ close: []; saved: [] }>()
const { t } = useI18n()
const heading = computed(() => t(id ? 'project.project' : 'project.newProject'))
const fields = ref<ProjectFields>({ label: '', description: '', icon: null })
const project = ref<Project>()
const busy = ref(false), loading = ref(false), picking = ref(false), failed = ref(false)
const readonly = computed(() => busy.value || !!id && !project.value?.can_manage)
const controller = new AbortController()
onBeforeUnmount(() => controller.abort())
onMounted(load)
async function load() {
  if (!id) return
  loading.value = true
  failed.value = false
  try {
    const data = await projectService.project(id, controller.signal)
    project.value = data
    fields.value = { label: data.label, description: data.description, icon: data.icon }
  } catch { failed.value = true }
  finally { loading.value = false }
}
async function chooseIcon(icon: string | null) {
  fields.value.icon = icon
  return true
}
async function submit(action: () => Promise<unknown>, close = true) {
  if (readonly.value || controller.signal.aborted) return
  busy.value = true
  failed.value = false
  try {
    await action()
    emit('saved')
    if (close) emit('close')
  } catch { failed.value = true }
  finally { busy.value = false }
}
function save() {
  if (fields.value.label.trim()) void submit(() => projectService.saveProject(fields.value, project.value))
}
function share(update: SharingDraft) {
  const current = project.value
  if (current) void submit(async () => {
    await projectService.shareProject(current, update)
    project.value = await projectService.project(current.id, controller.signal)
  }, false)
}
function remove() {
  const current = project.value
  if (!current) return
  showConfirmationDialog({
    message: t('project.deleteProject', { name: current.label }),
    ok: { color: 'negative', label: t('common.delete') },
  }).onOk(() => submit(() => projectService.deleteProject(current)))
}
</script>
