<template>
  <q-dialog :model-value="true" :allow-focus-outside="previewing" :no-esc-dismiss="previewing" :maximized="fullscreen"
    :aria-label="heading" @show="draft && editor?.ensureTitleFocus()" @hide="emit('close')">
    <q-card class="galaris-dialog-card project-detail"
      :style="fullscreen ? undefined : { width: 'min(94vw, 1440px)', maxWidth: '94vw', height: '92vh', maxHeight: '92vh' }">
      <q-resize-observer :debounce="0" @resize="dialogWidth = $event.width" />
      <DialogHeader :title="heading" icon="assignment">
        <template #title>
          <div class="row items-center no-wrap">
            <span class="col-auto">{{ heading }}</span>
            <TaskTopics v-if="task || draft" :key="task?.id ?? 'new'" v-model="draftTopic"
              :task="task" :busy="busy" :mutate="mutate" />
          </div>
        </template>
        <template #actions>
          <div v-if="allowed && (id || (draft && screen.lt.md && !showActivity))" class="task-tools row items-center no-wrap">
            <TaskSearch v-if="id" dark :key="id" class="col" :current="id" :busy="busy" @select="emit('update:taskId', $event.id)" />
            <template v-if="hasWorkspace && screen.lt.md && !showActivity">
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
      <q-banner v-if="failed" role="alert" class="text-negative">
        {{ failed }}
        <template v-if="!draft" #action><q-btn color="primary" :label="t('common.retry')" @click="failed = ''; refresh()" /></template>
      </q-banner>
      <q-banner v-if="unlinked" role="alert" class="text-negative">
        {{ t('project.detail.linkFailed', { id: unlinked }) }}
        <template #action><q-btn flat round icon="close" :aria-label="t('common.close')" @click="unlinked = undefined" /></template>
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
              <template v-if="hasWorkspace && formCatalog">
                <q-breadcrumbs v-if="task && task.ancestors.length > 1" class="q-mb-sm">
                  <q-breadcrumbs-el v-for="ancestor in task.ancestors" :key="ancestor.id" :label="ancestor.title"
                    :href="'/project/' + ancestor.id" @click="openTask(ancestor.id, $event)" />
                  <q-breadcrumbs-el :label="'#' + task.id" />
                </q-breadcrumbs>
                <article :class="screen.lt.md ? 'q-pb-sm' : 'q-py-sm'">
                  <TaskContextFields v-if="task && !task.can_write" :parent-task="parentTask">
                    <q-input dense outlined readonly :label="t('project.trackerFilter')" :model-value="tracker ? catalogLabel(tracker) : t('project.cards.task')" />
                    <q-input dense outlined readonly :label="t('project.project')" :model-value="formCatalog.projects.find(p => p.id === task?.project_id)?.label ?? '—'" />
                  </TaskContextFields>
                  <h2 v-if="task && !task.can_write" class="text-h5 text-weight-bold q-ma-none">{{ task.title }}</h2>
                  <TaskProperties v-if="draft || task?.can_write" :key="task?.id ?? 'new'" ref="editor" :form-id="formId"
                    :task="task" :parent-task="draft?.parent ?? parentTask" :project-id="draft?.projectId" :catalog="formCatalog" :busy="busy" :mutate="mutate" @time="logging = true" />
                  <div v-else-if="task" class="row q-mt-md">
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
                  <template v-if="task">
                    <div v-for="blocker in blockers" :key="blocker.target_id" class="row items-center">
                      <q-icon name="warning" color="warning" class="q-mr-sm" />
                      <a :href="'/project/' + blocker.target_id" @click="openTask(blocker.target_id, $event)">{{ t('project.blocker', { id: blocker.target_id }) }} {{ blocker.title }}</a>
                    </div>
                    <q-separator class="q-my-sm" />
                    <RichText v-if="!task.can_write && task.description" :content="task.description" />
                    <div v-else-if="!task.can_write" class="text-caption">{{ t('project.detail.noDescription') }}</div>
                    <TaskAttachment @previewing="previewing = $event" :key="task.id" :task="task" :busy="busy" :editable="task.can_write" :mutate="mutate" />
                    <q-separator class="q-my-sm" />
                    <TaskSubtasks :key="'children-' + task.id" :task="task" :busy="busy"
                      @create="creation = 'child'" @move="moveTask" />
                    <q-separator class="q-my-sm" />
                    <TaskLinks :key="'links-' + task.id" @create="creation = $event" :task="task" :busy="busy" :mutate="mutate" />
                  </template>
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
          <div v-if="hasWorkspace" v-show="showActivity" class="column no-wrap fit">
            <q-tabs v-model="tab" class="text-primary" dense no-caps align="justify" active-color="primary" indicator-color="primary">
              <q-tab v-for="{ name, label } in shortcuts" :key="name" :name="name" :label="label" />
            </q-tabs>
            <q-separator />
            <div v-if="draft" class="col flex flex-center q-pa-md text-center text-body2" role="tabpanel">
              {{ t('project.detail.beforeCreate.' + tab) }}
            </div>
            <TaskActivity v-else-if="task && catalog" @previewing="previewing = $event" :key="task.id" v-model="tab" :task="task" :catalog="catalog" :busy="busy" :mutate="mutate"
              @reload="refresh" />
            <div v-if="task && canChat && chatStarted" v-show="chatVisible" class="col" role="tabpanel" :aria-label="t('chat.documentPanel.title')">
              <AgentConversationPanel compact :object-uri="task.resource_uri" :visible="chatVisible" @open-document="documentId = $event" />
            </div>
          </div>
        </template>
      </q-splitter>
    </q-card>
  </q-dialog>
  <TaskDialog v-if="creation && task && catalog" :key="task.id"
    :draft="{ catalog, projectId: task.project_id, parent: creation === 'child' ? task : undefined }"
    @close="creation = undefined" @created="finishCreation" />
  <TimeDialog v-if="logging && task && catalog" :task="task" :catalog="catalog" :busy="busy" :mutate="mutate" @close="logging = false" />
  <ResourceDetailDialog v-if="documentId" :target="{ kind: 'document', id: documentId, title: '' }" @close="documentId = undefined" />
  <TaskDialog v-if="selectedTask" v-model:task-id="selectedTask" @close="selectedTask = undefined" />
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, useId, watch } from 'vue'
import { uid, useQuasar } from 'quasar'
import { isAxiosError } from 'axios'
import { useFileRevalidation } from '@/app/file_share/interface'
import { useTaskDialog } from '../useTaskDialog'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail, AUTH_TOKEN_CHANGED_EVENT } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { AgentConversationPanel, conversationPanel, ResourceDetailDialog, CopyResourceReference, DialogHeader, LibraryIcon, LibrarySplitterHandle, StatusBadge, RichText } from '@/core/util'
import TimeDialog from './TimeDialog.vue'
import TaskActivity from './TaskActivity.vue'
import TaskSearch from './TaskSearch.vue'
import TaskAttachment from './TaskAttachment.vue'
import TaskSubtasks from './TaskSubtasks.vue'
import TaskTopics from './TaskTopics.vue'
import TaskLinks from './TaskLinks.vue'
import TaskContextFields from './TaskContextFields.vue'
import TaskProperties from './TaskProperties.vue'
import { projectService, type ProjectCatalog, type ProjectDetail, type ProjectTask } from '../service'
import type { RelationType, Subtask, TaskMutation } from '../detailTypes'
import { useProjectLabels, useTaskRelationError } from '../presentation'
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
const unlinked = ref<number>()
const draftTopic = ref<{ id: string; title: string }>()
const creation = ref<'child' | RelationType>()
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
const { screen, notify } = useQuasar()
const fullscreen = computed(() => screen.width < 1500)
const formCatalog = computed(() => draft?.catalog ?? catalog.value)
const hasWorkspace = computed(() => !!draft || !!task.value)
const sideBySide = computed(() => hasWorkspace.value && screen.gt.sm)
const showActivity = computed(() => hasWorkspace.value && (sideBySide.value || mobileActivity.value))
const chatVisible = computed(() => !!task.value && showActivity.value && canChat.value && tab.value === 'conversation')
watch(chatVisible, visible => { if (visible) chatStarted.value = true })
watch(canChat, enabled => {
  if (!enabled) {
    chatStarted.value = false
    if (tab.value === 'conversation') tab.value = 'discussion'
  }
})
const parentTask = computed(() => {
  const current = task.value
  if (!current?.parent_id) return current?.ancestors.at(-1)
  return current.ancestors.find(parent => parent.id === current.parent_id) ?? { id: current.parent_id }
})
const tracker = computed(() => catalog.value?.trackers.find(item => item.id === task.value?.tracker_id))
const category = computed(() => catalog.value?.categories.find(item => item.id === task.value?.category_id))
const heading = computed(() => draft ? t('project.newTask') : (tracker.value ? catalogLabel(tracker.value) : t('project.cards.task')) + ' #' + id.value)
const blockers = computed(() => task.value?.relations.filter(link => link.relation_type === 'BLOCKED_BY' && link.status !== 'CLOSED') ?? [])
const loading = ref(false), saving = ref(false), unavailable = ref(false)
const failed = ref('')
const explain = useTaskRelationError()
const busy = computed(() => saving.value || loading.value)
let generation = 0
let retry: { key: string; event: string; files?: File[] } | undefined
let request: AbortController | undefined


