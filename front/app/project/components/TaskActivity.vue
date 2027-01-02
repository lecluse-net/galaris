<template>
  <q-tab-panels v-show="tab !== 'conversation'" v-model="tab" class="col" keep-alive>
    <q-tab-panel name="discussion" class="task-notes q-pa-none">
      <div class="notes-layout">
        <div v-if="!task.comments.length" class="text-caption">{{ t('project.detail.empty') }}</div>
        <div v-if="task.comments.length" ref="discussion" class="discussion" role="log" @scroll="trackScroll" :aria-label="t('project.detail.discussion')">
          <article v-for="comment in task.comments" :key="comment.id" class="row no-wrap items-start note-row"
            :class="{ 'reverse own': comment.author_user_id === auth.user?.id }">
            <AgentAvatar v-if="comment.author_agent_id" :agent-id="comment.author_agent_id"
              :name="actor(null, comment.author_agent_id)" />
            <PersonAvatar v-else :user-id="comment.author_user_id" :name="actor(comment.author_user_id, null)" />
            <div class="bubble col q-py-sm q-px-md">
              <div class="row items-baseline q-gutter-x-sm">
                <b>{{ actor(comment.author_user_id, comment.author_agent_id) }}</b>
                <time class="text-caption" :datetime="comment.created_at">{{ format(comment.created_at) }}</time>
              </div>
              <RichText :content="comment.content" />
              <TaskAttachment @previewing="emit('previewing', $event)" v-if="task.attachments.some(file => file.comment_id === comment.id)" :task="task"
                :comment-id="comment.id" :busy="busy" :mutate="mutate" />
            </div>
          </article>
        </div>
        <q-form v-if="task.can_comment" class="note-composer" @submit="publish"
          @dragover.capture="handleFileDrag" @drop.capture="handleFileDrag">
          <RichTextEditor v-model="content" toolbar-mode="formatting" min-height="0" max-height="max(84px, 28dvh)" :aria-label="t('project.detail.comment')">
            <template #before-input><div ref="inputTarget" class="note-upload" /></template>
          </RichTextEditor>
          <div class="note-actions">
            <q-btn type="submit" icon="send" color="primary" :disable="busy || attachment?.pending || !content" :label="t('project.detail.publish')" />
            <TaskAttachment @previewing="emit('previewing', $event)" ref="attachment" :input-target="inputTarget" :task="task" :busy="busy" :mutate="mutate" editable draft />
          </div>
        </q-form>
      </div>
    </q-tab-panel>
    <q-tab-panel name="history" class="q-pa-none">
      <q-markup-table flat dense wrap-cells>
        <caption class="absolute" style="clip-path: inset(50%)">{{ t('project.detail.history') }}</caption>
        <thead class="text-left">
          <tr>
            <th scope="col">{{ t('project.detail.date') }}</th>
            <th scope="col">{{ t('project.detail.author') }}</th>
            <th scope="col">{{ t('project.detail.action') }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="{ event, summary } in history" :key="event.id">
            <td><time :datetime="event.occurred_at">{{ shortDate.format(new Date(event.occurred_at)) }}</time></td>
            <td>{{ actor(event.actor_user_id, event.actor_agent_id) }}</td>
            <td>{{ summary }}</td>
          </tr>
        </tbody>
      </q-markup-table>
    </q-tab-panel>
    <q-tab-panel name="work" class="q-pa-none">
      <TaskWork :task="task" @reload="emit('reload')" />
    </q-tab-panel>
  </q-tab-panels>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { AgentAvatar } from '@/app/agent'
import { useAuthStore } from '@/core/user'
import TaskWork from './TaskWork.vue'
import { PersonAvatar, RichTextEditor, RichText } from '@/core/util'
import TaskAttachment from './TaskAttachment.vue'
import type { ProjectCatalog, ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'
import { useProjectLabels, useTaskActor } from '../presentation'

const { task, catalog, busy, mutate } = defineProps<{
  task: ProjectDetail; catalog: ProjectCatalog; busy: boolean; mutate: TaskMutation
}>()
const tab = defineModel<string>({ required: true })
const emit = defineEmits<{ reload: []; previewing: [value: boolean] }>()
const auth = useAuthStore()
const discussion = ref<HTMLElement>()
let following = true
function trackScroll() {
  const log = discussion.value
  if (log) following = log.scrollHeight - log.clientHeight - log.scrollTop < 48
}
watch([discussion, () => task.comments.at(-1)?.id, tab], ([log, , active]) => {
  if (log && active === 'discussion' && following) log.scrollTop = log.scrollHeight
}, { flush: 'post' })
const { t, te, locale } = useI18n()
const { statusOptionLabel } = useProjectLabels()
const shortDate = computed(() => new Intl.DateTimeFormat(locale.value, { dateStyle: 'short', timeStyle: 'short' }))
const attachment = ref<InstanceType<typeof TaskAttachment>>()
const inputTarget = ref<HTMLElement>()
const content = ref('')

const actor = useTaskActor(() => catalog.principals)

type TaskEvent = ProjectDetail['events'][number]
const editableFields = ['title', 'priority', 'tracker_id', 'category_id', 'start_date', 'due_date'] as const

const history = computed(() => {
  const snapshots = new Map(task.events.map(event => [event.version, event.snapshot]))
  return task.events.map(event => ({
    event,
    summary: summarize(event, event.version ? snapshots.get(event.version - 1) : null),
  }))
})

function summarize(event: TaskEvent, before?: TaskEvent['snapshot']) {
  const { event_type: type, changes, snapshot } = event
  const labels: string[] = []
  if (type === 'edit' || type === 'move') {
    if (changes.project_changed) labels.push(t('project.detail.changes.project'))
    const parent = changes.parent_change
    if (parent === 'attached' || parent === 'detached' || parent === 'reparented') {
      labels.push(t('project.detail.changes.' + parent))
    }
    if (snapshot && before) {
      for (const field of editableFields) {
        if (snapshot[field] !== before[field]) labels.push(t('project.detail.changes.' + field))
      }
    }
    if (changes.description_changed) labels.push(t('project.detail.descriptionChanged'))
  } else if (type === 'transition' && before && snapshot) {
    if (before.status !== snapshot.status) labels.push(status(snapshot.status))
    if (before.progress !== snapshot.progress) {
      labels.push(t('project.detail.changes.progress', { value: snapshot.progress }))
    }
  } else if (type === 'archive' && snapshot) {
    return t(snapshot.archived_at ? 'project.detail.changes.archived' : 'project.detail.changes.restored')
  } else if (type === 'transfer' && changes.administrative) {
    return t('project.detail.changes.admin')
  }
  return labels.length ? labels.join(' · ') : eventLabel(type)
}

function eventLabel(type: string) {
  const key = 'project.detail.events.' + type.toLowerCase()
  return te(key) ? t(key) : type
}

function format(value: string) { return new Date(value).toLocaleString(locale.value) }

function status(code: string) {
  const item = catalog.statuses.find(item => item.code === code)
  return item ? statusOptionLabel(item) : code
}

function handleFileDrag(event: DragEvent) {
  const data = event.dataTransfer
  if (!data || !data.types.includes('Files')) return
  event.preventDefault()
  event.stopPropagation()
  if (busy || attachment.value?.pending) {
    data.dropEffect = 'none'
    return
  }
  if (event.type === 'drop') attachment.value?.stageFiles(Array.from(data.files))
  else data.dropEffect = 'copy'
}

async function publish() {
  if (attachment.value?.pending) return
  const draft = content.value
  const local = attachment.value?.files ?? []
  if (await mutate('comment', { content: draft, resource_uris: attachment.value?.resources.map(item => item.uri) ?? [] }, local.length ? { files: local } : undefined)) {
    if (discussion.value) discussion.value.scrollTop = discussion.value.scrollHeight
    attachment.value?.clear()
    if (content.value === draft) {
      content.value = ''
    }
  }
}
</script>

<style scoped src="../../../core/util/conversationBackground.css"></style>
<style scoped>
td { overflow-wrap: anywhere; }
.notes-layout {
  display: grid;
  height: 100%;
  padding: 4px;
  grid-template-rows: minmax(0, 1fr) fit-content(70%);
  grid-template-columns: minmax(0, 1fr);
  gap: 4px;
}
.note-composer :deep(.editorial-workspace) { flex-direction: row; align-items: stretch; gap: 4px; }
.note-composer :deep(.editorial-body > div) { display: grid; height: 100%; grid-template-columns: minmax(0, 1fr); }
.note-composer :deep(.editorial-body [data-editor-surface]) { padding: 4px; }
.note-composer :deep([data-editor-surface] > :first-child) { margin-top: 0; }
.note-composer :deep([data-editor-surface] > :last-child) { margin-bottom: 0; }
.note-upload { flex: 0 0 44px; min-width: 0; margin-top: 4px; }
.note-upload:has(.q-field) { flex-basis: 82px; }
.note-actions {
  --pending-attachment-width: calc(100% / 3 - 4px);
  display: flow-root;
  margin-top: 4px;
}
.note-actions > .q-btn { float: right; margin-left: 4px; }
.note-actions :deep(.attachment-list--scroll) { --pending-attachment-width: calc(50% - 4px); }
.discussion, .note-composer { overflow-y: auto; }
.note-row + .note-row { margin-top: 16px; }
.note-row { column-gap: 4px; }
.task-notes { background: var(--chat-page-bg); }
.bubble {
  min-width: 0;
  background: white;
  border: 1px solid var(--chat-received-border);
  border-radius: 0 13px 13px 13px;
}
.own .bubble {
  border-radius: 13px 0 13px 13px;
  border-color: color-mix(in srgb, var(--q-primary) 42%, var(--chat-border));
}
.body--dark .bubble { background: var(--solaire-gray-dark); }
</style>
