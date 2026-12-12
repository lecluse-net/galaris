<template>
  <q-page class="q-pa-md">
    <PageHeader :icon="navigationIcon('assignment')" :title="t('nav.project')" :description="t('nav.project_desc')"
      help-key="project" :help-text="t('contextHelpPages.project')">
    </PageHeader>
    <q-tabs v-if="allowed" v-model="view" class="text-primary" align="left" active-color="primary" indicator-color="primary"
      :aria-label="t('project.view')">
      <q-tab v-for="(icon, name) in views" :key="name" :name="name" :icon="icon" :label="t('project.' + name)" />
    </q-tabs>
    <q-separator v-if="allowed" class="q-mb-md" />
    <q-linear-progress v-if="access.loading" indeterminate :aria-label="t('common.loading')" />
    <q-banner v-else-if="!allowed" role="alert">{{ t('project.cards.unavailable') }}</q-banner>
    <template v-else>
      <q-breadcrumbs v-if="parentId" class="q-mb-md">
        <q-breadcrumbs-el icon="account_tree" :label="t('project.root')" to="/project" />
        <q-breadcrumbs-el v-for="ancestor in parent?.ancestors" :key="ancestor.id" :label="ancestor.title"
          :to="{ path: '/project', query: { parent_id: ancestor.id } }" />
        <q-breadcrumbs-el v-if="parent" :label="parent.title" :href="`/project/${parent.id}`" @click="openTask(parent.id, $event)" />
      </q-breadcrumbs>
      <q-banner v-if="contextFailed" role="alert">
        {{ t('project.error') }}
        <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
      </q-banner>
      <div class="row items-center q-mb-sm">
        <h2 class="text-h6 text-weight-medium q-ma-none col">{{ t('project.cards.tasks') }}</h2>
        <q-btn v-if="canCreate" color="primary" icon="add_circle_outline" :disable="!catalog"
          :label="t('project.newTask')" aria-haspopup="dialog" @click="startCreation" />
      </div>
      <q-separator />
      <q-expansion-item dense default-opened switch-toggle-side :label="t('project.filters')" header-class="q-px-none">
        <div class="q-pb-sm">
          <div class="row q-col-gutter-sm items-center">
            <q-select v-if="catalog" v-model="status" outlined dense clearable emit-value map-options class="col-12 col-md-3"
              :label="t('project.statusFilter')" :options="catalog.statuses" option-value="code" :option-label="statusOptionLabel" />
            <q-input v-model="search" class="col-12 col-md" dense outlined clearable :debounce="300" :label="t('project.search')">
              <template #prepend><q-icon name="search" /></template>
            </q-input>
            <q-btn flat round color="primary" icon="filter_list" :aria-label="t('project.filters')" :aria-expanded="moreFilters" @click="moreFilters = !moreFilters" />
            <q-toggle v-model="mine" :label="t('project.mine')" />
            <q-btn v-if="filtered" flat round icon="filter_alt_off" :aria-label="t('project.reset')" @click="clearFilters" />
          </div>
          <div v-if="catalog && moreFilters" class="row q-col-gutter-sm q-mt-xs">
            <OwnerSelect v-model="owner" class="col-12 col-md-3" clearable :options="owners" :label="t('project.owner')" />
            <q-select v-model="priority" outlined dense clearable class="col-12 col-md-3" :label="t('project.priorityFilter')"
              :options="['HIGH','NORMAL','LOW']" :option-label="priorityLabel" />
            <q-select v-model="tracker" outlined dense clearable emit-value map-options class="col-12 col-md-3" :label="t('project.trackerFilter')"
              :options="catalog.trackers" option-value="id" :option-label="catalogLabel" />
            <q-select v-model="category" outlined dense clearable emit-value map-options class="col-12 col-md-3" :label="t('project.category')"
              :options="catalog.categories" option-value="id" option-label="label" />
            <TopicSelect v-if="access.hasAnyPrivilege([privileges.TOPIC_ACCESS, privileges.TOPIC_EDIT])" v-model="topic"
              outlined dense class="col-12 col-md-3" :label="t('project.topic')" />
            <q-input v-model="due" class="col-12 col-md-3" type="date" stack-label outlined dense clearable :label="t('project.dueBefore')" />
          </div>
        </div>
      </q-expansion-item>
      <q-separator />
      <div class="q-mt-md">
        <q-linear-progress v-if="loading || !catalog && !contextFailed" indeterminate :aria-label="t('common.loading')" />
        <q-banner v-else-if="error" role="alert">
          {{ t('project.error') }}
          <template #action><q-btn color="primary" :label="t('common.retry')" @click="load" /></template>
        </q-banner>
        <template v-else-if="catalog && result">
          <Kanban v-if="view === 'kanban'" :tasks="result.items" :catalog="catalog" @changed="refresh" />
          <div v-else-if="!result.items.length" class="text-center q-pa-lg">{{ t('project.empty') }}</div>
          <Gantt v-else-if="view === 'gantt'" :tasks="result.items" />
          <TaskTree v-else :tasks="result.items" :trackers="catalog.trackers" />
        </template>
        <ListPagination :page="pagination.page" :page-size="pagination.rowsPerPage" :total="pagination.rowsNumber"
          :loading="loading" :label="t('project.pages')" :page-size-label="t('project.perPage')"
          @update:page="pagination.page = $event; load()" @update:page-size="pagination.rowsPerPage = $event; pagination.page = 1; load()" />
      </div>
    </template>
  </q-page>
  <TaskDialog v-if="selectedTask || draft" :task-id="selectedTask" :draft="draft"
    @created="created" @close="selectedTask = undefined; draft = undefined" />
