<template>
  <ProjectsPage v-if="showProjects" />
  <q-page v-else class="q-pa-md">
    <PageHeader :icon="navigationIcon('assignment')" :title="t('nav.project')" :description="t('nav.project_desc')"
      help-key="project" :help-text="t('contextHelpPages.project')" />
    <div v-if="allowed" class="row items-center">
      <div class="row items-center col-12 col-md-5 no-wrap q-my-sm">
        <q-btn outline color="primary" icon="arrow_back" :label="t('project.projects')"
          class="q-mr-md" to="/project/projects" />
        <ProjectSelect large class="col" :model-value="catalog ? current?.id ?? 0 : undefined"
          :options="[{ id: 0, icon: null, label: t('project.allProjects') }, ...(catalog?.projects ?? [])]"
          :disable="!catalog" @update:model-value="selectProject">
          <template #append>
            <q-btn flat round dense color="primary" icon="edit" :disable="!current"
              :aria-label="t('project.openProject')" @click.stop="editing = current?.id">
              <q-tooltip>{{ t('project.openProject') }}</q-tooltip>
            </q-btn>
          </template>
        </ProjectSelect>
      </div>
      <div class="row items-center no-wrap col-12 col-md" :class="$q.screen.lt.md ? 'q-mt-sm' : 'q-ml-md'">
        <q-tabs v-model="view" :dense="$q.screen.lt.md"
          class="col text-primary" :class="{ 'compact-tabs': $q.screen.lt.md }"
          align="left" active-color="primary" indicator-color="primary"
          :aria-label="t('project.view')">
          <q-tab v-for="(icon, name) in views" :key="name" :name="name" :icon="icon" :label="t('project.' + name)" />
        </q-tabs>
        <q-btn v-if="catalog && !writable.length && access.hasPrivilege(privileges.PROJECT_EDIT)" color="primary" icon="add"
          :label="t('project.newProject')" @click="editing = 0" />
        <q-btn v-if="canCreate && $q.screen.lt.md" flat round color="primary" icon="add_circle_outline" :disable="!catalog"
          :aria-label="t('project.newTask')" aria-haspopup="dialog" @click="startCreation" />
        <q-btn v-else-if="canCreate" color="primary" icon="add_circle_outline" :disable="!catalog" :label="t('project.newTask')"
          :aria-label="t('project.newTask')" aria-haspopup="dialog" @click="startCreation" />
      </div>
    </div>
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
      <q-card flat bordered role="group" aria-labelledby="task-filters-title" class="q-mt-sm q-pa-md">
        <div class="row items-center">
          <q-btn v-if="$q.screen.lt.md" id="task-filters-title" color="primary" no-caps align="left" class="col"
            icon="filter_list" :label="t('project.filters')" :icon-right="filtersOpen ? 'expand_less' : 'expand_more'"
            :aria-expanded="filtersOpen" aria-controls="task-filters" @click="filtersOpen = !filtersOpen" />
          <template v-else>
            <q-icon name="filter_list" color="primary" size="sm" class="q-mr-sm" />
            <h2 id="task-filters-title" class="col text-subtitle1 text-weight-medium q-ma-none">{{ t('project.filters') }}</h2>
          </template>
          <q-btn v-if="filtered" flat round dense icon="filter_alt_off" :aria-label="t('project.reset')" @click="clearFilters">
            <q-tooltip>{{ t('project.reset') }}</q-tooltip>
          </q-btn>
        </div>
        <div id="task-filters" v-show="!$q.screen.lt.md || filtersOpen" class="q-pt-sm">
          <div class="row q-col-gutter-sm items-center">
            <q-select v-if="catalog" v-model="status" outlined dense clearable emit-value map-options class="col-12 col-md-3"
              :label="t('project.statusFilter')" :options="catalog.statuses" option-value="code" :option-label="statusOptionLabel" />
            <q-input v-model="search" class="col-12 col-md" dense outlined clearable :debounce="300" :label="t('project.search')">
              <template #prepend><q-icon name="search" /></template>
            </q-input>
            <q-toggle v-model="mine" :label="t('project.mine')" />
          </div>
          <div v-if="catalog" class="row q-col-gutter-sm q-mt-xs">
            <OwnerSelect v-model="owner" class="col-12 col-md-3" clearable :options="owners" :label="t('project.owner')" />
            <q-select v-model="priority" outlined dense clearable class="col-12 col-md-3" :label="t('project.priorityFilter')"
              :options="['HIGH','NORMAL','LOW']" :option-label="priorityLabel" />
            <q-select v-model="tracker" outlined dense clearable emit-value map-options class="col-12 col-md-3" :label="t('project.trackerFilter')"
              :options="catalog.trackers" option-value="id" :option-label="catalogLabel" />
            <CategorySelect v-model="category" class="col-12 col-md-3" filter :categories="catalog.categories" />
            <TopicSelect v-if="access.hasAnyPrivilege([privileges.TOPIC_ACCESS, privileges.TOPIC_EDIT])" v-model="topic"
              outlined dense class="col-12 col-md-3" :label="t('project.topic')" />
            <q-input v-model="due" class="col-12 col-md-3" type="date" stack-label outlined dense clearable :label="t('project.dueBefore')" />
          </div>
        </div>
      </q-card>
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
          <TaskTree v-else :project-id="current?.id" :tasks="result.items" :trackers="catalog.trackers" />
        </template>
        <ListPagination :page="pagination.page" :page-size="pagination.rowsPerPage" :total="pagination.rowsNumber"
          :loading="loading" :label="t('project.pages')" :page-size-label="t('project.perPage')"
          @update:page="pagination.page = $event; load()" @update:page-size="pagination.rowsPerPage = $event; pagination.page = 1; load()" />
      </div>
    </template>
  </q-page>
  <ProjectDialog v-if="allowed && editing !== undefined" :id="editing || undefined" @saved="refresh" @close="editing = undefined" />
  <TaskDialog v-if="selectedTask || draft" v-model:task-id="selectedTask" :draft="draft"
    @created="created" @close="selectedTask = undefined; draft = undefined" />
