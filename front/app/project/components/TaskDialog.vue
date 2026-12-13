<template>
  <q-dialog :model-value="true" :maximized="$q.screen.lt.md" :aria-label="heading" @hide="emit('close')">
    <q-card class="galaris-dialog-card project-detail"
      :style="$q.screen.lt.md ? undefined : { width: 'min(94vw, 1440px)', maxWidth: '94vw', height: '92vh', maxHeight: '92vh' }">
      <DialogHeader :title="heading" icon="assignment">
        <template #actions>
          <q-btn v-if="canChat && task" flat round dense icon="forum" :aria-expanded="chatVisible"
            :aria-label="t('chat.documentPanel.title')" @click="toggleChat">
            <q-tooltip>{{ t('chat.documentPanel.title') }}</q-tooltip>
          </q-btn>
          <CopyResourceReference v-if="task" :uri="task.resource_uri" />
          <q-btn v-if="!draft" flat round dense icon="refresh" :aria-label="t('common.retry')" :disable="busy" @click="refresh" />
        </template>
      </DialogHeader>
      <q-splitter class="task-workspace col" :class="{ 'single-pane': !chatVisible || $q.screen.lt.md }"
        :model-value="chatVisible ? ($q.screen.lt.md ? 0 : split) : 100"
        :limits="chatVisible && $q.screen.gt.sm ? [40, 65] : [0, 100]" :disable="!chatVisible || $q.screen.lt.md"
        @update:model-value="split = $event">
        <template #before>
          <div v-show="!chatVisible || $q.screen.gt.sm" class="column no-wrap fit">
            <div class="galaris-dialog-body q-pa-md">
              <q-linear-progress v-if="loading || access.loading" indeterminate :aria-label="t('common.loading')" />
              <q-banner v-if="unavailable || !allowed && !access.loading" role="alert">
                {{ t('project.cards.unavailable') }}
                <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
              </q-banner>
              <template v-if="draft">
                <q-banner v-if="failed" role="alert" class="text-negative">{{ t('project.saveError') }}</q-banner>
                <div v-if="draft.parent" class="q-mb-md">
                  <div class="text-subtitle2">#{{ draft.parent.id }} · {{ draft.parent.title }}</div>
                  <div v-if="!draft.parent.has_children" class="text-caption">{{ t('project.impact') }}</div>
                </div>
                <TaskProperties ref="editor" :form-id="formId" :catalog="draft.catalog" :project-id="draft.projectId" :busy="busy" :mutate="mutate" />
              </template>
              <template v-else-if="task && catalog">
                <div v-if="task.project_id && !task.can_write" class="text-subtitle2">{{ catalog.projects.find(p => p.id === task?.project_id)?.label }}</div>
                <q-breadcrumbs v-if="task.ancestors.length" class="q-mb-sm">
                  <q-breadcrumbs-el v-for="ancestor in task.ancestors" :key="ancestor.id" :label="ancestor.title"
                    :href="'/project/' + ancestor.id" @click="openTask(ancestor.id, $event)" />
                  <q-breadcrumbs-el :label="'#' + task.id" />
                </q-breadcrumbs>
                <q-banner v-if="failed" role="alert" class="text-negative">
                  {{ t('project.saveError') }}
                  <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
                </q-banner>
                <div v-if="task.can_write" class="row items-center q-gutter-sm q-mb-md">
                  <q-form v-if="!task.has_children" class="row items-center q-gutter-sm q-ml-none q-mt-none" @submit="apply">
                    <template v-if="task.status !== 'CLOSED'">
                      <q-select v-if="workingStatuses.length > 1 || !isBaseStatus(task.status)" outlined dense
                        :model-value="task.status" :display-value="statusLabel(task)" :disable="busy"
                        :options="workingStatuses" :option-label="statusOptionLabel" option-value="code" emit-value
                        :label="t('project.statusFilter')" @update:model-value="transition" />
                      <q-input v-model.number="progress" class="progress-input" outlined dense type="number" min="0" max="100" required :label="t('project.detail.progress')" />
                      <q-btn type="submit" color="primary" :disable="busy" :label="t('project.detail.apply')" />
                      <q-btn v-if="task.status !== 'DONE'" color="primary" :disable="busy" :label="t('project.detail.finish')" @click="transition('DONE')" />
                      <q-btn v-else-if="task.can_manage" color="primary" :disable="busy" :label="t('project.detail.close')" @click="closeTask" />
                    </template>
                    <q-btn v-else color="primary" :disable="busy" :label="t('project.detail.reopen')" @click="transition('DONE')" />
                  </q-form>
                  <q-btn color="primary" icon="timer" :label="t('project.detail.logTime')" @click="showTime" />
                </div>
                <article class="q-py-sm">
                  <div class="row items-center no-wrap">
                    <PersonAvatar v-if="creator" :name="creator" class="q-mr-md" />
                    <div class="col">
                      <h2 v-if="!task.can_write" class="text-h5 text-weight-bold q-ma-none">{{ task.title }}</h2>
                      <div class="text-caption">
                        <span v-if="creator">{{ t('project.detail.created', { name: creator, date: dateLabel(task.created_at) }) }}</span>
                        <span v-if="task.updated_at && task.updated_at !== task.created_at" class="q-ml-sm">{{ t('project.detail.updated', { date: dateLabel(task.updated_at) }) }}</span>
                      </div>
                    </div>

                  </div>
                  <TaskProperties v-if="task.can_write" ref="editor" :form-id="formId" class="q-mt-sm"
                    :task="task" :catalog="catalog" :busy="busy" :mutate="mutate">
                    <div class="row items-center q-gutter-x-md q-gutter-y-xs">
                      <StatusBadge :tone="task.progress === 100 ? 'success' : task.status === 'NEW' ? 'neutral' : 'active'" :label="statusLabel(task)" />
                      <span>{{ t('project.owner') }} · {{ task.owner_label }}</span>
                      <span class="row items-center no-wrap">
                        <q-linear-progress rounded size="9px" style="width: 6rem" class="q-mr-sm" :value="task.progress / 100" :aria-label="t('project.detail.progress')" />
                        {{ task.progress }}%
                      </span>
                      <span>{{ t('project.detail.time') }} · {{ t('project.detail.duration', { minutes: task.minutes }) }}</span>
                    </div>
                  </TaskProperties>
                  <div v-else class="row q-mt-md">
                    <dl class="col-12 col-md-6">
                      <dt>{{ t('project.statusFilter') }}</dt>
                      <dd><StatusBadge :tone="task.progress === 100 ? 'success' : task.status === 'NEW' ? 'neutral' : 'active'" :label="statusLabel(task)" /></dd>
                      <dt>{{ t('project.priorityFilter') }}</dt><dd>{{ priorityLabel(task.priority) }}</dd>
                      <dt>{{ t('project.owner') }}</dt><dd>{{ task.owner_label }}</dd>
                      <template v-if="category"><dt>{{ t('project.category') }}</dt><dd>{{ category.label }}</dd></template>
                    </dl>
                    <dl class="col-12 col-md-6">
                      <dt>{{ t('project.detail.start') }}</dt><dd>{{ task.start_date ? dateLabel(task.start_date) : '—' }}</dd>
                      <dt>{{ t('project.detail.due') }}</dt><dd>{{ task.due_date ? dateLabel(task.due_date) : '—' }}</dd>
                      <dt>{{ t('project.detail.progressLabel') }}</dt>
                      <dd class="row items-center no-wrap">
                        <q-linear-progress class="progress q-mr-sm" rounded size="9px" :value="task.progress / 100" :aria-label="t('project.detail.progress')" />
                        {{ task.progress }}%
                      </dd>
                      <dt>{{ t('project.detail.time') }}</dt><dd>{{ t('project.detail.duration', { minutes: task.minutes }) }}</dd>
                    </dl>
                  </div>
                  <div v-for="blocker in blockers" :key="blocker.target_id" class="row items-center">
                    <q-icon name="warning" color="warning" class="q-mr-sm" />
                    <a :href="'/project/' + blocker.target_id" @click="openTask(blocker.target_id, $event)">{{ t('project.blocker', { id: blocker.target_id }) }} {{ blocker.title }}</a>
                  </div>
                  <q-separator class="q-my-sm" />
                  <div class="row items-center">
                    <h3 class="text-subtitle1 text-weight-bold q-ma-none col">{{ t(task.can_write ? 'project.detail.files' : 'project.detail.description') }}</h3>
                    <q-btn v-if="task.can_write" flat round dense color="primary" icon="attach_file" :aria-label="t('project.detail.files')"
                      :aria-expanded="attaching" @click="attaching = !attaching" />
                  </div>
                  <RichText v-if="!task.can_write && task.description" :content="task.description" />
                  <div v-else-if="!task.can_write" class="text-caption">{{ t('project.detail.noDescription') }}</div>
                  <router-link v-for="file in task.attachments.filter(file => !file.comment_id)" :key="file.id"
                    class="block" :to="{ path: '/files', query: { uri: file.resource_uri } }">{{ file.resource_uri }}</router-link>
                  <TaskAttachment v-if="task.can_write && attaching" :busy="busy" :attach="uri => mutate('attach', { resource_uri: uri })" />
                  <q-separator class="q-my-sm" />
                  <TaskSubtasks :projects="catalog.projects" :task="task" :children="children" :total="childCount" :busy="busy" :mutate="mutate" />
                  <q-separator class="q-my-sm" />
                  <TaskLinks :task="task" :busy="busy" :mutate="mutate" />
                </article>
                <div ref="activity" class="q-mt-md">
                  <TaskActivity v-model="tab" :task="task" :catalog="catalog" :busy="busy" :mutate="mutate" @reload="refresh" />
                </div>
              </template>
            </div>
            <q-card-actions v-if="draft || task?.can_write" align="right" class="galaris-dialog-actions">
              <q-btn v-if="draft" v-close-popup color="primary" :disable="busy" :label="t('common.cancel')" />
              <q-btn v-else color="primary" :disable="busy || !editor?.dirty" :label="t('common.cancel')" @click="editor?.reset()" />
              <q-btn color="primary" type="submit" :form="formId" :disable="!editor?.canSave" :loading="saving && !!draft" :label="t(draft ? 'project.create' : 'common.save')" />
            </q-card-actions>
          </div>
        </template>
        <template #after>
          <AgentConversationPanel v-if="chatStarted && canChat && task" v-show="chatVisible"
            :project-task-id="task.id" :visible="chatVisible" @close="chatOpen = false" @open-document="documentId = $event">
            <template #context>
              <div class="text-caption q-px-sm q-pt-sm">{{ t('project.detail.chatContext', { id: task.id }) }}</div>
            </template>
          </AgentConversationPanel>
        </template>
      </q-splitter>
    </q-card>
  </q-dialog>
  <ResourceDetailDialog v-if="documentId" :target="{ kind: 'document', id: documentId, title: '' }" @close="documentId = undefined" />
  <TaskDialog v-if="selectedTask" :key="selectedTask" :task-id="selectedTask" @close="selectedTask = undefined" />
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, useId, watch } from 'vue'
import { useTaskDialog } from '../useTaskDialog'
import { useI18n } from 'vue-i18n'
import { AUTH_TOKEN_CHANGED_EVENT } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { AgentConversationPanel, conversationPanel, ResourceDetailDialog, CopyResourceReference, DialogHeader, PersonAvatar, StatusBadge, RichText, showConfirmationDialog } from '@/core/util'
import TaskActivity from './TaskActivity.vue'
import TaskAttachment from './TaskAttachment.vue'
import TaskSubtasks from './TaskSubtasks.vue'
import TaskLinks from './TaskLinks.vue'
import TaskProperties from './TaskProperties.vue'
import { projectService, type ProjectCatalog, type ProjectDetail, type ProjectTask, type TaskStatus } from '../service'
import type { TaskMutation } from '../detailTypes'
import { isBaseStatus, statusColumn, useProjectLabels } from '../presentation'
import { useProjectReader } from '../useProjectReader'

