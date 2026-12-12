<template>
  <q-tabs v-model="tab" class="text-primary" inline-label align="left" active-color="primary" indicator-color="primary">
    <q-tab name="discussion" icon="forum" :label="t('project.detail.discussion')" />
    <q-tab name="history" icon="history" :label="t('project.detail.history')" />
    <q-tab name="time" icon="timer" :label="t('project.detail.time')" />
    <q-tab name="work" icon="smart_toy" :label="t('project.detail.work')" />
  </q-tabs>
  <q-separator />
  <q-tab-panels v-model="tab" keep-alive>
    <q-tab-panel name="discussion" class="q-pa-none">
      <div class="q-pa-md q-gutter-y-md">
        <div v-if="!task.comments.length" class="text-caption">{{ t('project.detail.empty') }}</div>
        <div v-if="task.comments.length" ref="discussion" class="discussion q-gutter-y-md" role="log" @scroll="trackScroll" :aria-label="t('project.detail.discussion')">
          <article v-for="comment in task.comments" :key="comment.id" class="row no-wrap items-start"
            :class="{ 'reverse own': comment.author_user_id === auth.user?.id }">
            <AgentAvatar v-if="comment.author_agent_id" :agent-id="comment.author_agent_id"
              :name="actor(null, comment.author_agent_id)" />
            <PersonAvatar v-else :user-id="comment.author_user_id" :name="actor(comment.author_user_id, null)" />
            <div class="bubble q-mx-sm q-py-sm q-px-md rounded-borders">
              <div class="row items-baseline q-gutter-x-sm">
                <b>{{ actor(comment.author_user_id, comment.author_agent_id) }}</b>
                <time class="text-caption" :datetime="comment.created_at">{{ format(comment.created_at) }}</time>
              </div>
              <RichText :content="comment.content" />
              <router-link v-for="file in task.attachments.filter(file => file.comment_id === comment.id)" :key="file.id"
                class="block" :to="{ path: '/files', query: { uri: file.resource_uri } }">{{ file.resource_uri }}</router-link>
            </div>
          </article>
        </div>
        <q-form v-if="task.can_comment" class="q-gutter-y-sm" @submit="publish">
          <RichTextEditor v-model="content" toolbar-mode="simple" compact-toolbar min-height="72px" :aria-label="t('project.detail.comment')" />
          <q-chip v-for="uri in files" :key="uri" removable :disable="busy" @remove="files = files.filter(value => value !== uri)">{{ uri }}</q-chip>
          <TaskAttachment v-if="attaching" :busy="busy" :attach="stage" />
          <div class="row justify-end items-center q-gutter-x-sm">
            <q-btn flat round icon="attach_file" color="primary" :aria-label="t('project.detail.files')" :aria-expanded="attaching" @click="attaching = !attaching" />
            <q-btn type="submit" icon="send" color="primary" :disable="busy || !content" :label="t('project.detail.publish')" />
          </div>
        </q-form>
      </div>
    </q-tab-panel>
    <q-tab-panel name="time" class="q-pa-none">
      <div class="q-px-md q-pt-md text-weight-medium">{{ summary }}</div>
      <div class="q-pa-md">
        <q-form v-if="task.can_write" class="row q-col-gutter-sm" @submit="log">
          <q-input v-model.number="minutes" outlined dense class="col-12 col-md-3" required type="number" min="1" :label="t('project.detail.minutes')" />
          <q-input v-model="spentOn" outlined dense class="col-12 col-md-3" required type="date" stack-label :label="t('project.detail.date')" />
          <q-input v-model="note" outlined dense class="col-12 col-md-6" :label="t('project.detail.comment')" />
          <div><q-btn type="submit" color="primary" :disable="busy" :label="t('project.detail.log')" /></div>
        </q-form>
        <q-list separator>
          <q-item v-for="entry in task.time_entries" :key="entry.id">
            <q-item-section>
              <q-item-label>{{ actor(entry.author_user_id, entry.author_agent_id) }} · {{ entry.spent_on }}</q-item-label>
              <q-item-label caption>{{ entry.comment }}</q-item-label>
            </q-item-section>
            <q-item-section side>{{ t('project.detail.duration', { minutes: entry.duration_minutes }) }}</q-item-section>
          </q-item>
        </q-list>
      </div>
    </q-tab-panel>
    <q-tab-panel name="history" class="q-pa-none">
      <q-list separator>
        <q-expansion-item v-for="event in task.events" :key="event.id"
          :label="actor(event.actor_user_id, event.actor_agent_id) + ' · ' + eventLabel(event.event_type)"
          :caption="format(event.occurred_at)">
          <div class="q-px-md q-pb-md">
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
          </div>
        </q-expansion-item>
      </q-list>
    </q-tab-panel>
    <q-tab-panel name="work" class="q-pa-none">
      <TaskWork :task="task" @reload="emit('reload')" />
    </q-tab-panel>
  </q-tab-panels>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { date } from 'quasar'
import { useI18n } from 'vue-i18n'
import { AgentAvatar } from '@/app/agent'
import { useAuthStore } from '@/core/user'
import TaskWork from './TaskWork.vue'
import { PersonAvatar, RichTextEditor, RichText } from '@/core/util'
import TaskAttachment from './TaskAttachment.vue'
import type { ProjectCatalog, ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'
import { useProjectLabels } from '../presentation'

const { task, catalog, busy, mutate } = defineProps<{
  task: ProjectDetail; catalog: ProjectCatalog; busy: boolean; mutate: TaskMutation
}>()
const tab = defineModel<string>({ required: true })
const emit = defineEmits<{ reload: [] }>()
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
const attaching = ref(false)
const { t, te, locale } = useI18n()
const { priorityLabel, dateLabel, catalogLabel, statusOptionLabel } = useProjectLabels()
const summary = computed(() => t('project.detail.summary', { own: task.minutes, total: task.total_minutes }))
const minutes = ref<number | null>(null), spentOn = ref(date.formatDate(new Date(), 'YYYY-MM-DD')), note = ref('')
const content = ref(''), files = ref<string[]>([])

function actor(user: number | null, agent: number | null) {
  const kind = user == null ? 'agent' : 'user'
  const id = user ?? agent
  return catalog.principals.find(item => item.kind === kind && item.id === id)?.label ?? t('project.detail.' + kind, { id })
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

function tracker(id: number) {
  const item = catalog.trackers.find(item => item.id === id)
  return item ? catalogLabel(item) : '#' + id
}

async function stage(uri: string) {
  if (!files.value.includes(uri)) files.value.push(uri)
  return true
}

async function publish() {
  const draft = content.value
  if (await mutate('comment', { content: draft, resource_uris: [...files.value] })) {
    if (discussion.value) discussion.value.scrollTop = discussion.value.scrollHeight
    files.value = []
    if (content.value === draft) {
      content.value = ''
      attaching.value = false
    }
  }
}

async function log() {
  if (await mutate('time', { spent_on: spentOn.value, duration_minutes: minutes.value, comment: note.value })) {
    minutes.value = null
    note.value = ''
  }
}
</script>

<style scoped>
.discussion { max-height: 42dvh; overflow-y: auto; }
.bubble { min-width: 0; max-width: min(80%, 52rem); background: var(--solaire-gray-light); }
.own .bubble { background: var(--solaire-blue-light); }
.body--dark .bubble { background: var(--solaire-gray-dark); }
.body--dark .own .bubble { background: var(--solaire-blue-dark); }
</style>