</template>

<script setup lang="ts">
import { TaskDialog, useTaskDialog } from '../useTaskDialog'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { navigationIcon } from '@/core/navigation'
import { PageHeader, ListPagination, usePaginatedQuery } from '@/core/util'
import { OwnerSelect, type OwnerOption } from '@/app/share'
import { TopicSelect } from '@/app/topic'
import { projectService, type ProjectCatalog, type ProjectDetail, type ProjectFilters, type TaskStatus, type Priority } from '../service'
import { useProjectReader } from '../useProjectReader'
import { useProjectSession } from '../projectSession'
import ProjectsPage from './projects.vue'
import { useProjectLabels } from '../presentation'
import ProjectDialog from '../components/ProjectDialog.vue'
import CategorySelect from '../components/CategorySelect.vue'
import ProjectSelect from '../components/ProjectSelect.vue'
import TaskTree from '../components/TaskTree.vue'
import Kanban from '../components/Kanban.vue'
import Gantt from '../components/Gantt.vue'

const { t } = useI18n()
const { selectedTask, openTask } = useTaskDialog()
const { allowed, revision, refresh } = useProjectReader()
const { priorityLabel, catalogLabel, statusOptionLabel } = useProjectLabels()
const router = useRouter(), route = useRoute(), access = usePrivilegeStore()
const view = ref('list')
const views = { list: 'format_list_bulleted', kanban: 'view_kanban', gantt: 'view_timeline' }
const parentId = computed(() => Number(route.query.parent_id) || 0)
const catalog = shallowRef<ProjectCatalog>()
const parent = shallowRef<ProjectDetail>()
const owners = computed<OwnerOption[]>(() => (catalog.value?.principals ?? []).flatMap(p =>
  p.kind === 'team' ? [] : [{ ...p, kind: p.kind }]))
