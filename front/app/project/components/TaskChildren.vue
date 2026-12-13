<template>
  <div>
    <q-linear-progress v-if="loading" indeterminate :aria-label="t('common.loading')" />
    <q-banner v-else-if="error" role="alert">
      {{ t('project.error') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="load" /></template>
    </q-banner>
    <TaskTree :project-id="projectId" v-else-if="result?.items.length" :tasks="result.items" :trackers="trackers" />
    <div v-else class="q-pa-sm">{{ t('project.empty') }}</div>
    <ListPagination :page="pagination.page" :page-size="pagination.rowsPerPage" :total="pagination.rowsNumber"
      :loading="loading" :label="t('project.pages')" :page-size-label="t('project.perPage')"
      @update:page="pagination.page = $event; load()" @update:page-size="pagination.rowsPerPage = $event; pagination.page = 1; load()" />
  </div>
</template>
<script setup lang="ts">
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ListPagination, usePaginatedQuery } from '@/core/util'
import { projectService, type CatalogItem } from '../service'
import TaskTree from './TaskTree.vue'
const { parentId, projectId } = defineProps<{ parentId: number; projectId?: number; trackers: CatalogItem[] }>()
const { t } = useI18n()
const pagination = ref({ page: 1, rowsPerPage: 50, rowsNumber: 0 })
const { result, loading, error, load } = usePaginatedQuery(pagination, ({ page, rowsPerPage }) =>
  projectService.list({ project_id: projectId, parent_id: parentId, page, page_size: rowsPerPage }))
watch(() => [parentId, projectId], load, { immediate: true })
</script>
