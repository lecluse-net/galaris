<template>
  <q-card v-if="allowed" tag="section" flat bordered :aria-label="t('project.mine')" class="q-my-md">
    <q-card-section class="row items-center justify-between q-gutter-sm">
      <h2 class="text-h6 q-ma-none">{{ t('project.mine') }}</h2>
      <q-btn color="primary" no-caps icon-right="arrow_forward" :label="t('project.viewAll')" to="/project?mine=1" />
    </q-card-section>
    <q-linear-progress v-if="loading" indeterminate :aria-label="t('common.loading')" />
    <q-banner v-else-if="failed" role="alert">
      {{ t('project.error') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
    </q-banner>
    <q-list v-else-if="tasks.length" separator>
      <q-item v-for="task in tasks" :key="task.id" :href="`/project/${task.id}`" @click="openTask(task.id, $event)" clickable>
        <q-item-section>
          <q-item-label class="ellipsis">#{{ task.id }} {{ task.title }}</q-item-label>
          <q-item-label caption>{{ statusLabel(task) }}</q-item-label>
        </q-item-section>
        <q-item-section v-if="task.due_date" side>{{ t('project.due', { date: dateLabel(task.due_date) }) }}</q-item-section>
      </q-item>
    </q-list>
    <q-card-section v-else>{{ t('project.noOpen') }}</q-card-section>
  </q-card>
  <TaskDialog v-if="selectedTask" :key="selectedTask" :task-id="selectedTask" @close="selectedTask = undefined" />
</template>
<script setup lang="ts">
import { TaskDialog, useTaskDialog } from '../useTaskDialog'
import { ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { projectService, type ProjectTask } from '../service'
import { useProjectLabels } from '../presentation'
import { useProjectReader } from '../useProjectReader'

const { t } = useI18n()
const { selectedTask, openTask } = useTaskDialog()
const { statusLabel, dateLabel } = useProjectLabels()
const { allowed, revision, refresh } = useProjectReader()
const tasks = shallowRef<ProjectTask[]>([])
const loading = ref(false)
const failed = ref(false)
watch([allowed, revision], async ([readable], _, onCleanup) => {
  tasks.value = []
  if (!readable) return
  const controller = new AbortController()
  const { signal } = controller
  onCleanup(() => controller.abort())
  loading.value = true
  failed.value = false
  try {
    const result = await projectService.list({ mine: true, open: true, page_size: 5 }, signal)
    if (!signal.aborted) tasks.value = result.items.slice(0, 5)
  } catch {
    if (!signal.aborted) failed.value = true
  } finally {
    if (!signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>
