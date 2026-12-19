<template>
  <div class="task-context">
    <div class="project-type">
      <slot />
      <TaskSearch v-if="editable" class="parent-task" :field-label="t('project.parentTask')" :selected="selected"
        :current="current" :busy="busy" :accept="eligible" @select="selectParent">
        <template v-if="selected" #append>
          <q-btn flat round dense icon="close" :disable="busy" :aria-label="t('project.detail.clearParent')"
            @click.stop="parentId = null">
            <q-tooltip>{{ t('project.detail.clearParent') }}</q-tooltip>
          </q-btn>
        </template>
      </TaskSearch>
      <q-field v-else class="parent-task" dense outlined stack-label readonly :label="t('project.parentTask')">
        <template #control>
          <a v-if="parentTask" class="ellipsis full-width" :href="'/project/' + parentTask.id" :title="parentTask.title"
            @click="openTask(parentTask.id, $event)">#{{ parentTask.id }}<template v-if="parentTask.title"> · {{ parentTask.title }}</template></a>
          <span v-else>—</span>
        </template>
      </q-field>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, shallowRef } from 'vue'
import TaskSearch from './TaskSearch.vue'
import type { ProjectTask } from '../service'
import { useI18n } from 'vue-i18n'
import { useTaskLink } from '../useTaskDialog'

const { parentTask, busy = false, current } = defineProps<{
  parentTask?: { id: number; title?: string }
  editable?: boolean
  current?: number
  busy?: boolean
}>()
const parentId = defineModel<number | null>()
const choice = shallowRef<{ id: number; title: string }>()
const selected = computed(() => {
  if (parentId.value == null) return undefined
  if (parentTask?.id === parentId.value) return parentTask
  return choice.value?.id === parentId.value ? choice.value : { id: parentId.value }
})

function selectParent({ id, title }: ProjectTask) {
  choice.value = { id, title }
  parentId.value = id
}

function eligible(candidate: ProjectTask) {
  return candidate.can_write && candidate.id !== parentId.value && (!current || candidate.parent_id !== current)
}

const { t } = useI18n()
const openTask = useTaskLink()
</script>

<style scoped>
.task-context { container-type: inline-size; }
.project-type {
  display: grid;
  gap: 8px;
  grid-template-columns: minmax(0, 2fr) minmax(0, 3fr) minmax(0, 3fr);
}
@container (max-width: 500px) {
  .project-type { grid-template-columns: minmax(0, 2fr) minmax(0, 3fr); }
  .parent-task { grid-column: 1 / -1; }
}
</style>