const contextFailed = ref(false)
const session = useProjectSession()
watch(() => route.query.project_id, value => {
  if (typeof value === 'string' && /^[1-9]\d{0,9}$/.test(value) && Number(value) <= 2147483647) {
    session.select(Number(value))
  }
}, { immediate: true })
const acrossProjects = computed(() => route.query.mine === '1' || !!route.query.topic_id || route.query.all === '1')
const showProjects = computed(() => !session.projectId && !parentId.value && !acrossProjects.value)
const editing = ref<number>()
const writable = computed(() => catalog.value?.projects.filter(p => p.can_write) ?? [])
const current = computed(() => {
  if (parentId.value) return catalog.value?.projects.find(p => p.id === parent.value?.project_id)
  if (acrossProjects.value) return undefined
  return catalog.value?.projects.find(p => p.id === session.projectId)
})
function selectProject(id: number) {
  if (!id) {
    void router.replace({ path: '/project', query: { all: '1' } })
    return
  }
  session.select(id)
  void router.replace({ path: '/project', query: { project_id: id } })
}
watch([allowed, revision, parentId, showProjects], async ([readable, , id, browsing], _, cleanup) => {
  catalog.value = undefined
  parent.value = undefined
  contextFailed.value = false
  if (!readable || browsing) return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  const { signal } = controller
  try {
    const [data, branch] = await Promise.all([
      projectService.taskCatalog(signal), id ? projectService.get(id, signal) : undefined,
    ])
    if (signal.aborted) return
    if (session.projectId && !data.projects.some(project => project.id === session.projectId)) session.select()
    if (showProjects.value) return
    catalog.value = data
    parent.value = branch
  } catch {
    if (!signal.aborted) contextFailed.value = true
  }
}, { immediate: true })

const filtersOpen = ref(false)
const mine = ref(false), search = ref(''), owner = ref(''), due = ref('')
const topic = ref<string | null>(null)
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
}, { immediate: true })

const filtered = computed(() => Boolean(mine.value || search.value || owner.value || due.value || topic.value ||
  status.value || priority.value || tracker.value || category.value))
const filters = computed<ProjectFilters>(() => {
  const [kind, id] = owner.value.split(':')
  return {
    project_id: current.value?.id,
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
let previousFilters: ProjectFilters | undefined
watch([catalog, filters], ([ready, query]) => {
  reset()
  if (!ready || showProjects.value || (!query.project_id && !acrossProjects.value && !parentId.value)) return
  if (JSON.stringify(query) !== JSON.stringify(previousFilters)) pagination.value.page = 1
  previousFilters = query
  void load()
}, { immediate: true })

const canCreate = computed(() => access.hasPrivilege(privileges.PROJECT_EDIT) && writable.value.length > 0 && (!parentId.value || parent.value?.can_write))
const draft = shallowRef<{ catalog: ProjectCatalog; projectId: number; parent?: ProjectDetail }>()
function startCreation() {
  const project = current.value?.can_write ? current.value : writable.value[0]
  if (canCreate.value && catalog.value && project) draft.value = { catalog: catalog.value, projectId: project.id, parent: parent.value }
}
function created(id: number) {
  draft.value = undefined
  openTask(id)
  refresh()
}
watch([parentId, allowed, () => session.projectId, () => access.hasPrivilege(privileges.PROJECT_EDIT)], () => {
  draft.value = undefined
})
</script>

<style scoped>
.q-tabs.q-tabs--dense.compact-tabs :deep(.q-tab) {
  min-height: 44px;
  padding-inline: 8px;
}

.q-tabs.q-tabs--dense.compact-tabs :deep(.q-tab__content) {
  gap: 4px;
}

.q-tabs.q-tabs--dense.compact-tabs :deep(.q-tab__icon) {
  font-size: 20px;
}

.q-tabs.q-tabs--dense.compact-tabs :deep(.q-tab__label) {
  font-size: 0.875rem;
}
</style>
