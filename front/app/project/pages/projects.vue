<template>
  <q-page class="q-pa-md">
    <PageHeader :icon="navigationIcon('folder')" :title="t('project.projects')" />
    <div v-if="allowed && (access.hasPrivilege(privileges.PROJECT_EDIT) || rows.length > 1)" class="row items-center q-mb-md project-actions">
      <q-select v-if="rows.length > 1" v-model="pagination.sortBy" :options="columns" option-value="name"
        emit-value map-options dense outlined :label="t('project.sortBy')" @update:model-value="pagination.page = 1">
        <template #after>
          <q-btn flat round dense :icon="pagination.descending ? 'arrow_downward' : 'arrow_upward'"
            :aria-label="t('project.reverseSort')" @click="pagination.descending = !pagination.descending; pagination.page = 1" />
        </template>
      </q-select>
      <ListPagination :page="pagination.page" :page-size="pagination.rowsPerPage" :total="rows.length"
        :loading="loading" :label="t('project.projects')" :page-size-label="t('project.perPage')"
        @update:page="pagination.page = $event" @update:page-size="pagination.rowsPerPage = $event; pagination.page = 1" />
      <q-btn v-if="access.hasPrivilege(privileges.PROJECT_EDIT)" color="primary" icon="add"
        :label="t('project.newProject')" @click="editing = 0" />
    </div>
    <q-linear-progress v-if="access.loading || loading" indeterminate :aria-label="t('common.loading')" />
    <q-banner v-else-if="!allowed" role="alert">{{ t('project.cards.unavailable') }}</q-banner>
    <q-banner v-else-if="failed" role="alert">
      {{ t('project.error') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
    </q-banner>
    <q-banner v-else-if="!rows.length">{{ t('project.noProjects') }}</q-banner>
    <q-table v-else grid hide-header hide-bottom flat row-key="id" class="projects-grid"
      :rows="rows" :columns="columns" v-model:pagination="pagination"
      :rows-per-page-options="[10, 20, 50, 100, 500]">
      <template #item="{ row }">
        <ProjectCard :key="row.id" :project="row" :selecting="selecting"
          @open="open(row.id)" @edit="editing = row.id" />
      </template>
    </q-table>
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
import { ListPagination, PageHeader } from '@/core/util'
import ProjectDialog from '../components/ProjectDialog.vue'
import ProjectCard from '../components/ProjectCard.vue'
import { projectService, type ProjectRow } from '../service'
import { useProjectReader } from '../useProjectReader'
import { useProjectSession } from '../projectSession'

const { t } = useI18n()
const session = useProjectSession()
const router = useRouter(), access = usePrivilegeStore()
const { allowed, revision, refresh } = useProjectReader()
const rows = shallowRef<ProjectRow[]>([])
const editing = ref<number>()
const loading = ref(false), failed = ref(false), selecting = ref(false)
const pagination = ref({ page: 1, rowsPerPage: 50, sortBy: 'label', descending: false })
const columns = computed<QTableColumn[]>(() => [
  { name: 'label', field: 'label', label: t('project.project'), align: 'left', sortable: true },
  { name: 'count', field: 'count', label: t('project.cards.tasks'), sortable: true },
])
watch([allowed, revision], async ([readable], _, cleanup) => {
  rows.value = []
  loading.value = readable
  failed.value = false
  if (!readable) return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  try {
    const data = await projectService.projects(controller.signal)
    if (controller.signal.aborted) return
    rows.value = data
    if (session.projectId && !data.some(row => row.id === session.projectId)) session.select()
    pagination.value.page = Math.min(pagination.value.page, Math.max(1, Math.ceil(data.length / pagination.value.rowsPerPage)))
  } catch { if (!controller.signal.aborted) failed.value = true }
  finally { if (!controller.signal.aborted) loading.value = false }
}, { immediate: true })
async function open(id: number) {
  if (selecting.value) return
  selecting.value = true
  try {
    session.select(id)
    await router.push({ path: '/project', query: { project_id: id } })
  } catch { failed.value = true }
  finally { selecting.value = false }
}
</script>
<style scoped>
.project-actions { gap: 8px; }
.project-actions > .q-btn { margin-left: auto; }
.projects-grid :deep(.q-table__grid-content) {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(100%, 510px), 1fr));
  gap: 16px;
  width: 100%;
}
</style>
