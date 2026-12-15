<template>
  <q-tabs v-model="tab" class="text-primary" dense no-caps align="justify" active-color="primary" indicator-color="primary">
    <q-tab name="discussion" :label="t('project.detail.discussion')" />
    <q-tab name="history" :label="t('project.detail.history')" />
    <q-tab name="work" :label="t('project.detail.work')" />
    <q-tab v-if="canChat" name="conversation" :label="t('chat.documentPanel.title')" />
  </q-tabs>
  <q-separator />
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
            <th scope="col" colspan="2">{{ t('project.detail.action') }}</th>
          </tr>
        </thead>
        <tbody>
          <template v-for="event in task.events" :key="event.id">
            <tr class="cursor-pointer" @click="toggle(event.id)">
              <td><time :datetime="event.occurred_at">{{ shortDate.format(new Date(event.occurred_at)) }}</time></td>
              <td>{{ actor(event.actor_user_id, event.actor_agent_id) }}</td>
              <td>{{ eventLabel(event.event_type) }}</td>
              <td class="text-right">
                <q-btn flat round dense color="primary" :icon="expanded.has(event.id) ? 'expand_less' : 'expand_more'"
                  :aria-expanded="expanded.has(event.id)" :aria-label="eventLabel(event.event_type) + ' · ' + format(event.occurred_at)"
                  @click.stop="toggle(event.id)" />
              </td>
            </tr>
            <tr v-if="expanded.has(event.id)">
              <td colspan="4" class="text-caption">
                <div v-if="event.version">{{ t('project.detail.version', { version: event.version }) }}</div>
                <div v-if="event.cause_event_id">{{ t('project.detail.cause', { id: event.cause_event_id }) }}</div>
                <div v-if="event.changes.description_changed">{{ t('project.detail.descriptionChanged') }}</div>
                <div v-if="event.changes.administrative">{{ t('project.detail.adminTransfer') }}</div>
                <div v-if="event.changes.relation_type">{{ t('project.relation.' + event.changes.relation_type) }}</div>
                <template v-if="event.snapshot">
                  <div class="text-weight-medium">{{ event.snapshot.title }}</div>
                  <div>{{ actor(event.snapshot.owner_user_id, event.snapshot.owner_agent_id) }}
                    · {{ status(event.snapshot.status) }} · {{ event.snapshot.progress }}%
                    · {{ priorityLabel(event.snapshot.priority) }}</div>
                  <div>{{ tracker(event.snapshot.tracker_id) }}
                    <span v-if="event.snapshot.category_id"> · {{ catalog.categories.find(item => item.id === event.snapshot?.category_id)?.label }}</span>
                  </div>
                  <div v-if="event.snapshot.start_date">{{ t('project.start', { date: dateLabel(event.snapshot.start_date) }) }}</div>
                  <div v-if="event.snapshot.due_date">{{ t('project.due', { date: dateLabel(event.snapshot.due_date) }) }}</div>
                  <div v-if="event.snapshot.completed_at">{{ t('task_status.done') }} · {{ format(event.snapshot.completed_at) }}</div>
                  <div v-if="event.snapshot.closed_at">{{ t('task_status.closed') }} · {{ format(event.snapshot.closed_at) }}</div>
                  <div v-if="event.snapshot.archived_at">{{ t('project.detail.archived') }} · {{ format(event.snapshot.archived_at) }}</div>
                </template>
              </td>
            </tr>
          </template>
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
  task: ProjectDetail; catalog: ProjectCatalog; canChat: boolean; busy: boolean; mutate: TaskMutation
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
const { priorityLabel, dateLabel, catalogLabel, statusOptionLabel } = useProjectLabels()
const shortDate = computed(() => new Intl.DateTimeFormat(locale.value, { dateStyle: 'short', timeStyle: 'short' }))
const expanded = ref(new Set<string>())
function toggle(id: string) {
  if (expanded.value.has(id)) expanded.value.delete(id)
  else expanded.value.add(id)
}
const attachment = ref<InstanceType<typeof TaskAttachment>>()
const inputTarget = ref<HTMLElement>()
const content = ref('')

const actor = useTaskActor(() => catalog.principals)

function eventLabel(type: string) {
  const key = 'project.detail.events.' + type.toLowerCase()
  return te(key) ? t(key) : type
}

function format(value: string) { return new Date(value).toLocaleString(locale.value) }

function status(code: string) {
  const item = catalog.statuses.find(item => item.code === code)
  return item ? statusOptionLabel(item) : code
}

function tracker(id: number) {
  const item = catalog.trackers.find(item => item.id === id)
  return item ? catalogLabel(item) : '#' + id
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

<style scoped src="../../chat/conversationBackground.css"></style>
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
