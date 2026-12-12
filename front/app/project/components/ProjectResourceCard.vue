<template>
  <div class="project-resource-card row items-center no-wrap q-gutter-sm">
    <q-spinner v-if="loading" color="primary" role="status" />
    <q-icon v-else name="task_alt" color="primary" size="28px" />
    <div v-if="!loading" class="col">{{ label }}</div>
  </div>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { projectService } from '../service'
import { useProjectLabels } from '../presentation'
import { useProjectReader } from '../useProjectReader'

const { taskId } = defineProps<{ taskId: number }>()
const { t, locale } = useI18n()
const { statusLabel } = useProjectLabels()
const { allowed, revision } = useProjectReader()
const label = ref('')
const loading = ref(false)

async function read(id: number, signal: AbortSignal): Promise<string> {
  const unavailable = t('project.cards.unavailable')
  if (!allowed.value) return unavailable
  try {
    const task = await projectService.get(id, signal)
    return [task.title, statusLabel(task)].join(' · ')
  } catch {
    signal.throwIfAborted()
    return unavailable
  }
}

watch([() => taskId, allowed, revision, locale], async ([id], _, cleanup) => {
  const controller = new AbortController()
  cleanup(() => controller.abort())
  label.value = ''
  loading.value = true
  try {
    const value = await read(id, controller.signal)
    if (!controller.signal.aborted) label.value = value
  } catch (error) {
    if (!controller.signal.aborted) throw error
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true, flush: 'sync' })

// Re-read at export time, even when the editor has not yet received an invalidation.
async function capture(signal: AbortSignal): Promise<string> {
  const id = taskId, generation = revision.value
  const value = await read(id, signal)
  signal.throwIfAborted()
  const text = document.createElement('div')
  text.textContent = allowed.value && generation === revision.value && id === taskId
    ? value : t('project.cards.unavailable')
  return text.outerHTML
}
defineExpose({ capture })
</script>

<style scoped>
.project-resource-card { overflow-wrap: anywhere; }
</style>