const { taskId, draft } = defineProps<{
  taskId?: number
  draft?: { catalog: ProjectCatalog; projectId: number; parent?: ProjectDetail }
}>()
const { t } = useI18n()
const formId = useId()
const editor = ref<InstanceType<typeof TaskProperties>>()
const access = usePrivilegeStore()
const emit = defineEmits<{ close: []; created: [id: number] }>()
const { selectedTask, openTask } = useTaskDialog()
const attaching = ref(false), childCount = ref(0)
const tab = ref('discussion'), activity = ref<HTMLElement>()
async function showTime() {
  tab.value = 'time'
  await nextTick()
  activity.value?.scrollIntoView({ block: 'start' })
}
const { catalogLabel, dateLabel, statusLabel, statusOptionLabel, priorityLabel } = useProjectLabels()
const { allowed, revision, refresh } = useProjectReader()
const id = computed(() => taskId)
const task = shallowRef<ProjectDetail>()
const catalog = shallowRef<ProjectCatalog>()
const canChat = computed(() => Boolean(conversationPanel) && access.hasPrivilege(privileges.CHAT_ACCESS))
const split = ref(58), chatOpen = ref(false), chatStarted = ref(false)
const documentId = ref<string>()
const chatVisible = computed(() => chatOpen.value && canChat.value && !!task.value)
function toggleChat() {
  chatStarted.value = true
  chatOpen.value = !chatOpen.value
}
watch(canChat, enabled => { if (!enabled) chatStarted.value = chatOpen.value = false })
const workingStatuses = computed(() => catalog.value?.statuses.filter(item =>
  !item.archived_at && statusColumn(item.code) === 'IN_PROGRESS') ?? [])
