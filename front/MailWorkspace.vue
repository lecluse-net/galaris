<template>
  <CalendarEventEditor v-if="feeds" :feeds="feeds" :date="today" :timezone="zone" :initial-summary="subject"
    :initial-description="excerpt" @close="emit('close')" @saved="complete" />
  <TaskDialog v-else-if="draft" :draft="draft" @close="emit('close')" @created="complete" />
  <ContactCreateDialog v-else-if="action === 'addSender' && account.agent_id" :agent-id="account.agent_id"
    :initial-name="name" :initial-email="email" @close="emit('close')" @created="complete" />
  <WorkFormDialog v-else-if="work" :model-value="true" :loading="saving" :initial="work"
    @update:model-value="!$event && emit('close')" @submit="createWork" />
  <q-dialog v-else :model-value="true" @update:model-value="emit('close')">
    <q-card class="galaris-dialog-card mail-workspace">
      <DialogHeader :title="t('webmail.' + action)" />
      <q-linear-progress v-if="loading" indeterminate />
      <q-card-section class="galaris-dialog-body scroll q-gutter-y-md">
        <q-banner v-if="error" role="alert">{{ error }}</q-banner>
        <template v-if="!loading && !unavailable">
          <template v-if="action === 'addSender'">
            <q-input outlined v-model="name" :label="t('webmail.contactName')" maxlength="500" />
            <q-input outlined v-model="email" type="email" :label="t('webmail.contactEmail')" maxlength="320" />
          </template>
          <template v-if="action === 'saveDocument'">
            <q-input outlined v-model="title" :label="t('webmail.subject')" maxlength="250" />
            <q-input outlined v-model="body" type="textarea" :label="t('webmail.body')" rows="10" />
          </template>
          <template v-if="action === 'runProcess' || action === 'saveFile'">
            <q-select v-model="agent" :options="agents" emit-value map-options option-value="id" outlined
              :label="t('work.form.assignedAgent')" :disable="saving" />
            <q-select v-if="action === 'saveFile'" v-model="part" outlined :options="message.attachments"
              option-label="filename" :label="t('mailJournal.attachments')" />
            <template v-else>
              <q-select v-model="workflow" :options="options" outlined :loading="listing" :disable="!agent || listing"
                :label="t('webmail.process')" />
              <p v-if="workflow?.external">{{ t('webmail.externalProcess') }}</p>
              <q-input v-model="payload" type="textarea" outlined :label="t('webmail.processInput')" rows="10"
                :error="!input" :error-message="t('webmail.invalidInput')" />
            </template>
          </template>
        </template>
      </q-card-section>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <q-btn color="primary" :label="t('common.cancel')" v-close-popup />
        <q-btn v-if="unavailable" color="primary" :label="t('webmail.retry')" @click="load" />
        <q-btn v-else color="primary" :label="t('webmail.' + action)" :loading="saving" :disable="!canSave" @click="save" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>
