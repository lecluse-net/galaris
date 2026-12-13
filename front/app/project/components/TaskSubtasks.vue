<template>
  <section>
    <div class="row items-center">
      <h3 class="text-subtitle1 text-weight-bold q-ma-none col">{{ t('project.detail.subtasks') }} ({{ total }})</h3>
      <q-btn v-if="task.can_write" dense color="primary" :icon="adding ? 'close' : 'add'"
        :label="adding ? t('common.cancel') : t('project.detail.add')"
        :aria-label="adding ? t('common.cancel') : t('project.detail.addChild')" :aria-expanded="adding" @click="adding = !adding" />
    </div>
    <q-form v-if="adding && task.can_write" class="q-my-sm" @submit="create">
      <div class="row items-center q-col-gutter-sm">
        <q-input v-model="title" autofocus class="col-12 col-md" outlined dense maxlength="400" :readonly="busy" :label="t('project.detail.child')" />
        <ProjectSelect v-model="projectId" class="col-12 col-md"
          :options="projects.filter(p => p.can_write)" />
        <div><q-btn color="primary" type="submit" :disable="busy || !title.trim()" :label="t('project.detail.addChild')" /></div>
      </div>
      <div v-if="!task.has_children" class="text-caption">{{ t('project.impact') }}</div>
    </q-form>
    <div v-for="child in children" :key="child.id" class="row items-center q-py-xs">
      <a class="col-12 col-md" :href="'/project/' + child.id" @click="openTask(child.id, $event)">#{{ child.id }} {{ child.title }}</a>
      <span class="col-6 col-md-3">{{ child.owner_label }}</span>
      <span class="col-4 col-md-2">{{ statusLabel(child) }}</span>
      <span class="col-2 col-md-1 text-right">{{ child.progress }}%</span>
    </div>
    <q-btn v-if="total > children.length" color="primary" icon="account_tree" :label="t('project.branch', { id: task.id })"
      :to="{ path: '/project', query: { parent_id: task.id } }" />
  </section>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { ProjectDetail, ProjectTask, ProjectOption } from '../service'
import type { TaskMutation } from '../detailTypes'
import ProjectSelect from './ProjectSelect.vue'
import { useProjectLabels } from '../presentation'
import { useTaskLink } from '../useTaskDialog'

const { task, mutate } = defineProps<{
  projects: ProjectOption[]; task: ProjectDetail; children: ProjectTask[]; total: number; busy: boolean; mutate: TaskMutation
}>()
const { t } = useI18n()
const { statusLabel } = useProjectLabels()
const openTask = useTaskLink()
const adding = ref(false), title = ref('')
const projectId = ref(task.project_id)
watch(() => [task.id, adding.value], () => { projectId.value = task.project_id })
async function create() {
  const submitted = title.value.trim()
  if (submitted && await mutate('create', { title: submitted, parent_id: task.id, project_id: projectId.value })) {
    title.value = ''
    adding.value = false
  }
}
</script>
