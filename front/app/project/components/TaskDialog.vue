<template>
  <q-dialog :model-value="true" :allow-focus-outside="previewing" :no-esc-dismiss="previewing" :maximized="fullscreen" :aria-label="heading" @hide="emit('close')">
    <q-card class="galaris-dialog-card project-detail"
      :style="fullscreen ? undefined : { width: draft ? '800px' : 'min(94vw, 1440px)', maxWidth: '94vw', height: '92vh', maxHeight: '92vh' }">
      <q-resize-observer :debounce="0" @resize="dialogWidth = $event.width" />
      <DialogHeader :title="heading" icon="assignment">
        <template #actions>
          <div v-if="id && allowed" class="task-tools row items-center no-wrap">
            <TaskSearch :key="id" class="col" :current="id" :busy="busy" @select="emit('update:taskId', $event)" />
            <template v-if="task && screen.lt.md && !showActivity">
              <q-btn v-for="{ name, icon, label } in shortcuts" :key="name" flat round dense :icon="icon"
                :aria-label="label" @click="tab = name; mobileActivity = true">
                <q-tooltip>{{ label }}</q-tooltip>
              </q-btn>
            </template>
          </div>
          <q-btn v-if="screen.lt.md && showActivity" flat round dense icon="arrow_back"
            :aria-label="t('common.back')" @click="mobileActivity = false" />
          <CopyResourceReference v-if="task" :uri="task.resource_uri" />
          <q-btn v-if="!draft" flat round dense icon="refresh" :aria-label="t('common.retry')" :disable="busy" @click="refresh" />
        </template>
      </DialogHeader>
      <q-banner v-if="failed && !draft" role="alert" class="text-negative">
        {{ t('project.saveError') }}
        <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
      </q-banner>
      <q-splitter class="task-workspace col" :class="{ 'single-pane': !sideBySide }"
        :model-value="sideBySide ? Math.min(split, maxSplit) : showActivity ? 0 : 100"
        :limits="sideBySide ? [40, maxSplit] : [0, 100]" :disable="!sideBySide"
        @update:model-value="split = $event">
        <template #before>
          <div v-show="!showActivity || sideBySide" class="column no-wrap fit">
            <div class="galaris-dialog-body q-pa-md">
              <q-linear-progress v-if="loading || access.loading" indeterminate :aria-label="t('common.loading')" />
              <q-banner v-if="unavailable || !allowed && !access.loading" role="alert">
                {{ t('project.cards.unavailable') }}
                <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
              </q-banner>
              <template v-if="draft">
                <q-banner v-if="failed" role="alert" class="text-negative">{{ t('project.saveError') }}</q-banner>
                <div v-if="draft.parent && !draft.parent.has_children" class="text-caption q-mb-sm">{{ t('project.impact') }}</div>
                <TaskProperties ref="editor" :form-id="formId" :parent-task="draft.parent"
                  :catalog="draft.catalog" :project-id="draft.projectId" :busy="busy" :mutate="mutate" />
              </template>
              <template v-else-if="task && catalog">
                <q-breadcrumbs v-if="task.ancestors.length > 1" class="q-mb-sm">
                  <q-breadcrumbs-el v-for="ancestor in task.ancestors" :key="ancestor.id" :label="ancestor.title"
                    :href="'/project/' + ancestor.id" @click="openTask(ancestor.id, $event)" />
                  <q-breadcrumbs-el :label="'#' + task.id" />
                </q-breadcrumbs>
                <article :class="screen.lt.md ? 'q-pb-sm' : 'q-py-sm'">
                  <TaskContextFields v-if="!task.can_write" :parent-task="parentTask">
                    <q-input dense outlined readonly :label="t('project.trackerFilter')" :model-value="tracker ? catalogLabel(tracker) : t('project.cards.task')" />
                    <q-input dense outlined readonly :label="t('project.project')" :model-value="catalog.projects.find(p => p.id === task?.project_id)?.label ?? '—'" />
                  </TaskContextFields>
                  <h2 v-if="!task.can_write" class="text-h5 text-weight-bold q-ma-none">{{ task.title }}</h2>
                  <TaskProperties v-if="task.can_write" ref="editor" :form-id="formId"
                    :task="task" :parent-task="parentTask" :catalog="catalog" :busy="busy" :mutate="mutate" @time="logging = true" />
                  <div v-else class="row q-mt-md">
                    <dl class="col-12 col-md-6">
                      <dt>{{ t('project.statusFilter') }}</dt>
                      <dd><StatusBadge :tone="task.progress === 100 ? 'success' : task.status === 'NEW' ? 'neutral' : 'active'" :label="statusLabel(task)" /></dd>
                      <dt>{{ t('project.priorityFilter') }}</dt><dd>{{ priorityLabel(task.priority) }}</dd>
                      <dt>{{ t('project.owner') }}</dt><dd>{{ task.owner_label }}</dd>
                      <template v-if="category"><dt>{{ t('project.category') }}</dt><dd><LibraryIcon :icon="category.icon" size="18px" /> {{ category.label }}</dd></template>
                    </dl>
                    <dl class="col-12 col-md-6">
                      <dt>{{ t('project.detail.start') }}</dt><dd>{{ task.start_date ? dateLabel(task.start_date) : '—' }}</dd>
                      <dt>{{ t('project.detail.due') }}</dt><dd>{{ task.due_date ? dateLabel(task.due_date) : '—' }}</dd>
                      <dt>{{ t('project.detail.progressLabel') }}</dt>
                      <dd class="row items-center no-wrap">
                        <q-linear-progress class="progress q-mr-sm" rounded size="9px" :value="task.progress / 100" :aria-label="t('project.detail.progress')" />
                        {{ task.progress }}%
                      </dd>
                      <dt>{{ t('project.detail.time') }}</dt>
                      <dd><q-btn outline :color="$q.dark.isActive ? 'solaire-orange' : 'warning'" class="bg-white solaire-warning-action" icon="timer" no-caps :label="t('project.detail.duration', { minutes: task.minutes })"
                        :aria-label="t('project.detail.time')" @click="logging = true" /></dd>
                    </dl>
                  </div>
                  <div v-for="blocker in blockers" :key="blocker.target_id" class="row items-center">
                    <q-icon name="warning" color="warning" class="q-mr-sm" />
                    <a :href="'/project/' + blocker.target_id" @click="openTask(blocker.target_id, $event)">{{ t('project.blocker', { id: blocker.target_id }) }} {{ blocker.title }}</a>
                  </div>
                  <q-separator class="q-my-sm" />
                  <RichText v-if="!task.can_write && task.description" :content="task.description" />
                  <div v-else-if="!task.can_write" class="text-caption">{{ t('project.detail.noDescription') }}</div>
                  <TaskAttachment @previewing="previewing = $event" :key="task.id" :task="task" :busy="busy" :editable="task.can_write" :mutate="mutate" />
                  <q-separator class="q-my-sm" />
                  <TaskSubtasks :projects="catalog.projects" :task="task" :children="children" :total="childCount" :busy="busy" :mutate="mutate" />
                  <q-separator class="q-my-sm" />
                  <TaskLinks :task="task" :busy="busy" :mutate="mutate" />
                </article>
              </template>
            </div>
            <q-card-actions v-if="draft || task?.can_write" align="right" class="galaris-dialog-actions">
              <q-btn v-if="draft" v-close-popup color="primary" :disable="busy" :label="t('common.cancel')" />
              <q-btn v-else color="primary" :disable="busy || !editor?.dirty" :label="t('common.cancel')" @click="editor?.reset()" />
              <q-btn color="primary" type="submit" :form="formId" :disable="!editor?.canSave" :loading="saving && !!draft" :label="t(draft ? 'project.create' : 'common.save')" />
            </q-card-actions>
          </div>
        </template>
        <template #separator>
          <LibrarySplitterHandle v-if="sideBySide" :model-value="Math.min(split, maxSplit)" :limits="[40, maxSplit]"
            :label="t('project.detail.resize')" @update:model-value="split = $event" />
        </template>
        <template #after>
          <div v-if="task && catalog" v-show="showActivity" class="column no-wrap fit">
            <TaskActivity @previewing="previewing = $event" :key="task.id" v-model="tab" :task="task" :catalog="catalog" :busy="busy" :mutate="mutate"
              :can-chat="canChat" @reload="refresh" />
            <div v-if="canChat && chatStarted" v-show="chatVisible" class="col" role="tabpanel" :aria-label="t('chat.documentPanel.title')">
              <AgentConversationPanel compact :object-uri="task.resource_uri" :visible="chatVisible" @open-document="documentId = $event" />
            </div>
          </div>
        </template>
      </q-splitter>
    </q-card>
  </q-dialog>
  <TimeDialog v-if="logging && task && catalog" :task="task" :catalog="catalog" :busy="busy" :mutate="mutate" @close="logging = false" />
  <ResourceDetailDialog v-if="documentId" :target="{ kind: 'document', id: documentId, title: '' }" @close="documentId = undefined" />
  <TaskDialog v-if="selectedTask" v-model:task-id="selectedTask" @close="selectedTask = undefined" />
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, useId, watch } from 'vue'
import { useQuasar } from 'quasar'
import { isAxiosError } from 'axios'
import { useFileRevalidation } from '@/app/file_share/interface'
import { useTaskDialog } from '../useTaskDialog'
import { useI18n } from 'vue-i18n'
import { AUTH_TOKEN_CHANGED_EVENT } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { AgentConversationPanel, conversationPanel, ResourceDetailDialog, CopyResourceReference, DialogHeader, LibraryIcon, LibrarySplitterHandle, StatusBadge, RichText } from '@/core/util'
import TimeDialog from './TimeDialog.vue'
import TaskActivity from './TaskActivity.vue'
import TaskSearch from './TaskSearch.vue'
import TaskAttachment from './TaskAttachment.vue'
import TaskSubtasks from './TaskSubtasks.vue'
import TaskLinks from './TaskLinks.vue'
import TaskContextFields from './TaskContextFields.vue'
import TaskProperties from './TaskProperties.vue'
import { projectService, type ProjectCatalog, type ProjectDetail, type ProjectTask } from '../service'
import type { TaskMutation } from '../detailTypes'
import { useProjectLabels } from '../presentation'
import { useProjectReader } from '../useProjectReader'