async function persistMove(child: Subtask & { parent_id: number | null }, parent_id: number | null, current: number) {
  const preview = await projectService.previewMove(child.id, parent_id)
  if (current !== generation) return
  if (preview.old_parent_id !== child.parent_id || (preview.lock_version != null && preview.lock_version !== child.lock_version)) {
    failed.value = t('project.detail.moveConflict')
    return
  }
  await projectService.mutate(child.id, 'move', { parent_id, preview_token: preview.preview_token },
    uid(), preview.lock_version ?? child.lock_version)
}

async function moveTask(child: Subtask & { parent_id: number | null }, destination: ProjectTask | null) {
  if (busy.value || !task.value?.can_write || !child.can_write) return
  const current = generation
  saving.value = true
  failed.value = ''
  try {
    await persistMove(child, destination?.id ?? null, current)
  } catch (error) {
    if (current === generation) failed.value = explain(error, 'move')
  } finally {
    if (current === generation) {
      saving.value = false
      refresh()
    }
  }
}

async function finishCreation(target: number) {
  const relation = creation.value
  creation.value = undefined
  if (!relation || !task.value) return
  if (relation === 'child') {
    refresh()
    return
  }
  const current = generation
  saving.value = true
  failed.value = ''
  try {
    await projectService.mutate(task.value.id, 'link', { target_id: target, relation_type: relation },
      uid(), task.value.lock_version)
  } catch (error) {
    if (generation === current) {
      unlinked.value = target
      failed.value = explain(error, 'link')
    }
  } finally {
    if (generation === current) {
      saving.value = false
      refresh()
    }
  }
}