const children = shallowRef<ProjectTask[]>([])
const tracker = computed(() => catalog.value?.trackers.find(item => item.id === task.value?.tracker_id))
const category = computed(() => catalog.value?.categories.find(item => item.id === task.value?.category_id))
const heading = computed(() => draft ? t('project.newTask') : (tracker.value ? catalogLabel(tracker.value) : t('project.cards.task')) + ' #' + id.value)
const creator = computed(() => {
  const event = task.value?.events.find(item => item.event_type.toLowerCase() === 'create')
  if (!event) return
  const kind = event.actor_user_id == null ? 'agent' : 'user'
  const actorId = event.actor_user_id ?? event.actor_agent_id
  return catalog.value?.principals.find(item => item.kind === kind && item.id === actorId)?.label
})
const blockers = computed(() => task.value?.relations.filter(link => link.relation_type === 'BLOCKED_BY' && link.status !== 'CLOSED') ?? [])
const loading = ref(false), saving = ref(false), unavailable = ref(false), failed = ref(false)
const busy = computed(() => saving.value || loading.value)
const progress = ref(0)
let generation = 0
let retry: { key: string; event: string } | undefined
let request: AbortController | undefined

function reset() {
  chatStarted.value = chatOpen.value = false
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
    if (task.value?.progress !== result.progress) progress.value = result.progress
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

watch([id, allowed], () => { reset(); void load() }, { immediate: true })
watch(revision, () => { if (!saving.value) void load() })
onMounted(() => window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, reset))
onBeforeUnmount(() => { reset(); window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, reset) })