const { taskId, draft } = defineProps<{
  taskId?: number
  draft?: { catalog: ProjectCatalog; projectId: number; parent?: ProjectDetail }
}>()
const { t } = useI18n()
const formId = useId()
const editor = ref<InstanceType<typeof TaskProperties>>()
const access = usePrivilegeStore()
const emit = defineEmits<{ close: []; 'update:taskId': [id: number]; created: [id: number] }>()
const { selectedTask, openTask } = useTaskDialog()
const childCount = ref(0)
const tab = ref('discussion'), logging = ref(false)
const { catalogLabel, dateLabel, statusLabel, priorityLabel } = useProjectLabels()
const { allowed, revision, refresh } = useProjectReader()
const id = computed(() => taskId)
const task = shallowRef<ProjectDetail>()
const catalog = shallowRef<ProjectCatalog>()
const canChat = computed(() => Boolean(conversationPanel) && access.hasPrivilege(privileges.CHAT_ACCESS))
const shortcuts = computed(() => [
  { name: 'discussion', icon: 'notes', label: t('project.detail.discussion') },
  { name: 'history', icon: 'history', label: t('project.detail.history') },
  { name: 'work', icon: 'play_circle_outline', label: t('project.detail.work') },
  ...(canChat.value ? [{ name: 'conversation', icon: 'forum', label: t('chat.documentPanel.title') }] : []),
])
const splitLimit = 65
const split = ref(splitLimit), mobileActivity = ref(false), chatStarted = ref(false)
const dialogWidth = ref(0)
const previewing = ref(false)
const minActivityWidth = 526
const maxSplit = computed(() => {
  const width = dialogWidth.value
  if (!width) return 40
  // Reserve one pixel for the splitter between the two panels.
  return Math.max(40, Math.min(splitLimit, 100 * (width - minActivityWidth - 1) / width))
})
const documentId = ref<string>()
const { screen } = useQuasar()
const fullscreen = computed(() => screen.width < 1500)
const sideBySide = computed(() => !!task.value && screen.gt.sm)
const showActivity = computed(() => !!task.value && (sideBySide.value || mobileActivity.value))
const chatVisible = computed(() => showActivity.value && canChat.value && tab.value === 'conversation')
watch(chatVisible, visible => { if (visible) chatStarted.value = true })
watch(canChat, enabled => {
  if (!enabled) {
    chatStarted.value = false
    if (tab.value === 'conversation') tab.value = 'discussion'
  }
})
const children = shallowRef<ProjectTask[]>([])
const parentTask = computed(() => {
  const current = task.value
  if (!current?.parent_id) return current?.ancestors.at(-1)
  return current.ancestors.find(parent => parent.id === current.parent_id) ?? { id: current.parent_id }
})
const tracker = computed(() => catalog.value?.trackers.find(item => item.id === task.value?.tracker_id))
const category = computed(() => catalog.value?.categories.find(item => item.id === task.value?.category_id))
const heading = computed(() => draft ? t('project.newTask') : (tracker.value ? catalogLabel(tracker.value) : t('project.cards.task')) + ' #' + id.value)
const blockers = computed(() => task.value?.relations.filter(link => link.relation_type === 'BLOCKED_BY' && link.status !== 'CLOSED') ?? [])
const loading = ref(false), saving = ref(false), unavailable = ref(false), failed = ref(false)
const busy = computed(() => saving.value || loading.value)
let generation = 0
let retry: { key: string; event: string; files?: File[] } | undefined
let request: AbortController | undefined


