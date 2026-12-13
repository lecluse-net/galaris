<template>
  <div class="project-resource-card row items-center no-wrap q-gutter-sm">
    <q-spinner v-if="loading" color="primary" role="status" />
    <LibraryIcon v-else-if="project" :icon="icon" size="28px" />
    <q-icon v-else name="task_alt" color="primary" size="28px" />
    <div v-if="!loading" class="col">{{ label }}</div>
  </div>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { LibraryIcon } from '@/core/util'
import { projectService } from '../service'
import { useProjectLabels } from '../presentation'
import { useProjectReader } from '../useProjectReader'

const { taskId, project = false } = defineProps<{ taskId: number; project?: boolean }>()
const { t, locale } = useI18n()
const { statusLabel } = useProjectLabels()
const { allowed, revision } = useProjectReader()
const icon = ref<string | null>(null)
const label = ref('')
const loading = ref(false)

async function read(id: number, signal: AbortSignal): Promise<{ label: string; icon?: string | null }> {
  const unavailable = t(project ? 'project.cards.projectUnavailable' : 'project.cards.unavailable')
  if (!allowed.value) return { label: unavailable }
  try {
    if (project) {
      const row = await projectService.project(id, signal)
      return { label: [row.label, row.description].filter(Boolean).join(' · '), icon: row.icon }
    }
    const task = await projectService.get(id, signal)
    return { label: [task.title, statusLabel(task)].join(' · ') }
  } catch {
    signal.throwIfAborted()
    return { label: unavailable }
  }
}

watch([() => taskId, () => project, allowed, revision, locale], async ([id], _, cleanup) => {
  const controller = new AbortController()
  cleanup(() => controller.abort())
  icon.value = null
  label.value = ''
  loading.value = true
  try {
    const value = await read(id, controller.signal)
    if (!controller.signal.aborted) {
      label.value = value.label
      icon.value = value.icon ?? null
    }
  } catch (error) {
    if (!controller.signal.aborted) throw error
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true, flush: 'sync' })

// Re-read at export time, even when the editor has not yet received an invalidation.
async function capture(signal: AbortSignal): Promise<string> {
  const id = taskId, wasProject = project, generation = revision.value
  const value = await read(id, signal)
  signal.throwIfAborted()
  const text = document.createElement('div')
  text.textContent = allowed.value && generation === revision.value && id === taskId && wasProject === project
    ? value.label : t(project ? 'project.cards.projectUnavailable' : 'project.cards.unavailable')
  return text.outerHTML
}
defineExpose({ capture })
</script>

<style scoped>
.project-resource-card { overflow-wrap: anywhere; }
</style>
