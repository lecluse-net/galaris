<template>
  <q-banner v-if="!open && !closed && error" role="alert" class="bg-solaire-red-light">
    {{ error }}
    <template #action><q-btn color="primary" :label="t('webmail.drafts')" @click="open = true" /></template>
  </q-banner>
  <component :is="inline ? 'div' : QDialog" v-model="open" :maximized="!inline && $q.screen.lt.md" :aria-label="t('webmail.compose')" @hide="dismiss">
    <q-card :class="inline ? 'quick-reply q-mt-md' : 'galaris-dialog-card compose'">
      <div v-if="inline" class="row items-center q-px-md q-pt-sm"><strong class="col">{{ t('webmail.quick') }}</strong>
        <q-btn flat dense round icon="close" :aria-label="t('common.close')" @click="dismiss" /></div>
      <DialogHeader v-else :title="t('webmail.compose')" icon="edit" />
      <q-card-section class="galaris-dialog-body compose-fields">
        <div class="sender row items-center no-wrap">
          <MailAccountAvatar :account="account" size="34px" aria-hidden="true" />
          <div class="col">
            <div class="text-weight-medium">{{ account.owner }}</div>
            <div class="text-caption">{{ account.email || account.service }}</div>
          </div>
          <span role="status" class="text-caption text-right">
            {{ saving ? t('webmail.saving') : saved ? t('webmail.saved') : '' }}
          </span>
        </div>
        <div class="recipients">
          <q-input v-model="content.to" :disable="sending" dense outlined :autofocus="!inline" hide-bottom-space
            :label="t('webmail.to')" :placeholder="t('webmail.recipientsHint')" />
          <q-btn no-caps color="secondary" :aria-expanded="copies" :label="t('webmail.copies')" @click="copies = !copies" />
        </div>
        <template v-if="copies">
          <q-input v-model="content.cc" :disable="sending" dense outlined :label="t('webmail.cc')" />
          <q-input v-model="content.bcc" :disable="sending" dense outlined :label="t('webmail.bcc')" />
        </template>
        <q-input v-model="content.subject" :disable="sending" dense outlined maxlength="998" :label="t('webmail.subject')" />
        <div v-if="preferences.templates.length || preferences.signature" class="row items-center">
          <q-btn v-if="preferences.templates.length" dense no-caps icon="article" color="primary" :label="t('webmail.templates')" :disable="busy">
            <q-menu><q-list dense>
              <q-item v-for="(item, i) in preferences.templates" :key="i" v-close-popup clickable @click="messageHtml = plainMessageHtml(item.body) + messageHtml">
                <q-item-section>{{ item.name }}</q-item-section>
              </q-item>
            </q-list></q-menu>
          </q-btn>
          <q-btn v-if="preferences.signature" dense no-caps icon="draw" color="primary" :disable="busy"
            :label="t('webmail.insertSignature')" @click="messageHtml += plainMessageHtml(preferences.signature)" />
        </div>
        <RichTextEditor ref="editor" v-model="messageHtml" toolbar-mode="full" surface="embedded" :readonly="sending"
          :min-height="copies && files.length ? 'clamp(160px, 19dvh, 260px)' : 'clamp(200px, 29dvh, 360px)'" max-height="50dvh" :aria-label="t('webmail.body')"
          :resource-agent-id="account.agent_id" @request-exit="inline ? dismiss() : open = false" />
        <ResourceAttachments compact :resource-id="draft.id" :attachments="files" :resource-source="source" :editable="!sending">
          <template #upload="{ pick, upload, uploading }">
            <ResourceAttachmentInput :small="false" :disabled="busy || uploading" :can-browse="canBrowse"
              :agent-id="account.agent_id" :file-only="t('webmail.fileOnly')" :failure="attachmentError || t('webmail.attachmentFailed')" :choose-files="attach" @pick="pick" @upload="upload" />
          </template>
        </ResourceAttachments>
        <q-input v-if="schedule" v-model="when" type="datetime-local" dense outlined stack-label
          :label="t('webmail.sendAt')" :disable="sending" />
        <q-linear-progress v-if="adding" indeterminate />
      </q-card-section>
      <q-banner v-if="error || attachmentError || tooLong" role="alert" class="bg-solaire-red-light">
        {{ error || attachmentError || t('webmail.messageTooLong') }}
      </q-banner>
      <q-separator />
      <q-card-actions align="right" class="galaris-dialog-actions">
        <q-btn flat round icon="delete" color="negative" :disable="sending || adding" :aria-label="t('webmail.discard')" @click="discard">
          <q-tooltip>{{ t('webmail.discard') }}</q-tooltip>
        </q-btn>
        <q-space />
        <q-btn color="secondary" no-caps :label="t('webmail.save')" :disable="sending || adding" @click="dismiss" />
        <q-btn flat dense round icon="schedule_send" color="primary" :disable="busy" :aria-label="t('webmail.sendAt')"
          :aria-pressed="schedule" @click="schedule = !schedule"><q-tooltip>{{ t('webmail.sendAt') }}</q-tooltip></q-btn>
        <q-btn color="primary" no-caps icon="send" :label="t(schedule ? 'webmail.planSend' : 'webmail.send')" :loading="sending"
          :disable="adding || !canSend || (schedule && !(Date.parse(when) > Date.now()))" @click="submit" />
      </q-card-actions>
    </q-card>
  </component>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { isAxiosError } from 'axios'