function reset() {
  previewing.value = false
  logging.value = false
  chatStarted.value = mobileActivity.value = false
  tab.value = 'discussion'
  generation++
  request?.abort()
  retry = undefined
  task.value = undefined
  catalog.value = undefined
  children.value = []
  loading.value = saving.value = unavailable.value = failed.value = false
}

async function load() {
  request?.abort()
  if (!allowed.value || !id.value) return
  const { signal } = request = new AbortController()
  loading.value = true
  try {
    const [result, options, branch] = await Promise.all([
      projectService.get(id.value, signal), projectService.taskCatalog(signal),
      projectService.list({ parent_id: id.value, page_size: 10 }, signal),
    ])
    if (signal.aborted) return
    task.value = result
    catalog.value = options
    children.value = branch.items
    childCount.value = branch.total
    unavailable.value = false
  } catch {
    if (!signal.aborted) {
      task.value = undefined
      catalog.value = undefined
      children.value = []
      unavailable.value = true
    }
  } finally {
    if (!signal.aborted) loading.value = false
  }
}

// Project reconnects already reload the whole dialog. A file hint only needs
// the authorized task projection, without interrupting an edit or a save.
useFileRevalidation(() => {
  const snapshot = task.value
  if (!snapshot?.attachments.length || busy.value || !allowed.value) return
  request?.abort()
  const { signal } = request = new AbortController()
  void projectService.get(snapshot.id, signal).then(result => {
    if (!signal.aborted && !busy.value && task.value === snapshot) task.value = result
  }).catch((error: unknown) => {
    if (signal.aborted || busy.value || task.value !== snapshot) return
    if (!isAxiosError(error) || ![401, 403, 404, 410].includes(error.response?.status ?? 0)) return
    reset()
    unavailable.value = true
  })
})