function reset() {
  draftTopic.value = undefined
  unlinked.value = undefined
  creation.value = undefined
  previewing.value = false
  logging.value = false
  chatStarted.value = mobileActivity.value = false
  tab.value = 'discussion'
  generation++
  request?.abort()
  retry = undefined
  task.value = undefined
  catalog.value = undefined
  loading.value = saving.value = unavailable.value = false
  failed.value = ''
}

async function load() {
  request?.abort()
  if (!allowed.value || !id.value) return
  const { signal } = request = new AbortController()
  loading.value = true
  try {
    const [result, options] = await Promise.all([
      projectService.dialogTask(id.value, signal), projectService.taskCatalog(signal),
    ])
    if (signal.aborted) return
    task.value = result
    catalog.value = options
    unavailable.value = false
  } catch {
    if (!signal.aborted) {
      task.value = undefined
      catalog.value = undefined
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
  void projectService.dialogTask(snapshot.id, signal).then(result => {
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
    retry = { key, event: uid(), files: upload?.files }
  }
  saving.value = true
  failed.value = ''
  try {
    if (action === 'create') {
      const created = await projectService.create({
        ...changes, title: String(changes.title),
      }, retry.event)
      if (draftTopic.value && current === generation) {
        const topic_id = draftTopic.value.id
        try {
          const saved = await projectService.get(created.id)
          if (current !== generation) return false
          if (!saved.topics.some(topic => topic.id === topic_id)) {
            await projectService.mutate(saved.id, 'topic', { topic_id }, uid(), saved.lock_version)
          }
        } catch {
          if (current === generation) notify({ type: 'negative', message: t('project.detail.topicFailed', { id: created.id }) })
        }
      }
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
    if (current !== generation) return false
    const saved = task.value
    const parent = changes.parent_id
    // Older servers acknowledge edits without applying parent_id. Only complete
    // that edit if the reloaded version is exactly the one we just wrote.
    if (action === 'edit' && snapshot && saved && saved.id === snapshot.id &&
        (parent === null || typeof parent === 'number') && saved.parent_id !== parent &&
        saved.parent_id === snapshot.parent_id && saved.lock_version === snapshot.lock_version + 1) {
      try {
        await persistMove(saved, parent, current)
      } catch (error) {
        if (current === generation) failed.value = explain(error, 'move')
      }
      if (current !== generation) return false
      await load()
    }
    return current === generation && !!task.value
  } catch (error) {
    if (current === generation) {
      if (action === 'edit') failed.value = explain(error, 'edit')
      else if (action === 'link' || action === 'unlink') failed.value = explain(error, 'link')
      else failed.value = apiErrorDetail(error) || t('project.saveError')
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
