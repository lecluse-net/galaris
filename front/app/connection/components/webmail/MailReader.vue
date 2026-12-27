<template>
  <article :class="['reader', { expanded }]">
    <div class="row items-center q-pa-xs q-gutter-xs mail-action-row reader-bar">
      <q-btn dense flat round icon="arrow_back" :aria-label="t('webmail.back')" @click="emit('back')">
        <q-tooltip>{{ t('webmail.back') }}</q-tooltip>
      </q-btn>
      <template v-if="message">
        <q-btn v-for="direction in [-1,1]" :key="direction" flat dense round :icon="direction < 0 ? 'chevron_left' : 'chevron_right'"
          :disable="direction < 0 ? !previous : !next" :aria-label="t(direction < 0 ? 'webmail.olderUp' : 'webmail.olderDown')" @click="emit('step', direction)" />
        <q-space />
        <template v-if="writable">
          <q-btn dense flat round :icon="flagged ? 'star' : 'star_border'" :color="flagged ? 'solaire-orange' : undefined"
            :aria-label="t(flagged ? 'webmail.unstar' : 'webmail.star')" :disable="changing" @click="change({ action: 'flags', flagged: !flagged })">
            <q-tooltip>{{ t(flagged ? 'webmail.unstar' : 'webmail.star') }}</q-tooltip>
          </q-btn>
          <q-btn dense flat round :icon="seen ? 'mark_email_unread' : 'mark_email_read'"
            :aria-label="t(seen ? 'webmail.markUnread' : 'webmail.markRead')" :disable="changing"
            @click="change({ action: 'flags', seen: !seen })">
            <q-tooltip>{{ t(seen ? 'webmail.markUnread' : 'webmail.markRead') }}</q-tooltip>
          </q-btn>
          <q-btn v-if="archive" dense flat round icon="archive" :aria-label="t('webmail.archive')" :disable="changing"
            @click="change({ action: 'move', mailbox: archive.name })"><q-tooltip>{{ t('webmail.archive') }}</q-tooltip></q-btn>
          <q-btn v-if="targets.length" dense flat round icon="drive_file_move" :aria-label="t('webmail.move')" :disable="changing">
            <q-tooltip>{{ t('webmail.move') }}</q-tooltip>
            <q-menu>
              <q-list>
                <q-item v-for="dest in targets" :key="dest.name" v-close-popup clickable @click="change({ action: 'move', mailbox: dest.name })">
                  <q-item-section>{{ dest.label || dest.name }}</q-item-section>
                </q-item>
              </q-list>
            </q-menu>
          </q-btn>
          <q-btn v-if="!account.shared && folder?.role !== 'trash'" dense flat round icon="delete" color="negative"
            :aria-label="t('webmail.trash')" :disable="changing" @click="trash">
            <q-tooltip>{{ t('webmail.trash') }}</q-tooltip>
          </q-btn>
        </template>
        <q-btn v-if="$q.screen.gt.sm" flat round dense :icon="expanded ? 'fullscreen_exit' : 'fullscreen'"
          :aria-label="t(expanded ? 'webmail.shrink' : 'webmail.expand')" @click="emit('update:expanded', !expanded)" />
        <MailActions v-if="actions.length" :label="t('common.actions')" :actions="actions" />
      </template>
    </div>
    <q-separator />
    <q-linear-progress v-if="loading || changing" indeterminate />
    <q-banner v-if="failed" role="alert" class="bg-solaire-red-light">
      {{ t('webmail.failed') }}
      <template #action><q-btn color="primary" :label="t('webmail.retry')" @click="load" /></template>
    </q-banner>
    <div v-if="message" class="q-pa-md">
      <h2 class="text-h6 q-mt-none q-mb-sm">{{ message.subject || t('mailJournal.noSubject') }}</h2>
      <div v-if="thread.length > 1" class="q-mb-sm">
        <q-item v-for="entry in thread.filter(m => m.ref !== reference)" :key="entry.ref" clickable dense @click="emit('select', entry.ref)">
          <q-item-section class="ellipsis">{{ entry.from_name || entry.from_address }} · {{ entry.preview || entry.subject }}</q-item-section>
          <q-item-section side>{{ entry.date && new Date(entry.date).toLocaleDateString(locale) }}</q-item-section>
        </q-item>
      </div>
      <div class="row items-start no-wrap q-gutter-x-sm">
        <MailAccountAvatar v-if="ownSender" :account="account" size="38px" />
        <PersonAvatar v-else :name="contact?.display_name || message.from_name || message.from_address || '?'" :user-id="contact?.userId" size="38px" />
        <div class="col">
          <div class="row items-baseline">
            <strong class="col">{{ contact?.display_name || message.from_name || message.from_address }}</strong>
            <time v-if="message.date" class="text-caption">{{ new Date(message.date).toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'short' }) }}</time>
          </div>
          <div class="text-caption">{{ message.from_address }}</div>
          <div class="row items-center no-wrap text-caption">
            <span class="ellipsis">{{ t('webmail.to') }} · {{ message.to_addresses[0] || '—' }}{{ recipientCount > 1 ? ' +' + (recipientCount - 1) : '' }}</span>
            <q-btn flat dense round size="sm" :icon="details ? 'expand_less' : 'expand_more'"
              :aria-expanded="details" :aria-label="t('webmail.to')" @click="details = !details" />
          </div>
          <div v-if="details" class="text-caption">
            <div>{{ t('webmail.to') }} · {{ message.to_addresses.join(', ') }}</div>
            <div v-if="message.cc_addresses?.length">{{ t('webmail.cc') }} · {{ message.cc_addresses.join(', ') }}</div>
            <div v-if="message.reply_to_addresses?.length">{{ t('webmail.replyTo') }} · {{ message.reply_to_addresses.join(', ') }}</div>
          </div>
        </div>
      </div>
      <div class="q-my-lg">
        <MailBody :message="message" :account-id="account.id" :preferences="preferences" :loading="loading" @more="load" />
      </div>
      <ResourceAttachments v-if="attachments.length" class="q-mb-sm" compact
        :resource-id="reference" :attachments="attachments" :resource-source="attachmentSource" />
      <q-separator />
      <div class="row q-gutter-sm q-mt-sm" v-if="canCompose">
        <q-btn dense no-caps icon="quickreply" color="primary" :disable="changing || loading" :label="t('webmail.quick')" @click="emit('quick', message)" />
        <q-btn v-for="action in replies" :key="action.mode" no-caps dense :icon="action.icon" color="primary"
          :disable="changing || loading" :label="t('webmail.' + action.mode)" @click="emit('compose', action.mode, message)" />
      </div>
      <slot />
      <MailOperations :personal="!account.agent_id" linked :version="activityVersion" :target="{ connection_id: account.id, message_ref: reference }" />
    </div>
      <MailWorkspace v-if="workspace && message" :action="workspace" :message="message" :account="account"
        @linked="activityVersion++" @close="workspace = null" />
  </article>