</template>

<script setup lang="ts">
import { TaskDialog, useTaskDialog } from '../useTaskDialog'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { navigationIcon } from '@/core/navigation'
import { PageHeader, ListPagination, usePaginatedQuery } from '@/core/util'
import { OwnerSelect, type OwnerOption } from '@/app/share'
import { TopicSelect } from '@/app/topic'
import { projectService, type ProjectCatalog, type ProjectDetail, type ProjectFilters, type TaskStatus, type Priority } from '../service'
import { useProjectReader } from '../useProjectReader'
import { useProjectLabels } from '../presentation'
import TaskTree from '../components/TaskTree.vue'
import Kanban from '../components/Kanban.vue'
import Gantt from '../components/Gantt.vue'

const { t } = useI18n()
const { selectedTask, openTask } = useTaskDialog()
const { allowed, revision, refresh } = useProjectReader()
const { priorityLabel, catalogLabel, statusOptionLabel } = useProjectLabels()
const route = useRoute(), access = usePrivilegeStore()
const view = ref('list')
const views = { list: 'format_list_bulleted', kanban: 'view_kanban', gantt: 'view_timeline' }
const parentId = computed(() => Number(route.query.parent_id) || 0)
const catalog = shallowRef<ProjectCatalog>()
const parent = shallowRef<ProjectDetail>()
const owners = computed<OwnerOption[]>(() => (catalog.value?.principals ?? []).flatMap(p =>
  p.kind === 'team' ? [] : [{ ...p, kind: p.kind }]))
const contextFailed = ref(false)
watch([allowed, revision, parentId], async ([readable, , id], _, cleanup) => {
  catalog.value = undefined
  parent.value = undefined
  contextFailed.value = false
  if (!readable) return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  const { signal } = controller
  try {
    const [data, branch] = await Promise.all([
      projectService.catalog(signal), id ? projectService.get(id, signal) : undefined,
    ])
    if (signal.aborted) return
    catalog.value = data
    parent.value = branch
  } catch {
    if (!signal.aborted) contextFailed.value = true
  }
}, { immediate: true })

const mine = ref(false), search = ref(''), owner = ref(''), due = ref('')
const topic = ref<string | null>(null), moreFilters = ref(false)
const status = ref<TaskStatus | null>(null), priority = ref<Priority | null>(null)
const tracker = ref<number | null>(null), category = ref<number | null>(null)
function clearFilters() {
  mine.value = false
  search.value = owner.value = due.value = ''
  topic.value = priority.value = status.value = tracker.value = category.value = null
}
watch(() => route.query, query => {
  clearFilters()
  mine.value = query.mine === '1'
  topic.value = typeof query.topic_id === 'string' ? query.topic_id : null
  moreFilters.value = Boolean(topic.value)
}, { immediate: true })

const filtered = computed(() => Boolean(mine.value || search.value || owner.value || due.value || topic.value ||
  status.value || priority.value || tracker.value || category.value))
const filters = computed<ProjectFilters>(() => {
  const [kind, id] = owner.value.split(':')
  return {
    parent_id: parentId.value || (!filtered.value || view.value === 'kanban' ? 0 : undefined),
    mine: mine.value || undefined, search: search.value?.trim() || undefined,
    owner_agent_id: kind === 'agent' ? Number(id) : undefined, owner_user_id: kind === 'user' ? Number(id) : undefined,
    status: status.value ?? undefined, priority: priority.value ?? undefined, due_before: due.value || undefined,
    topic_id: topic.value ?? undefined, tracker_id: tracker.value ?? undefined, category_id: category.value ?? undefined,
  }
})
const pagination = ref({ page: 1, rowsPerPage: 50, rowsNumber: 0 })
const { result, loading, error, load, reset } = usePaginatedQuery(pagination, ({ page, rowsPerPage }) =>
  projectService.list({ ...filters.value, page, page_size: rowsPerPage }))
watch([allowed, filters, revision], ([readable, current], [, previous]) => {
  reset()
  if (current !== previous) pagination.value.page = 1
  if (readable) void load()
}, { immediate: true })

const canCreate = computed(() => access.hasPrivilege(privileges.PROJECT_EDIT) && (!parentId.value || parent.value?.can_write))
const draft = shallowRef<{ catalog: ProjectCatalog; parent?: ProjectDetail }>()
function startCreation() {
  if (canCreate.value && catalog.value) draft.value = { catalog: catalog.value, parent: parent.value }
}
function created(id: number) {
  draft.value = undefined
  openTask(id)
  refresh()
}
watch([parentId, allowed, () => access.hasPrivilege(privileges.PROJECT_EDIT)], () => {
  draft.value = undefined
})
</script>
