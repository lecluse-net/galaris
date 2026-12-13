<template>
  <q-page class="q-pa-md">
    <PageHeader :icon="navigationIcon('folder')" :title="t('project.projects')">
      <template #actions>
        <q-btn color="primary" icon="arrow_back" :label="t('nav.project')" to="/project" />
        <q-btn v-if="allowed && access.hasPrivilege(privileges.PROJECT_EDIT)" color="primary" icon="add"
          :label="t('project.newProject')" @click="editing = 0" />
      </template>
    </PageHeader>
    <q-linear-progress v-if="access.loading || loading" indeterminate :aria-label="t('common.loading')" />
    <q-banner v-else-if="!allowed" role="alert">{{ t('project.cards.unavailable') }}</q-banner>
    <q-banner v-else-if="failed" role="alert">
      {{ t('project.error') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
    </q-banner>
    <q-table v-if="allowed && !loading && !failed" flat bordered row-key="id" :rows="rows" :columns="columns"
      :no-data-label="t('project.noProjects')" :pagination="{ rowsPerPage: 50 }" :rows-per-page-options="[10, 20, 50, 100, 500]">
      <template #body="props">
        <q-tr :key="props.row.id" :props="props" class="cursor-pointer" @click="open(props.row.id)">
          <q-td key="label" :props="props" style="white-space: normal">
            <div class="row items-center no-wrap q-gutter-x-sm">
              <q-btn v-if="props.row.count" round flat dense color="primary" :aria-expanded="props.expand"
                :aria-label="t('project.previewTasks', { name: props.row.label })"
                :icon="props.expand ? 'expand_more' : 'chevron_right'" @click.stop="props.expand = !props.expand" />
              <LibraryIcon :icon="props.row.icon" :expanded="props.expand" />
              <div class="col" style="overflow-wrap: anywhere">
                <q-item-label class="text-weight-medium">{{ props.row.label }}</q-item-label>
                <q-item-label caption lines="2">{{ props.row.description }}</q-item-label>
              </div>
            </div>
          </q-td>
          <q-td key="count" :props="props">{{ props.row.count }}</q-td>
          <q-td key="actions" :props="props">
            <q-btn flat round dense color="primary" icon="list" :aria-label="t('project.openTasks', { name: props.row.label })"
              :disable="selecting" @click.stop="open(props.row.id)" />
            <q-btn flat round dense color="primary" :icon="props.row.can_manage ? 'edit' : 'visibility'"
              :aria-label="props.row.label" @click.stop="editing = props.row.id" />
          </q-td>
        </q-tr>
        <q-tr v-if="props.expand" :key="'tasks-' + props.row.id">
          <q-td colspan="3" style="white-space: normal">
            <TaskChildren :parent-id="0" :project-id="props.row.id" :trackers="trackers" />
          </q-td>
        </q-tr>
      </template>
    </q-table>
    <TaskDialog v-if="allowed && selectedTask" v-model:task-id="selectedTask" @close="selectedTask = undefined" />
    <ProjectDialog v-if="allowed && editing !== undefined" :id="editing || undefined" @saved="refresh" @close="editing = undefined" />
  </q-page>
</template>
<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import type { QTableColumn } from 'quasar'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { navigationIcon } from '@/core/navigation'
import { LibraryIcon, PageHeader } from '@/core/util'
import ProjectDialog from '../components/ProjectDialog.vue'
import { TaskDialog, useTaskDialog } from '../useTaskDialog'
import TaskChildren from '../components/TaskChildren.vue'
import { projectService, type CatalogItem, type ProjectRow } from '../service'
import { useProjectReader } from '../useProjectReader'

const { t } = useI18n()
const router = useRouter(), access = usePrivilegeStore()
const { allowed, revision, refresh } = useProjectReader()
const rows = shallowRef<ProjectRow[]>([])
const { selectedTask } = useTaskDialog()
const trackers = shallowRef<CatalogItem[]>([])
const editing = ref<number>()
const loading = ref(false), failed = ref(false), selecting = ref(false)
const columns = computed<QTableColumn[]>(() => [
  { name: 'label', field: 'label', label: t('project.project'), align: 'left', sortable: true },
  { name: 'count', field: 'count', label: t('project.cards.tasks'), sortable: true },
  { name: 'actions', field: 'id', label: '' },
])
watch([allowed, revision], async ([readable], _, cleanup) => {
  rows.value = []
  loading.value = readable
  failed.value = false
  if (!readable) return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  try {
    const [data, catalog] = await Promise.all([
      projectService.projects(controller.signal), projectService.catalog(controller.signal),
    ])
    if (controller.signal.aborted) return
    rows.value = data
    trackers.value = catalog.trackers
  } catch { if (!controller.signal.aborted) failed.value = true }
  finally { if (!controller.signal.aborted) loading.value = false }
}, { immediate: true })
async function open(id: number) {
  if (selecting.value) return
  selecting.value = true
  try {
    await projectService.selectProject(id)
    await router.push('/project')
  } catch { failed.value = true }
  finally { selecting.value = false }
}
</script>
