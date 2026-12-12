<template>
  <div v-if="allowed">
    <q-spinner v-if="loading" color="primary" role="status" class="q-ma-md" />
    <q-banner v-else-if="failed" role="alert">
      {{ t('project.cards.error') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
    </q-banner>
    <q-list v-else-if="tasks.length" separator>
      <q-item v-for="task in tasks" :key="task.id" clickable :href="`/project/${task.id}`" @click="openTask(task.id, $event)">
        <q-item-section avatar><q-icon name="task_alt" color="primary" /></q-item-section>
        <q-item-section>
          <q-item-label>#{{ task.id }} · {{ task.title }}</q-item-label>
          <q-item-label caption>{{ statusLabel(task) }}</q-item-label>
        </q-item-section>
      </q-item>
      <q-item v-if="total > tasks.length" clickable :to="{ path: '/project', query: { topic_id: topicId } }">
        <q-item-section>{{ t('topic.detail.recentLimit', { count: tasks.length, total }) }}</q-item-section>
        <q-item-section side><q-icon name="arrow_forward" /></q-item-section>
      </q-item>
    </q-list>
    <div v-else class="q-pa-md text-center">{{ t('project.cards.empty') }}</div>
  </div>
  <TaskDialog v-if="selectedTask" :key="selectedTask" :task-id="selectedTask" @close="selectedTask = undefined" />
</template>

<script setup lang="ts">
import { TaskDialog, useTaskDialog } from '../useTaskDialog'
import { ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { projectService, type ProjectTask } from '../service'
import { useProjectLabels } from '../presentation'
import { useProjectReader } from '../useProjectReader'

const { topicId } = defineProps<{ topicId: string }>()
const { t } = useI18n()
const { selectedTask, openTask } = useTaskDialog()
const { allowed, revision, refresh } = useProjectReader()
const { statusLabel } = useProjectLabels()
const tasks = shallowRef<ProjectTask[]>([])
const total = ref(0), loading = ref(false), failed = ref(false)
watch([() => topicId, allowed, revision], async ([id, visible], _, cleanup) => {
  const controller = new AbortController()
  cleanup(() => controller.abort())
  tasks.value = []
  failed.value = false
  if (!visible) return
  loading.value = true
  try {
    const page = await projectService.list({ topic_id: id, page_size: 50 }, controller.signal)
    if (controller.signal.aborted) return
    tasks.value = page.items
    total.value = page.total
  } catch {
    if (!controller.signal.aborted) failed.value = true
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>