watch([id, allowed], () => { reset(); void load() }, { immediate: true })
watch(revision, () => { if (!saving.value) void load() })
onMounted(() => window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, reset))
onBeforeUnmount(() => { reset(); window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, reset) })

const mutate: TaskMutation = async (action, changes, upload) => {
  const snapshot = task.value
  if (busy.value || (!snapshot && !(draft && action === 'create'))) return false
  const current = generation
  const key = JSON.stringify([action, changes])
  if (retry?.key !== key || retry.files?.length !== upload?.files.length || upload?.files.some((file, i) => file !== retry?.files?.[i])) {
    retry = { key, event: crypto.randomUUID(), files: upload?.files }
  }
  saving.value = true
  failed.value = false
  try {
    if (action === 'create') {
      const created = await projectService.create({
        ...changes, title: String(changes.title), parent_id: snapshot?.id ?? draft?.parent?.id,
      }, retry.event)
      if (!snapshot && current === generation) {
        emit('created', created.id)
        return true
      }
    } else if (snapshot && upload?.files.length) {
      await projectService.upload(snapshot.id, action, changes, retry.event, snapshot.lock_version, upload)
    } else if (snapshot) {
      await projectService.mutate(snapshot.id, action, changes, retry.event, snapshot.lock_version)
    }
    if (current !== generation) return false
    retry = undefined
    await load()
    return current === generation
  } catch {
    if (current === generation) {
      failed.value = true
      await load()
    }
    return false
  } finally {
    if (current === generation) saving.value = false
  }
}
</script>

<style scoped>
.project-detail { overflow-wrap: anywhere; }
.task-tools { width: min(36vw, 420px); gap: 4px; }
@media (max-width: 1023.98px) {
  .project-detail > :deep(.galaris-dialog-title) { flex-wrap: wrap; }
  .task-tools { order: 1; width: 100%; }
}
.task-workspace { min-height: 0; }
.task-workspace :deep(.q-splitter__panel) { overflow: hidden; }
.single-pane > :deep(.q-splitter__separator) { display: none; }
.project-detail :deep(a) { color: var(--solaire-blue-accent); }
dl { display: grid; grid-template-columns: minmax(7rem, 30%) 1fr; margin: 0; align-content: start; }
dt, dd { margin: 0; padding-block: 4px; }
dt { font-weight: 600; }
.progress { max-width: 9rem; }
</style>