const mutate: TaskMutation = async (action, changes) => {
  const snapshot = task.value
  if (busy.value || (!snapshot && !(draft && action === 'create'))) return false
  const current = generation
  const key = JSON.stringify([action, changes])
  if (retry?.key !== key) retry = { key, event: crypto.randomUUID() }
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

function transition(status: TaskStatus) { void mutate('transition', { status }) }
function apply() {
  if (progress.value === 100) transition('DONE')
  else {
    const status = workingStatuses.value.find(item => item.code === task.value?.status)?.code ?? 'IN_PROGRESS'
    void mutate('transition', { status, progress: progress.value })
  }
}
function closeTask() {
  const current = generation
  if (!blockers.value.length) transition('CLOSED')
  else showConfirmationDialog({ message: t('project.blocked') })
    .onOk(() => { if (current === generation) transition('CLOSED') })
}
</script>

<style scoped>
.project-detail { overflow-wrap: anywhere; }
.task-workspace { min-height: 0; }
.task-workspace :deep(.q-splitter__panel) { overflow: hidden; }
.single-pane > :deep(.q-splitter__separator) { display: none; }
.project-detail :deep(a) { color: var(--solaire-blue-accent); }
dl { display: grid; grid-template-columns: minmax(7rem, 30%) 1fr; margin: 0; align-content: start; }
dt, dd { margin: 0; padding-block: 4px; }
dt { font-weight: 600; }
.progress-input { min-width: 8rem; }
.progress { max-width: 9rem; }
</style>