</template>

<script setup lang="ts">
import { computed, defineAsyncComponent, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { usePrivilegeStore, privileges } from '@/core/authorize'
import { PersonAvatar, ResourceAttachments, type ContextAction, showConfirmationDialog, type AttachmentSource } from '@/core/util'
import { webmail, type Change, type Folder, type MailAccount, type Message, type Mode, type Summary } from '../../services/webmail'
import type { Preferences } from '../../services/webmail'
import { workspaceActions, lookupSender, type WorkspaceAction, type Sender } from '@/core/util/composition/workspace/mailWorkspace'
import MailBody from './MailBody.vue'
import { labelColors } from './reading'
import MailOperations from './MailOperations.vue'
import MailActions from './MailActions.vue'
import MailAccountAvatar from './MailAccountAvatar.vue'

const MailWorkspace = defineAsyncComponent(() => import('@/core/util/composition/workspace/MailWorkspace.vue'))
const props = defineProps<{
  expanded: boolean; previous: boolean; next: boolean; thread: Summary[]; preferences: Preferences; snoozed: boolean
  account: MailAccount; folder?: Folder; folders: Folder[]; reference: string; flags?: Summary
  writable: boolean; canCompose: boolean; canShare: boolean; changing: boolean
}>()
const emit = defineEmits<{
  back: []; step: [delta: number]; select: [ref: string]; 'update:expanded': [value: boolean]
  quick: [item: Message]; snooze: []; change: [reference: string, change: Change]; compose: [mode: Mode, message: Message]
  share: [kind: 'mail_message', locator: string, name: string]
}>()
const { t, locale } = useI18n()
const workspace = ref<WorkspaceAction | null>(null)
const access = usePrivilegeStore()
const activityVersion = ref(0)
const details = ref(false)
const contact = ref<Sender>()
const ownSender = computed(() => !!props.account.email && props.account.email.toLowerCase() === message.value?.from_address?.toLowerCase())
const recipientCount = computed(() => (message.value?.to_addresses.length ?? 0) + (message.value?.cc_addresses?.length ?? 0))
const actions = computed(() => {
  const values: ContextAction[] = []
  if (props.canShare) values.push({ key: 'share', icon: 'share', label: t('webmail.shareMessage'), run: shareMessage })
  values.push({ key: 'snooze', icon: 'snooze', label: t(props.snoozed ? 'webmail.wake' : 'webmail.snooze'), run: () => emit('snooze') })
  for (const { key, icon } of workspaceActions(access, props.account, !!message.value?.attachments.length)) {
    if (key === 'addSender' && (contact.value || ownSender.value || !message.value?.from_address)) continue
    values.push({ key, icon, label: t('webmail.' + key), separator: key === 'delegate', disabled: props.changing || loading.value,
      run: () => { workspace.value = key } })
  }
  if (props.writable) labelColors.forEach((color, i) => {
    const active = (props.flags?.labels ?? message.value?.labels)?.includes(i+1) ?? false
    values.push({ key: color, icon: active ? 'label_off' : 'label', separator: i === 0, disabled: props.changing,
      label: t(active ? 'webmail.unlabel' : 'webmail.label', { name: t('webmail.tags.' + color) }),
      run: () => change({ action: 'flags', label: [i+1, !active] }) })
  })
  return values
})
const replies = [{ mode: 'reply', icon: 'reply' }, { mode: 'all', icon: 'reply_all' }, { mode: 'forward', icon: 'forward' }] as const
const message = ref<Message | null>(null)
function shareMessage() {
  if (props.canShare && message.value) emit('share', 'mail_message', props.reference, message.value.subject || t('mailJournal.noSubject'))
}
const loading = ref(false)
const failed = ref(false)
const controller = new AbortController()
const { signal } = controller
const targets = computed(() => props.folders.filter(f => f.writable && f.name !== props.folder?.name))
const archive = computed(() => targets.value.find(f => f.role === 'archive'))
const seen = computed(() => props.flags?.seen ?? message.value?.seen)
const flagged = computed(() => props.flags?.flagged ?? message.value?.flagged)
function change(action: Change) { if (!signal.aborted) emit('change', props.reference, action) }
function trash() {
  showConfirmationDialog({ title: t('webmail.trash'), message: t('webmail.confirmTrash'),
    ok: { color: 'negative', label: t('webmail.trash') }, cancel: true }).onOk(() => change({ action: 'trash' }))
}
async function load() {
  loading.value = true
  failed.value = false
  try {
    const next = await webmail.message(props.account.id, props.reference, signal, message.value?.next_body_offset ?? 0)
    if (signal.aborted) return
    if (message.value) {
      next.body = message.value.body + next.body
      next.html_body = message.value.html_body
    } else if (next.from_address && next.from_address.toLowerCase() !== props.account.email?.toLowerCase() && access.hasAnyPrivilege([privileges.CONTACT_ACCESS, privileges.CONTACT_EDIT])) {
      void lookupSender(props.account, next.from_address, signal).then(sender => { if (!signal.aborted) contact.value = sender })
    }
    message.value = next
  } catch { if (!signal.aborted) failed.value = true }
  finally { loading.value = false }
}
const attachments = computed(() => (message.value?.attachments ?? []).map(part => ({
  id: String(part.part_id), name: part.filename, size_bytes: part.size, media_type: part.media_type || 'application/octet-stream', part,
})))
const attachmentSource: AttachmentSource<typeof attachments.value[number]> = {
  content: (item, _preview, request) => webmail.file(props.account.id, props.reference, item.part,
    request ? AbortSignal.any([signal, request]) : signal),
}
let marked = false
watch([() => !!message.value, () => props.preferences.readDelay, seen, () => props.writable], ([ready, delay, read, writable], _, cleanup) => {
  if (!ready || !delay || read || !writable || marked) return
  const timer = setTimeout(() => {
    if (!document.hidden && !props.changing && !signal.aborted) { marked = true; change({ action: 'flags', seen: true }) }
  }, delay * 1000)
  cleanup(() => clearTimeout(timer))
})
onMounted(load)
onBeforeUnmount(() => controller.abort())
</script>

<style scoped>
.reader { min-width: 0; min-height: 0; overflow-y: auto; overflow-wrap: anywhere; }
.reader-bar { position: sticky; top: 0; z-index: 2; background: white; }
.body--dark .reader-bar, .body--dark .reader.expanded { background: var(--q-dark); }
.reader.expanded > .q-pa-md { max-width: 1000px; margin: auto; }
</style>