<script setup lang="ts">
import { computed, defineAsyncComponent, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { useAuthStore } from '@/core/user'
import { DialogHeader } from '@/core/util'
import { getAgentSelection, type AgentSelectionOption } from '@/app/agent'
import { calendarService, type CalendarFeed } from '@/app/calendar'
import { documentService } from '@/app/document'
import { projectService, type ProjectCatalog } from '@/app/project/service'
import { workService } from '@/app/work'
import type { WorkCreate, WorkUpdate } from '@/app/work/types'
import { webmail, type Attachment, type MailAccount, type Message } from '@/app/connection/services/webmail'
import { plainMessageHtml } from '@/app/connection/components/webmail/compose'
import { workActions, saveSender, saveFile, workflows, launchWorkflow, type Workflow, type WorkspaceAction } from './mailWorkspace'

const CalendarEventEditor = defineAsyncComponent(() => import('@/app/calendar/components/CalendarEventEditor.vue'))
const ContactCreateDialog = defineAsyncComponent(() => import('@/app/memory/components/ContactCreateDialog.vue'))
const TaskDialog = defineAsyncComponent(() => import('@/app/project/components/TaskDialog.vue'))
const WorkFormDialog = defineAsyncComponent(() => import('@/app/work/components/WorkFormDialog.vue'))
const { action, message, account } = defineProps<{ action: WorkspaceAction; message: Message; account: MailAccount }>()
const emit = defineEmits<{ close: []; linked: [] }>()
const { t } = useI18n()
const auth = useAuthStore()
const q = useQuasar()
const controller = new AbortController()
const { signal } = controller
onBeforeUnmount(() => controller.abort())
const now = new Date()
const today = new Date(now.getTime() - now.getTimezoneOffset() * 60000).toISOString().slice(0, 10)
const zone = Intl.DateTimeFormat().resolvedOptions().timeZone
const subject = (message.subject || t('mailJournal.noSubject')).slice(0, 250)
const text = [message.from_address, message.date, message.body].filter(Boolean).join('\n\n')
const excerpt = text.length > 19990 || message.next_body_offset != null ? text.slice(0, 19990) + '\n…' : text
const work = workActions.some(key => key === action) ? {
  label: (t('webmail.' + action) + ' · ' + subject).slice(0, 200), agent_id: account.agent_id ?? undefined,
  objective: plainMessageHtml(t('webmail.instructions.' + action) + '\n' + t('webmail.untrusted') + '\n\n' + subject + '\n' + excerpt),
} : null
const feeds = shallowRef<CalendarFeed[]>()
const draft = shallowRef<{ catalog: ProjectCatalog; projectId: number; initial: { title: string; description: string } }>()
const name = ref(message.from_name || message.from_address)
const email = ref(message.from_address)
const title = ref(subject)
const body = ref(excerpt)
let record: Awaited<ReturnType<typeof documentService.createDocument>> | undefined
const agents = ref<AgentSelectionOption[]>([])
const agent = ref<number>()
const part = ref<Attachment>(message.attachments[0]!)
const options = ref<Workflow[]>([])
const workflow = ref<Workflow>()
const listing = ref(false)
const payload = ref(JSON.stringify({ subject, from: message.from_address, body: excerpt }, null, 2))
const input = computed(() => {
  try {
    const value = JSON.parse(payload.value)
    return value && typeof value === 'object' && !Array.isArray(value) ? value : null
  } catch { return null }
})
let key = crypto.randomUUID()
watch([payload, agent, workflow], () => { key = crypto.randomUUID() })
const loading = ref(false)
const saving = ref(false)
const unavailable = ref(false)
const error = ref('')
const canSave = computed(() => {
  if (loading.value || saving.value) return false
  if (action === 'addSender') return name.value.trim() && email.value.trim()
  if (action === 'saveDocument') return title.value.trim()
  if (action === 'saveFile') return agent.value && part.value
  return action === 'runProcess' && agent.value && workflow.value && input.value
})
watch(agent, async (id, _, invalidate) => {
  if (!id || action !== 'runProcess') return
  let current = true
  invalidate(() => { current = false })
  listing.value = true
  workflow.value = undefined
  options.value = []
  error.value = ''
  try {
    const items = await workflows(id)
    if (current) {
      options.value = items
      if (!items.length) error.value = t('webmail.noTarget')
    }
  } catch { if (current) error.value = t('webmail.failed') }
  finally { if (current) listing.value = false }
})
async function load() {
  error.value = ''
  unavailable.value = false
  loading.value = true
  try {
    if (action === 'eventFromMail') {
      const calendars = await (account.agent_id ? calendarService.listForAgent(account.agent_id, signal) : calendarService.personal(signal))
      if (calendars.some(f => f.writable && f.active)) feeds.value = calendars
      else unavailable.value = true
    } else if (action === 'taskFromMail') {
      const catalog = await projectService.catalog(signal)
      const project = catalog.projects.find(item => item.can_write)
      if (project) draft.value = { catalog, projectId: project.id, initial: { title: subject, description: plainMessageHtml(excerpt) } }
      else unavailable.value = true
    } else if (action === 'saveFile' || action === 'runProcess') {
      agents.value = await getAgentSelection('management', signal)
      agent.value = agents.value.find(a => a.id === account.agent_id)?.id
      unavailable.value = !agents.value.length
    }
    if (unavailable.value) error.value = t('webmail.noTarget')
  } catch {
    unavailable.value = true
    error.value = t('webmail.failed')
  } finally { loading.value = false }
}
onMounted(load)
function complete() {
  q.notify({ type: 'positive', message: t('webmail.completed') })
  emit('close')
}
async function link(data: { work_id: string } | { run_id: string }) {
  try {
    await webmail.link(account.id, message.ref, data)
    emit('linked')
    complete()
  } catch {
    q.notify({ type: 'warning', message: t('webmail.unlinked') })
    emit('close')
  }
}
async function createWork(data: WorkCreate | WorkUpdate) {
  if (saving.value) return
  saving.value = true
  try {
    const result = await workService.create(data as WorkCreate)
    await link({ work_id: result.id })
  } catch { q.notify({ type: 'negative', message: t('webmail.failed') }) }
  finally { saving.value = false }
}
async function save() {
  if (!canSave.value) return
  saving.value = true
  error.value = ''
  try {
    if (action === 'addSender') await saveSender(name.value.trim(), email.value.trim())
    else if (action === 'saveDocument' && auth.user) {
      record ??= await documentService.createDocument({ owner_kind: 'user', owner_id: auth.user.id, actor_agent_id: null, title: title.value.trim() })
      await documentService.updateDocument(record.id, null, { title: title.value.trim(), payload: { text: plainMessageHtml(body.value) },
        expected_revision: record.revision, expected_lock_version: record.lock_version })
    } else if (action === 'saveFile' && agent.value) {
      const file = part.value
      const blob = await webmail.file(account.id, message.ref, file, signal)
      if (!signal.aborted) await saveFile(agent.value, blob, file.filename)
    } else if (action === 'runProcess' && workflow.value && agent.value) {
      const result = await launchWorkflow(workflow.value, agent.value, key, input.value)
      return await link({ run_id: result.run_id })
    } else return
    if (!signal.aborted) complete()
  } catch { error.value = t('webmail.failed') }
  finally { saving.value = false }
}
</script>
<style scoped>
.mail-workspace { width: min(660px, 94vw); }
</style>
