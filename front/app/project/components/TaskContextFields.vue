<template>
  <div class="task-context">
    <div class="project-type">
      <slot />
      <q-field class="parent-task" dense outlined stack-label readonly :label="t('project.parentTask')">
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
import { useI18n } from 'vue-i18n'
import { useTaskLink } from '../useTaskDialog'

defineProps<{ parentTask?: { id: number; title?: string } }>()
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