import { QDialog, useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { ResourceAttachments, type AttachmentSource, type ResourceAttachment, DialogHeader, RichTextEditor, richTextExcerpt, sanitizeRichHtml, showConfirmationDialog } from '@/core/util'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import type { AttachmentFile } from '@/core/util/composition/resources/attachmentUri'
import ResourceAttachmentInput from '@/core/util/composition/resources/resourceAttachmentInput.vue'
import { sessionGeneration } from '@/core/api'
import { addresses, webmail, type Draft, type MailAccount } from '../../services/webmail'
import { fileData, maxBytes, plainMessageHtml } from './compose'
import MailAccountAvatar from './MailAccountAvatar.vue'

import type { Preferences } from '../../services/webmail'
const props = defineProps<{ inline?: boolean; onUpdated: () => void; preferences: Preferences; initial: Draft; initialFiles: File[]; account: MailAccount }>()
const emit = defineEmits<{ close: [] }>()
const { t } = useI18n()
const $q = useQuasar()
const draft = ref<Draft>(JSON.parse(JSON.stringify(props.initial)))
const content = draft.value.content
const access = usePrivilegeStore()
const canBrowse = computed(() => access.hasAnyPrivilege([privileges.FILE_ACCESS, privileges.FILE_EDIT]))
const attachmentError = ref('')
type LocalPart = ResourceAttachment & { file: File }
function describe(file: File): LocalPart {
  return { file, id: crypto.randomUUID(), name: file.name, size_bytes: file.size, media_type: file.type || 'application/octet-stream' }
}
const files = ref(props.initialFiles.map(describe))
const editor = ref<{ editor?: { commands: { focus(position: 'start'): boolean } } }>()
watch(() => editor.value?.editor, instance => {
  if (props.inline && instance) instance.commands.focus('start')
}, { flush: 'post' })
const lifetime = new AbortController()
if (content.html_body !== undefined) content.html_body = sanitizeRichHtml(content.html_body)
else if (!draft.value.revision) content.html_body = plainMessageHtml(content.body)
const messageHtml = computed({
  get: () => content.html_body ?? plainMessageHtml(content.body),
  set(html: string) {
    content.html_body = html
    content.body = richTextExcerpt(html)
  },
})
const tooLong = computed(() => (content.html_body?.length ?? 0) > 500000 || content.body.length > 500000)
const copies = ref(!!(content.cc || content.bcc))
const open = ref(true)
const adding = ref(false)
const schedule = ref(false)
const when = ref('')
const sending = ref(false)
const busy = computed(() => adding.value || sending.value)
const saving = ref(false)
const saved = ref(!!draft.value.revision)
const error = ref('')
const recipients = computed(() => [content.to, content.cc, content.bcc].flatMap(addresses))
const canSend = computed(() => !tooLong.value && recipients.value.length > 0 && recipients.value.length <= 50
  && recipients.value.every(address => /^[^\s@]+@[^\s@]+$/.test(address)))
const session = sessionGeneration()
let alive = true
let closed = false
let conflicted = false
let version = draft.value.revision ? 0 : 1
let persisted = 0
let timer: ReturnType<typeof setTimeout> | undefined
let pending: Promise<boolean> | undefined
function populated() {
  return !!(content.to || content.cc || content.bcc || content.body || content.html_body || content.subject || content.attachments.length)
}
function failure(e: unknown) {
  const status = isAxiosError(e) ? e.response?.status : 0
  conflicted = status === 409
  error.value = t(status === 409 ? 'webmail.conflict' : status === 413 ? 'webmail.tooLarge' : 'webmail.saveFailed')
}
function save(): Promise<boolean> {
  clearTimeout(timer)
  if (pending) return pending
  if (conflicted) { error.value = t('webmail.conflict'); return Promise.resolve(false) }
  if ((!draft.value.revision && !populated()) || version === persisted) return Promise.resolve(true)
  saving.value = true
  pending = (async () => {
    try {
      while (persisted !== version && session === sessionGeneration()) {
        const current = version
        draft.value.revision = await webmail.save(props.account.id, draft.value)
        persisted = current
      }
      saved.value = persisted === version
      if (saved.value) error.value = ''
      if (alive && saved.value) props.onUpdated()
      return saved.value
    } catch (e) {
      failure(e)
      return false
    } finally { saving.value = false; pending = undefined }
  })()
  return pending
}
watch(content, () => {
  version++
  error.value = ''
  saved.value = false
  clearTimeout(timer)
  timer = setTimeout(() => { void save() }, 1000)
}, { flush: 'sync' })
function close() {
  closed = true
  clearTimeout(timer)
  emit('close')
}
async function dismiss() {
  if (closed) return
  if (sending.value || adding.value) return
  if (await save()) close()
  else if (!open.value) $q.notify({ type: 'negative', message: error.value })
}
function discard() {
  showConfirmationDialog({ title: t('webmail.discard'), message: t('webmail.confirmDiscard'),
    ok: { color: 'negative', label: t('common.delete') }, cancel: true }).onOk(async () => {
    if (!alive) return
    clearTimeout(timer)
    try {
      if (pending && !await pending) return
      if (draft.value.revision && !conflicted) await webmail.remove(props.account.id, draft.value)
      props.onUpdated()
      close()
    } catch (e) { failure(e) }
  })
}
const source: AttachmentSource<LocalPart> = {
  async content(item) { return item.file },
  async add(file, signal) {
    if (!await attach([file], signal)) throw new Error(attachmentError.value)
    return files.value[files.value.length - 1]
  },
  async remove(item) {
    const index = files.value.findIndex(entry => entry.id === item.id)
    if (busy.value || index < 0) throw new Error(t('webmail.attachmentFailed'))
    files.value.splice(index, 1)
    content.attachments.splice(index, 1)
    attachmentError.value = ''
  },
  async rename(item, name) {
    const index = files.value.findIndex(entry => entry.id === item.id)
    if (busy.value || index < 0) throw new Error(t('webmail.attachmentFailed'))
    content.attachments[index].filename = name
    files.value[index].name = name
    return files.value[index]
  },
}
async function attach(entries: (File | AttachmentFile)[], signal?: AbortSignal): Promise<boolean> {
  if (busy.value || !entries.length) return false
  let available = maxBytes - files.value.reduce((sum, item) => sum + item.size_bytes, 0)
  if (entries.length + files.value.length > 20 || entries.reduce((sum, entry) => sum + (entry.size ?? 0), 0) > available) {
    attachmentError.value = t('webmail.tooLarge')
    return false
  }
  adding.value = true
  attachmentError.value = ''
  try {
    const additions: File[] = []
    for (const entry of entries) {
      const file = entry instanceof File ? entry : await entry.load(lifetime.signal)
      available -= file.size
      if (available < 0) { attachmentError.value = t('webmail.tooLarge'); return false }
      additions.push(file)
    }
    const added = await Promise.all(additions.map(file => fileData(file, file.name)))
    if (!alive || signal?.aborted || session !== sessionGeneration()) return false
    files.value.push(...additions.map(describe))
    content.attachments.push(...added)
    return true
  } catch {
    attachmentError.value = t('webmail.attachmentFailed')
    return false
  } finally {
    adding.value = false
    if (!open.value && alive) void dismiss()
  }
}
async function submit() {
  if (sending.value || !canSend.value || adding.value) return
  sending.value = true
  error.value = ''
  try {
    if (!await save() || !alive || session !== sessionGeneration()) return
    const due = schedule.value ? Date.parse(when.value) : props.preferences.undoSeconds
      ? Date.now() + props.preferences.undoSeconds * 1000 : undefined
    if (schedule.value && !(due && due > Date.now())) { error.value = t('webmail.invalid'); return }
    const result = await webmail.send(props.account.id, draft.value, due ? new Date(due).toISOString() : undefined)
    if (result.status === 'scheduled' && due) {
      const queued = { id: draft.value.id, revision: draft.value.revision }
      const account = props.account.id
      $q.notify({ type: 'positive', message: t('webmail.queued', { date: new Date(due).toLocaleString() }),
        timeout: Math.min(10000, Math.max(1000, due - Date.now())), actions: [
          { label: t('webmail.undo'), color: 'white', handler: () => { void undoSend() } },
        ] })
      async function undoSend() {
        if (session !== sessionGeneration()) return
        try {
          await webmail.cancel(account, queued)
          $q.notify({ type: 'positive', message: t('webmail.cancelled') })
          props.onUpdated()
        } catch { $q.notify({ type: 'negative', message: t('webmail.conflict') }) }
      }
      if (alive) { props.onUpdated(); close() }
      return
    }
    if (!alive) return
    if (result.status === 'uncertain') { error.value = t('webmail.uncertain'); return }
    if (result.status === 'error') { version++; error.value = t('webmail.rejected'); return }
    const partial = !!result.rejected_recipients
    $q.notify({ type: partial || !result.archived ? 'warning' : 'positive',
      message: t(partial ? 'webmail.partial' : !result.archived ? 'webmail.unarchived' : 'webmail.sent') })
    props.onUpdated()
    close()
  } catch (e) {
    const status = isAxiosError(e) ? e.response?.status : 0
    error.value = t(status === 422 ? 'webmail.invalid' : status === 409 ? 'webmail.conflict' : 'webmail.uncertain')
  } finally {
    sending.value = false
    if (!open.value && !closed && alive && error.value) $q.notify({ type: 'negative', message: error.value })
  }
}
onBeforeUnmount(() => {
  lifetime.abort()
  clearTimeout(timer)
  if (!closed && !sending.value && !conflicted && session === sessionGeneration()) void save()
  alive = false
})
</script>

<style scoped>
.quick-reply { min-width: 0; }
.quick-reply .compose-fields { padding: 12px; }
.compose { width: 980px; max-width: 96vw; }
.compose-fields { display: grid; grid-template-columns: minmax(0, 1fr); align-content: start; gap: 12px; }
.compose-fields :deep(.tiptap-galaris-editor [data-editor-surface]) { padding: 14px; border: 1px solid var(--rich-editor-border); border-top: 0; }
.sender { gap: 10px; overflow-wrap: anywhere; }
.sender .col { min-width: 0; }
.recipients { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 8px; }
@media (max-width: 1023px) {
  .compose-fields { gap: 10px; padding: 12px; }
}
</style>
