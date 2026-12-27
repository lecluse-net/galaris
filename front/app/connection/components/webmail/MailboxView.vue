<template>
  <MailPreferences v-if="showSettings" :account="account.email || account.owner" :value="settings"
    :compose="composeAllowed" :busy="settingsBusy" :error="settingsError" @close="showSettings = false" @save="saveSettings" />
  <MailSnooze v-if="snoozing" :busy="settingsBusy" @save="setSnooze" @close="snoozing = ''" />
  <MailComposer v-if="editor && !editor.inline" :preferences="settings" :account="account" :initial="editor.draft" :initial-files="editor.files" @close="editor = null" :on-updated="onDraft" />
  <MailPanes :expanded="expanded" v-model:sidebar="sidebar" v-model:list="list">
    <template #folders>
      <aside v-if="!readingOnly" class="mail-side">
        <div class="row items-center no-wrap q-mb-sm">
          <slot name="account" />
          <q-btn dense flat round icon="settings" color="primary" :aria-label="t('webmail.settings')" @click="editSettings">
            <q-tooltip>{{ t('webmail.settings') }}</q-tooltip>
          </q-btn>
          <q-btn v-if="$q.screen.lt.md" flat round icon="sync" color="primary" :aria-label="t('webmail.sync')" @click="emit('refreshAccounts')">
            <q-tooltip>{{ t('webmail.sync') }}</q-tooltip>
          </q-btn>
        </div>
        <q-btn v-if="composeAllowed" class="full-width q-mb-sm" color="primary" icon="edit" no-caps
          :disable="changing || busy || !!editor" :label="t('webmail.compose')" @click="compose('new')" />
        <q-linear-progress v-if="loadingFolders && !allFolders.length" indeterminate />
        <q-banner v-else-if="folderError" role="alert" class="bg-solaire-red-light rounded-borders">
          {{ t('webmail.folderError') }}
          <template #action><q-btn color="primary" :label="t('webmail.retry')" @click="loadFolders()" /></template>
        </q-banner>
        <MailFolders :dragging="!!drag" @drop="drop" @preview="prefetch" :folders="allFolders" :choices="choices" :location="location" :connection-id="account.id"
          :account-label="account.email || account.owner" :manage="composeAllowed" :can-share="canShare" :delegated="account.shared" :busy="changing || loadingFolders"
          @emptied="folderEmptied" @reload="emit('refreshAccounts')" @navigate="navigate" @changed="folderChanged" @share="item => share('mail_folder', item.name, item.label)" />
      </aside>
    </template>
    <template #messages>
      <div v-if="!readingOnly" class="mail-index">
        <div v-if="folder" class="q-pa-sm">
          <div class="row items-center no-wrap q-gutter-x-xs">
            <q-input ref="searchInput" :model-value="filters.text" clearable outlined dense class="col" :placeholder="t(allFoldersSearch ? 'webmail.everywhere' : 'webmail.search')"
              :aria-label="t(allFoldersSearch ? 'webmail.everywhere' : 'webmail.search')" :debounce="300" @update:model-value="value => search(String(value ?? ''))">
              <template #prepend><q-icon name="search" /></template>
            </q-input>
            <q-btn dense flat round icon="tune" :aria-label="t('webmail.filters')" :color="advanced || filtered ? 'primary' : undefined"
              :aria-expanded="advanced" @click="advanced = !advanced" />
            <q-btn dense flat round icon="refresh" :aria-label="t('mailJournal.refresh')" @click="refreshNow" />
          </div>
          <div v-if="advanced" class="q-gutter-y-sm q-pt-sm">
            <q-toggle v-model="allFoldersSearch" :label="t('webmail.everywhere')" @update:model-value="refresh" />
            <div class="text-caption">{{ t('webmail.operators') }}</div>
            <q-input v-for="field in fields" :key="field" v-model="searchForm[field]" dense outlined
              :type="field === 'before' || field === 'since' ? 'date' : 'text'" :label="t('webmail.' + field)"
              stack-label @keyup.enter="applySearch" />
            <div class="row justify-end q-gutter-sm">
              <q-btn color="secondary" :label="t('webmail.reset')" @click="resetSearch" />
              <q-btn color="primary" :label="t('webmail.apply')" @click="applySearch" />
            </div>
          </div>
          <div class="row q-gutter-x-xs items-center q-pt-xs">
            <q-checkbox v-if="selectable" dense :model-value="allChecked" :disable="changing" class="q-mr-xs"
              :aria-label="t('webmail.selectPage')" @update:model-value="togglePage" />
            <template v-if="checked.length">
              <strong class="q-mr-xs">{{ checked.length }}</strong>
              <q-btn v-for="entry in selectionActions" :key="entry.key" flat round dense
                :icon="entry.icon" :aria-label="t('webmail.' + entry.key)" :disable="changing"
                :color="entry.key === 'trash' ? 'negative' : 'primary'" @click="applySelection(entry.change)">
                <q-tooltip>{{ t('webmail.' + entry.key) }}</q-tooltip>
              </q-btn>
              <q-btn v-if="targets.length" flat round dense icon="drive_file_move" color="primary"
                :aria-label="t('webmail.move')" :disable="changing">
                <q-tooltip>{{ t('webmail.move') }}</q-tooltip>
                <q-menu>
                  <q-list>
                    <q-item v-for="dest in targets" :key="dest.name" v-close-popup clickable
                      @click="applySelection({ action: 'move', mailbox: dest.name })">
                      <q-item-section>{{ dest.label || dest.name }}</q-item-section>
                    </q-item>
                  </q-list>
                </q-menu>
              </q-btn>
            </template>
            <template v-else>
              <q-chip v-for="key in quick" :key="key" clickable dense :icon="key === 'unread' ? 'mark_email_unread' : 'star'"
                :color="filters[key] ? 'primary' : undefined" :text-color="filters[key] ? 'white' : undefined"
                :aria-pressed="!!filters[key]" @click="filters[key] = filters[key] ? undefined : true; refresh()">
                {{ t('webmail.' + key) }}
              </q-chip>
              <q-btn v-if="filtered || allFoldersSearch" size="sm" flat round icon="filter_alt_off" :aria-label="t('webmail.reset')" @click="resetSearch" />
            </template>
          </div>
        </div>
        <div v-else-if="location" class="row items-center q-pa-sm">
          <strong class="col">{{ choices.find(choice => choice.value === location)?.label }}</strong>
          <q-btn dense flat round icon="refresh" :aria-label="t('mailJournal.refresh')" @click="refresh" />
        </div>
        <q-separator />
        <q-linear-progress v-if="changing && checked.length" indeterminate />
        <q-banner v-if="syncFailed" dense role="alert" class="bg-solaire-red-light">
          {{ t('webmail.syncFailed') }}
          <template #action><q-btn color="primary" :label="t('webmail.retry')" @click="refreshNow" /></template>
        </q-banner>
        <q-linear-progress v-if="(busy || loadingFolders) && !rows.length" indeterminate />
        <q-banner v-else-if="failed" role="alert" class="bg-solaire-red-light">
          {{ t('webmail.failed') }}
          <template #action><q-btn color="primary" :label="t('webmail.retry')" @click="loadPage" /></template>
        </q-banner>
        <q-list v-else-if="rows.length" ref="rowList" separator class="mail-rows" :class="{ compact: settings.compact }">
          <q-item v-for="row in rows" :key="row.ref" clickable :active="threadFor(row.ref).some(item => item.ref === selected)"
            :draggable="selectable" @dragstart="dragStart($event, row.ref)" @dragend="drag = ''"
            active-class="bg-solaire-blue-light" dense class="q-px-sm q-py-none mail-action-row" @click="rowClick($event, row)">
            <q-item-section v-if="selectable" side class="q-pr-sm">
              <q-checkbox v-model="checked" dense :val="row.ref" :disable="changing"
                :aria-label="t('webmail.selectRow') + ' ' + (row.subject || t('mailJournal.noSubject'))" @click.stop />
            </q-item-section>
            <q-item-section>
              <div class="row no-wrap items-center q-gutter-x-xs">
                <q-icon v-if="!row.seen" name="circle" size="9px" color="primary" />
                <span :class="['col ellipsis', !row.seen && 'text-weight-bold']">{{ row.sender || t('webmail.noRecipient') }}</span>
                <q-icon v-if="row.attachment" name="attach_file" size="16px" />
                <span class="text-caption">{{ shortDate(row.date) }}</span>
              </div>
              <div v-if="row.mailbox" class="text-caption text-primary ellipsis">{{ row.mailbox }}</div>
              <q-item-label lines="1" :class="!row.seen && 'text-weight-bold'"><q-icon v-for="label in row.labels" :key="label" name="label" :color="'solaire-' + labelColors[label-1]" />
                <q-badge v-if="threadFor(row.ref).length > 1" class="q-mr-xs">{{ threadFor(row.ref).length }}</q-badge>
                {{ row.subject || t('mailJournal.noSubject') }}</q-item-label>
              <div v-if="row.draft?.send_state" class="text-caption" :class="row.draft.send_at ? 'text-primary' : 'text-negative'">
                {{ row.draft.send_at ? t('webmail.queued', { date: new Date(row.draft.send_at).toLocaleString(locale) }) :
                  t(row.draft.send_state === 'uncertain' ? 'webmail.uncertain' : 'webmail.scheduleBlocked') }}
              </div>
              <q-item-label v-if="row.preview && !settings.compact" lines="1" caption>{{ row.preview }}</q-item-label>
            </q-item-section>
            <q-item-section side class="q-pl-xs">
              <q-icon v-if="row.flagged" name="star" color="solaire-orange" size="18px" />
              <MailActions :label="t('common.actions') + ' · ' + (row.subject || t('mailJournal.noSubject'))" :actions="rowActions(row)" />
            </q-item-section>
          </q-item>
        </q-list>
        <div v-else-if="!folderError || location === 'drafts'" class="q-pa-lg text-center text-body2">
          <q-icon name="inbox" color="primary" size="36px" class="q-mb-sm" />
          <div>{{ t(location === 'drafts' ? 'webmail.emptyDrafts' : 'webmail.empty') }}</div>
        </div>
        <div v-if="location && (rows.length || page || next)" class="row items-center justify-between q-px-sm q-py-xs q-mt-auto">
          <q-select v-model="limit" dense borderless :options="[10, 20, 50, 100, 500]" :aria-label="t('webmail.perPage')" @update:model-value="refresh" />
          <span class="text-caption">{{ t('webmail.page', { n: page + 1 }) }}</span>
          <div>
            <q-btn dense round flat icon="chevron_left" :disable="busy || !page" :aria-label="t('webmail.previous')" @click="movePage(-1)" />
            <q-btn dense round flat icon="chevron_right" :disable="busy || !next" :aria-label="t('webmail.next')" @click="movePage(1)"
              @mouseenter="prefetch(folder, true)" @mouseleave="prefetch()" @focus="prefetch(folder, true)" @blur="prefetch()" />
          </div>
        </div>
      </div>
    </template>
    <template #reader>
      <MailReader v-if="selected" :key="selected" :reference="selected" :account="account" :folder="sourceFolder" :folders="folders"
        :preferences="settings" :previous="position > 0" :next="position >= 0 && position < navigable.length-1"
        :thread="threadFor(selected)" v-model:expanded="expanded" :snoozed="Date.parse(settings.snoozed[selected] ?? '') > now"
        @step="step" @select="selected = $event" @snooze="snooze(selected)" @quick="value => compose('reply', value, undefined, true)"
        :writable="editable && !!(sourceFolder?.writable || selectedGrant?.can_write)" :changing="changing"
        :can-share="canShare" :can-compose="composeAllowed && !editor" :flags="flags"
        @back="selected = null" @change="change" @compose="compose" @share="share">
        <MailComposer v-if="editor?.inline" inline :account="account" :initial="editor.draft" :initial-files="editor.files"
          :preferences="settings" @close="editor = null" :on-updated="onDraft" />
      </MailReader>
      <div v-else-if="!$q.screen.lt.md" class="column full-height items-center justify-center q-pa-lg text-center">
        <q-icon name="drafts" size="52px" color="primary" class="q-mb-md" />
        <div class="text-subtitle1 text-weight-medium">{{ account.email || account.owner }}</div>
        <div class="text-body2 q-mt-xs">{{ t('webmail.select') }}</div>
      </div>
    </template>
  </MailPanes>
  <q-dialog v-if="moving" :model-value="true" @update:model-value="moving = null">
    <q-card class="galaris-dialog-card move-dialog">
      <DialogHeader :title="t('webmail.move')" icon="drive_file_move" />
      <q-list class="galaris-dialog-body scroll">
        <q-item v-for="dest in targets" :key="dest.name" clickable @click="moveMessage(dest)">
          <q-item-section avatar><q-icon name="folder" /></q-item-section>
          <q-item-section>{{ dest.label || dest.name }}</q-item-section>
        </q-item>
      </q-list>
    </q-card>
  </q-dialog>
  <q-dialog v-if="sharing && !canShare && sharedFolder" :model-value="true" @update:model-value="sharing = null">
    <q-card class="galaris-dialog-card move-dialog">
      <DialogHeader :title="t('webmail.sharingRules')" icon="share" />
      <q-card-section class="galaris-dialog-body scroll">
        <div class="text-subtitle1 text-weight-bold">{{ sharedFolder.label }}</div>
        <div class="row items-center q-gutter-x-sm q-mb-sm">
          <span>{{ t('webmail.myAccess') }}</span>
          <q-chip dense color="solaire-blue-light" text-color="primary">
            {{ t(editable && sharedFolder.writable ? 'webmail.writable' : 'webmail.readOnly') }}
          </q-chip>
        </div>
        <div v-if="sharedFolder.shared">{{ t('webmail.direct') }}</div>
        <div v-if="sharedFolder.inherited_from">{{ t('webmail.inherited', { name: sharedFolder.inherited_from }) }}</div>
        <div v-if="account.agent_id || account.shared" class="q-mt-sm">
          {{ t(account.agent_id ? 'webmail.agentRules' : 'webmail.delegatedRules') }}
        </div>
      </q-card-section>
    </q-card>
  </q-dialog>
  <WorkspaceSharingDialog v-if="sharing && canShare" :key="sharing.locator" :model-value="true" v-bind="sharing"
    :connection-id="account.id" @update:model-value="sharing = null" @saved="refreshPolicies">
    <template v-if="sharing.kind === 'mail_folder'" #default>
      <q-banner dense class="bg-solaire-blue-light q-mb-sm">
        {{ t('webmail.scope') }}
        <div v-if="sharedFolder?.inherited_from">{{ t('webmail.inherited', { name: sharedFolder.inherited_from }) }}</div>
        <q-btn v-for="parent in sharedParents" :key="parent.name" dense no-caps color="primary" icon="account_tree"
          class="q-mt-sm q-mr-sm" :label="t('webmail.parentRules', { name: parent.label })" @click="parentSharing = parent" />
      </q-banner>
    </template>
  </WorkspaceSharingDialog>
  <WorkspaceSharingDialog v-if="parentSharing && canShare" :model-value="true" :connection-id="account.id"
    kind="mail_folder" :locator="parentSharing.name" :name="parentSharing.label"
    @update:model-value="parentSharing = null" @saved="refreshPolicies">
    <q-banner dense class="bg-solaire-blue-light q-mb-sm">{{ t('webmail.scope') }}</q-banner>
  </WorkspaceSharingDialog>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch, nextTick } from 'vue'
import { useQuasar } from 'quasar'
import { isAxiosError } from 'axios'
import { watchMailbox } from '@/core/util/composition/workspace/mailWorkspace'
import { useI18n } from 'vue-i18n'
import { DialogHeader, showConfirmationDialog, startVisiblePolling, type ContextAction } from '@/core/util'
import { createVisiblePoller, isCatalogueAccessDenied } from '@/core/util/facade'
import WorkspaceSharingDialog from '@/core/util/composition/workspace/WorkspaceSharingDialog.vue'
import { webmail, type Change, type Draft, type DraftRow, type Folder, type Grant, type MailAccount,
  type Message, type Mode, type Search, type Summary } from '../../services/webmail'
import MailFolders from './MailFolders.vue'
import MailActions from './MailActions.vue'
import MailPanes from './MailPanes.vue'
import MailReader from './MailReader.vue'
import MailComposer from './MailComposer.vue'
import MailPreferences from './MailPreferences.vue'
import MailSnooze from './MailSnooze.vue'
import { useMailSettings } from './useMailSettings'
import { labelColors, groupMessages, searchTerms } from './reading'
import { draftFile, prepareDraft } from './compose'

const sidebar = defineModel<number>('sidebar', { required: true })
const list = defineModel<number>('list', { required: true })
const props = defineProps<{ account: MailAccount; editable: boolean; forceReload?: boolean; refreshVersion?: number }>()
const emit = defineEmits<{ reload: []; refreshAccounts: [] }>()
const { t, locale } = useI18n()
const $q = useQuasar()
const { settings, showSettings, settingsBusy, settingsReady, settingsError, editSettings, saveSettings } = useMailSettings(props.account.id)
const expanded = ref(false)
const drag = ref('')
const snoozing = ref('')
const now = ref(Date.now())
const allFoldersSearch = ref(false)
const searchInput = ref<{ focus: () => void }>()
const rowList = ref<{ $el: HTMLElement }>()
const composeAllowed = computed(() => props.editable && !props.account.shared)
const canShare = computed(() => composeAllowed.value && !props.account.agent_id)
const allFolders = ref<Folder[]>([])
const folders = computed(() => allFolders.value.filter(f => f.selectable))
// A failed read clears permissions but keeps the shared view reachable for a retry.
// Only a confirmed empty list means no individual messages are shared.
const grants = ref<Grant[] | undefined>([])
const selected = ref<string | null>(null)
const location = ref('')
const readingOnly = computed(() => $q.screen.lt.md && !!selected.value)
const folder = computed(() => folders.value.find(f => 'folder:' + f.name === location.value))
const selectedGrant = computed(() => grants.value?.find(g => g.locator === selected.value))
const icons = { inbox: 'inbox', sent: 'send', trash: 'delete', junk: 'report', archive: 'archive', drafts: 'drafts' }
const choices = computed(() => {
  const values: { folder?: Folder; value: string; icon: string; label: string }[] = folders.value.map(f => ({ folder: f, value: 'folder:' + f.name, icon: f.role ? icons[f.role] : 'folder',
    label: f.role === 'inbox' ? t('webmail.inbox') : f.role === 'drafts' ? t('webmail.serverDrafts') : f.label || f.name }))
  const inbox = values.findIndex(v => v.icon === 'inbox')
  if (inbox > 0) values.unshift(...values.splice(inbox, 1))
  if (composeAllowed.value) values.splice(inbox < 0 ? 0 : 1, 0, { value: 'drafts', label: t('webmail.drafts'), icon: 'edit_note' })
  if (!grants.value || grants.value.length || location.value === 'shared') values.push({ value: 'shared', label: t('webmail.shared'), icon: 'group' })
  if (Object.values(settings.value.snoozed).some(date => Date.parse(date) > now.value) || location.value === 'snoozed') {
    values.push({ value: 'snoozed', label: t('webmail.snoozed'), icon: 'snooze' })
  }
  return values
})
const loadingFolders = ref(false)
const folderError = ref(false)
const busy = ref(false)
const changing = ref(false)
const failed = ref(false)
const page = ref(0)
const limit = ref(50)
const cursors: (string | undefined)[] = []
const next = ref(false)
const messages = ref<Summary[]>([])
const drafts = ref<DraftRow[]>([])
const flags = computed(() => messages.value.find(m => m.ref === selected.value))
const sourceFolder = computed(() => flags.value?.mailbox ? folders.value.find(f => f.name === flags.value?.mailbox) : folder.value)
const editor = ref<{ inline?: boolean; draft: Draft; files: File[] } | null>(null)
function editDraft(draft: Draft, inline = false) {
  // Decode before mounting so a corrupt attachment never replaces a saved draft.
  editor.value = { inline, draft, files: draft.content.attachments.map(draftFile) }
}
const sharing = ref<{ kind: 'mail_folder' | 'mail_message'; locator: string; name: string } | null>(null)
const fields = ['from_address', 'to_address', 'subject', 'since', 'before'] as const
const quick = ['unread', 'flagged'] as const
const advanced = ref(false)
const defaults = (): Search => ({ text: '', from_address: '', to_address: '', subject: '' })
const filters = ref(defaults())
const searchForm = ref(defaults())
const filtered = computed(() => allFoldersSearch.value || fields.some(key => !!filters.value[key]))
const lifecycle = new AbortController()
let request: AbortController | undefined
let folderRequest: AbortController | undefined
let firstLoad = true
const visible = computed(() => messages.value.filter(item => {
  const hidden = Date.parse(settings.value.snoozed[item.ref] ?? '') > now.value
  return location.value === 'snoozed' ? hidden : !hidden
}))
const groups = computed(() => settings.value.threads ? groupMessages(visible.value) : visible.value.map(row => [row]))
const byRef = computed(() => new Map(groups.value.flatMap(group => group.map(row => [row.ref, group] as const))))
function threadFor(reference: string) { return byRef.value.get(reference) ?? [] }
const navigable = computed(() => groups.value.flat())
const position = computed(() => navigable.value.findIndex(row => row.ref === selected.value))
function step(delta: number) {
  const item = navigable.value[position.value + delta]
  if (item) selected.value = item.ref
}
const rows = computed(() => location.value === 'drafts'
  ? drafts.value.map(d => ({ mailbox: '', labels: [] as number[], ref: d.id, subject: d.preview.subject, preview: d.preview.body, date: d.updated_at,
    sender: d.preview.to, attachment: d.preview.has_attachments, seen: true, flagged: false, draft: d }))
  : groups.value.map(group => group[0]!).map(m => ({ mailbox: folders.value.find(f => f.name === m.mailbox)?.label, labels: m.labels,
    ref: m.ref, subject: m.subject, preview: m.preview, date: m.date, sender:
    folder.value?.role === 'sent' ? m.to_addresses.join(', ') : m.from_name || m.from_address,
    attachment: m.has_attachments, seen: m.seen, flagged: m.flagged, draft: undefined })))

const moving = ref<string | null>(null)
function moveMessage(dest: Folder) {
  const reference = moving.value
  moving.value = null
  if (reference) void change(reference, { action: 'move', mailbox: dest.name })
}
const checked = ref<string[]>([])
const selectable = computed(() => !!(props.editable && !allFoldersSearch.value && folder.value?.writable && visible.value.length))
const allChecked = computed(() => checked.value.length === 0 ? false : checked.value.length === rows.value.length ? true : null)
const targets = computed(() => folders.value.filter(f => f.writable && f.name !== folder.value?.name))
const selectionActions = computed(() => {
  const values: { key: string; icon: string; change: Change }[] = [
    { key: 'markRead', icon: 'mark_email_read', change: { action: 'flags', seen: true } },
    { key: 'markUnread', icon: 'mark_email_unread', change: { action: 'flags', seen: false } },
  ]
  const archive = targets.value.find(f => f.role === 'archive')
  if (archive) values.push({ key: 'archive', icon: 'archive', change: { action: 'move', mailbox: archive.name } })
  if (!props.account.shared && folder.value?.role !== 'trash') values.push({ key: 'trash', icon: 'delete', change: { action: 'trash' } })
  return values
})
function rowActions(row: (typeof rows.value)[number]) {
  const actions: ContextAction[] = [
    { key: 'open', label: t('webmail.openItem'), icon: row.draft ? 'edit' : 'mail', run: () => openRow(row) },
  ]
  const draft = row.draft
  if (draft?.send_at) return [{ key: 'cancel', icon: 'schedule_send', label: t('webmail.cancelSend'), run: () => cancelScheduled(draft) }]
  if (draft) {
    actions.push({ key: 'discard', icon: 'delete', label: t('webmail.discard'), negative: true, run: () => discard(draft) })
    return actions
  }
  if (composeAllowed.value) {
    for (const mode of ['reply', 'all', 'forward'] as const) {
      actions.push({ key: mode, icon: mode === 'all' ? 'reply_all' : mode, label: t('webmail.' + mode),
        disabled: changing.value || busy.value || !!editor.value, run: () => compose(mode, undefined, row.ref) })
    }
  }
  actions.push({ key: 'snooze', icon: 'snooze', label: t(location.value === 'snoozed' ? 'webmail.wake' : 'webmail.snooze'), run: () => snooze(row.ref) })
  if (canShare.value) actions.push({ key: 'share', icon: 'share', label: t('webmail.shareMessage'),
    run: () => share('mail_message', row.ref, row.subject || t('mailJournal.noSubject')) })
  if (allFoldersSearch.value || !props.editable || !(folder.value?.writable || grants.value?.some(g => g.locator === row.ref && g.can_write))) return actions
  const disabled = changing.value
  if (targets.value.length) actions.push({ key: 'move', icon: 'drive_file_move', label: t('webmail.move'), disabled,
    run: () => { moving.value = row.ref } })
  actions.push({ key: 'star', icon: row.flagged ? 'star_border' : 'star', disabled,
    label: t(row.flagged ? 'webmail.unstar' : 'webmail.star'), run: () => change(row.ref, { action: 'flags', flagged: !row.flagged }) })
  for (const { key, icon, change: action } of selectionActions.value) {
    if (key === (row.seen ? 'markRead' : 'markUnread')) continue
    const trash = key === 'trash'
    const pending = request
    const apply = () => { if (!pending?.signal.aborted) return change(row.ref, action) }
    actions.push({ key, icon, disabled, negative: trash, label: t('webmail.' + key),
      run: () => trash ? showConfirmationDialog({ title: t('webmail.trash'), message: t('webmail.confirmTrash'),
        ok: { color: 'negative', label: t('webmail.trash') }, cancel: true }).onOk(apply) : apply() })
  }
  return actions
}
function togglePage() {
  checked.value = allChecked.value ? [] : rows.value.map(row => row.ref)
}
function applySelection(action: Change) {
  const pending = request
  const refs = [...checked.value]
  async function apply() {
    if (!pending || pending.signal.aborted || changing.value || !selectable.value) return
    changing.value = true
    let failures = 0
    try {
      for (const reference of refs) {
        if (pending.signal.aborted) return
        try { await saveChange(reference, action) } catch { failures++ }
      }
      if (!pending.signal.aborted) {
        if (failures) $q.notify({ type: 'negative', message: t('webmail.updateFailed', { n: failures }) })
        await loadPage()
        void updateCounts()
      }
    } finally { changing.value = false }
  }
  if (action.action !== 'trash') { void apply(); return }
  showConfirmationDialog({ title: t('webmail.trash'), message: t('webmail.trashSelection', { n: refs.length }),
    ok: { color: 'negative', label: t('webmail.trash') }, cancel: true }).onOk(apply)
}
function shortDate(raw: string | null) {
  if (!raw) return ''
  const date = new Date(raw)
  if (Number.isNaN(date.getTime())) return ''
  return new Intl.DateTimeFormat(locale.value, date.toDateString() === new Date().toDateString()
    ? { hour: '2-digit', minute: '2-digit' } : { month: 'short', day: 'numeric' }).format(date)
}
function share(kind: 'mail_folder' | 'mail_message', locator: string, name: string) {
  if (kind === 'mail_folder' || canShare.value) sharing.value = { kind, locator, name }
}
const sharedFolder = computed(() => sharing.value?.kind === 'mail_folder'
  ? allFolders.value.find(f => f.name === sharing.value?.locator) : undefined)
const parentSharing = ref<Folder | null>(null)
const sharedParents = computed(() => {
  const child = sharedFolder.value
  if (!child?.delimiter) return []
  return allFolders.value.filter(parent => parent.shared && child.name.startsWith(parent.name + child.delimiter))
})
function refreshPolicies() {
  if (sharing.value?.kind === 'mail_folder') void loadFolders(location.value, true)
}
function folderEmptied(name: string) {
  void updateCounts()
  if (folder.value?.name === name || allFoldersSearch.value) refresh()
}
function folderChanged(target: string | null, source?: string) {
  const preferred = target ? 'folder:' + target : location.value
  if (source && folder.value) {
    const { name, delimiter } = folder.value
    if (name === source || (delimiter && name.startsWith(source + delimiter))) {
      request?.abort()
      selected.value = null
      location.value = ''
      messages.value = []
      checked.value = []
      busy.value = false
    }
  }
  void loadFolders(preferred)
}
watch(() => props.refreshVersion, () => { void loadFolders(location.value, true, true) })
async function loadFolders(preferred = location.value, keepPage = false, refreshMessages = false) {
  folderRequest?.abort()
  const controller = folderRequest = new AbortController()
  const { signal } = controller
  loadingFolders.value = true
  folderError.value = false
  try {
    const force = keepPage || firstLoad && props.forceReload || !!location.value
    const [tree, shared] = await Promise.all([webmail.folders(props.account.id, signal, force),
      props.account.shared ? webmail.shared(props.account.id, signal) : []])
    if (signal.aborted) return
    const previous = new Map(allFolders.value.map(item => [item.name, item.unread]))
    allFolders.value = tree.folders.map(item => ({ ...item, unread: item.unread ?? previous.get(item.name) }))
    grants.value = shared
    const first = choices.value.find(v => v.value.startsWith('folder:')) ?? choices.value[0]
    const newlyAvailable = location.value === 'shared' && !previous.size && first?.folder
    if (keepPage && !newlyAvailable && choices.value.some(item => item.value === location.value)) {
      if (refreshMessages && location.value === preferred) {
        loadingFolders.value = false
        if (folder.value && !allFoldersSearch.value) return refreshNow()
        void readPage(page.value, shared, true)
      }
    } else if (first) {
      navigate((newlyAvailable ? first : choices.value.find(item => item.value === preferred) ?? first).value, shared)
    } else {
      navigate('', shared)
    }
    if (tree.refresh && !force) {
      // The cached folder list is already usable. Reconcile it independently
      // of the page request, without navigating back if the reader moves on.
      void loadFolders(location.value, true)
    } else if (folders.value.length) void updateCounts(force)
  } catch (error) {
    if (!signal.aborted) {
      if (accessLost(error)) return resetAccess()
      folderError.value = true
      controller.abort()
    }
  } finally { if (folderRequest === controller && !lifecycle.signal.aborted) loadingFolders.value = false }
}
function navigate(value: string, initialGrants?: Grant[]) {
  if (value && value === location.value && !initialGrants && folder.value && !filtered.value && !allFoldersSearch.value && !page.value) {
    refreshNow()
    return
  }
  location.value = value
  advanced.value = false
  allFoldersSearch.value = false
  clearFilters()
  void readPage(0, initialGrants, firstLoad && props.forceReload)
  firstLoad = false
}
function search(value: string) { filters.value.text = value; refresh() }
function clearFilters() { filters.value = defaults(); searchForm.value = defaults() }
function resetSearch() { allFoldersSearch.value = false; clearFilters(); refresh() }
function applySearch() {
  for (const field of fields) filters.value[field] = searchForm.value[field] || ''
  advanced.value = false
  refresh()
}
function refresh() { void readPage(0) }
function refreshNow() {
  checkpoint = undefined
  if (!folder.value || allFoldersSearch.value || busy.value || failed.value) {
    void readPage(page.value, undefined, true)
    return
  }
  void monitor.refresh()
}
function movePage(delta: number) { void readPage(page.value + delta, grants.value) }
// Warm just the page the reader is pointing to. Do not fetch message bodies
// or attachments speculatively. Opening it still checks permissions on the API.
let hover: ReturnType<typeof setTimeout> | undefined
let preloading = false
function prefetch(target?: Folder, following = false) {
  clearTimeout(hover)
  if (!props.account.live_updates || !target?.selectable || preloading || limit.value > 100 ||
      (following ? !next.value || allFoldersSearch.value : target === folder.value)) return
  hover = setTimeout(() => {
    if (busy.value || changing.value || document.hidden || drag.value || lifecycle.signal.aborted) return
    const query = following ? searchTerms({ ...filters.value, since: filters.value.since || undefined, before: filters.value.before || undefined }) : defaults()
    preloading = true
    // The foreground read reports errors if the user opens this folder.
    void webmail.page(props.account.id, target.name, query, limit.value,
      following ? cursors[page.value + 1] : undefined, lifecycle.signal)
      .catch(() => undefined).finally(() => { preloading = false })
  }, 250)
}
function loadPage() { return readPage(page.value) }
let displayed = ''
function clearPage() {
  displayed = ''
  selected.value = null
  checked.value = []
  drafts.value = []
  messages.value = []
  next.value = false
}
function reconcileSelection() {
  const refs = new Set(messages.value.map(row => row.ref))
  if (selected.value && !refs.has(selected.value)) selected.value = null
  checked.value = checked.value.filter(ref => refs.has(ref))
}
function accessLost(error: unknown) {
  return isCatalogueAccessDenied(error) || (isAxiosError(error) && [404, 422].includes(error.response?.status ?? 0))
}
function resetAccess() {
  stopSync()
  request?.abort()
  busy.value = false
  clearPage()
  grants.value = undefined
  allFolders.value = []
  failed.value = true
  if (!firstLoad) emit('reload')
  else folderError.value = true
}
function missingHeader(reference: string): Summary {
  return {
    ref: reference, subject: t('webmail.failed'), from_address: '', from_name: t('webmail.shared'),
    date: null, seen: true, flagged: false, has_attachments: false, to_addresses: [],
  }
}
async function readPage(target: number, knownGrants?: Grant[], force = false) {
  clearTimeout(hover)
  stopSync()
  checkpoint = undefined
  retryDelay = 30_000
  syncFailed.value = false
  request?.abort()
  const controller = request = new AbortController()
  const { signal } = controller
  const context = JSON.stringify([location.value, target, limit.value, allFoldersSearch.value, filters.value])
  const keep = displayed === context && rows.value.length > 0
  rangeStart = drag.value = ''
  page.value = target
  if (!target) cursors.length = 0
  busy.value = true
  failed.value = false
  moving.value = null
  if (!keep) clearPage()
  const offset = page.value * limit.value
  try {
    if (location.value === 'drafts') {
      const result = await webmail.drafts(props.account.id, limit.value, offset, signal)
      if (signal.aborted) return
      drafts.value = result
      next.value = result.length === limit.value
    } else if (location.value === 'snoozed') {
      const entries = Object.keys(settings.value.snoozed).filter(ref => Date.parse(settings.value.snoozed[ref]!) > now.value)
      const result = await webmail.headers(props.account.id, entries.slice(offset, offset + limit.value), signal)
      if (signal.aborted) return
      messages.value = result.filter((item): item is Summary => !!item)
      next.value = entries.length > offset + limit.value
    } else if (location.value === 'shared' && props.account.shared) {
      // Reuse the initial or paginated grant list, but check rights on refresh and return.
      const shared = knownGrants ?? await webmail.shared(props.account.id, signal)
      if (signal.aborted) return
      grants.value = shared
      const entries = shared.slice(offset, offset + limit.value)
      const allowed = new Set(entries.map(entry => entry.locator))
      messages.value = messages.value.filter(item => allowed.has(item.ref))
      reconcileSelection()
      const result = entries.length ? await webmail.headers(props.account.id, entries.map(grant => grant.locator), signal) : []
      if (signal.aborted) return
      messages.value = result.map((row, index) => row ?? missingHeader(entries[index]!.locator))
      next.value = shared.length > offset + limit.value
    } else if (folder.value) {
      const query = searchTerms({ ...filters.value, since: filters.value.since || undefined, before: filters.value.before || undefined })
      if (allFoldersSearch.value) {
        await searchFolders(query, target, signal, force)
      } else {
        const result = await webmail.page(props.account.id, folder.value.name, query, limit.value, cursors[page.value], signal, force, !document.hidden)
        if (signal.aborted) return
        checkpoint = result.checkpoint
        messages.value = result.messages
        cursors[page.value + 1] = result.next_cursor || undefined
        next.value = !!result.next_cursor
        if (result.refresh) queueMicrotask(() => { if (!signal.aborted) void monitor.refresh() })
      }
    }
    if (!signal.aborted) {
      displayed = context
      reconcileSelection()
    }
  } catch (error) {
    if (!signal.aborted) {
      if (keep && !props.account.shared && !accessLost(error)) {
        syncFailed.value = true
        return
      }
      clearPage()
      if (location.value === 'shared') grants.value = undefined
      failed.value = true
    }
  } finally { if (!signal.aborted) busy.value = false }
}
const syncing = ref(false)
const syncFailed = ref(false)
let checkpoint: string | undefined
let retryDelay = 30_000
let syncRequest: AbortController | undefined
function stopSync() {
  syncRequest?.abort()
  syncing.value = false
}

// Keep the reader, scroll and selection mounted while the current page is
// revalidated. A foreground read or mutation always wins over a late poll.
async function syncVisible() {
  if (!folder.value || allFoldersSearch.value || changing.value || busy.value ||
      failed.value || editor.value || lifecycle.signal.aborted) return
  const controller = syncRequest = new AbortController()
  const { signal } = controller
  syncing.value = true
  syncFailed.value = false
  try {
    const query = searchTerms({ ...filters.value, since: filters.value.since || undefined, before: filters.value.before || undefined })
    const result = await webmail.check(props.account.id, folder.value.name, query, limit.value, cursors[page.value], signal, checkpoint)
    if (signal.aborted || editor.value) return
    retryDelay = 30_000
    if ('unchanged' in result) return
    checkpoint = result.checkpoint
    messages.value = result.messages
    reconcileSelection()
    cursors[page.value + 1] = result.next_cursor || undefined
    next.value = !!result.next_cursor
    void updateCounts(true)
  } catch (error) {
    if (signal.aborted) return
    if (accessLost(error)) {
      resetAccess()
    } else {
      syncFailed.value = true
      retryDelay = Math.min(300_000, retryDelay * 2)
    }
  } finally { if (!signal.aborted) syncing.value = false }
}
const monitor = createVisiblePoller(syncVisible, () => retryDelay)
let unsubscribe: (() => void) | undefined
async function openRow(row: { ref: string; draft?: DraftRow }) {
  if (!row.draft) { selected.value = row.ref; return }
  if (row.draft.send_at) { cancelScheduled(row.draft); return }
  const pending = request
  if (!pending || changing.value || editor.value) return
  busy.value = true
  try {
    const value = await webmail.draft(props.account.id, row.ref, pending.signal)
    if (!pending.signal.aborted) editDraft(value)
  } catch { if (!pending.signal.aborted) warn() }
  finally { if (!pending.signal.aborted) busy.value = false }
}
function warn() { $q.notify({ type: 'negative', message: t('webmail.failed') }) }
function onDraft() { if (!lifecycle.signal.aborted && location.value === 'drafts') refresh() }
function discard(draft: DraftRow) {
  showConfirmationDialog({ title: t('webmail.discard'), message: t('webmail.confirmDiscard'),
    ok: { color: 'negative', label: t('common.delete') }, cancel: true }).onOk(async () => {
    if (lifecycle.signal.aborted) return
    try { await webmail.remove(props.account.id, draft); onDraft() } catch { warn() }
  })
}
async function compose(mode: Mode, original?: Message, reference?: string, inline = false) {
  if (!composeAllowed.value || changing.value || busy.value || editor.value) return
  changing.value = true
  const signal = request?.signal ?? lifecycle.signal
  try {
    const source = reference ? await webmail.message(props.account.id, reference, signal) : original
    if (signal.aborted) return
    const draft = await prepareDraft(props.account, mode, source, signal)
    if (settings.value.signature) draft.content.body = '\n\n' + settings.value.signature + draft.content.body
    if (!signal.aborted && (!original || original.ref === selected.value)) editDraft(draft, inline)
  } catch { if (!signal.aborted && (!original || original.ref === selected.value)) warn() }
  finally { changing.value = false }
}
async function saveChange(reference: string, action: Change) {
  stopSync()
  checkpoint = undefined
  const previous = request
  const result = await webmail.change(props.account.id, reference, action)
  // An overlapping page load rechecks this header itself. If the replacement
  // page is already displayed, refresh just its affected row.
  const signal = request?.signal
  if (!previous?.signal.aborted || !signal || signal.aborted || location.value !== 'shared') return result
  const index = messages.value.findIndex(row => row.ref === reference)
  if (index < 0) return
  try {
    const [row] = await webmail.headers(props.account.id, [reference], signal)
    if (!signal.aborted) messages.value[index] = row ?? missingHeader(reference)
  } catch {
    if (signal.aborted) return
    selected.value = null
    messages.value = []
    grants.value = undefined
    failed.value = true
  }
}
async function change(reference: string, action: Change) {
  if (!props.editable || changing.value) return
  const pending = request
  const row = messages.value.find(m => m.ref === reference)
  const original = row && { seen: row.seen, flagged: row.flagged }
  if (row && action.action === 'flags') {
    if (action.seen !== undefined) row.seen = action.seen
    if (action.flagged !== undefined) row.flagged = action.flagged
  }
  changing.value = true
  try {
    const result = await saveChange(reference, action)
    if (pending?.signal.aborted) return
    if (action.action !== 'flags') {
      if (result?.new_ref && sourceFolder.value?.writable) offerUndo(result.new_ref, sourceFolder.value.name)
      await loadPage()
      void updateCounts()
      return
    }
    if (row) {
      if (action.label && result?.labels) row.labels = result.labels
      if (action.seen !== undefined) {
        row.seen = action.seen
        void updateCounts()
      }
      if (action.flagged !== undefined) row.flagged = action.flagged
      if ((filters.value.unread && row.seen && selected.value !== row.ref) || (filters.value.flagged && !row.flagged)) await loadPage()
    }
  } catch {
    if (row && original && !pending?.signal.aborted) Object.assign(row, original)
    if (!lifecycle.signal.aborted) warn()
  }
  finally { changing.value = false }
}
let rangeStart = ''
let counts: AbortController | undefined
const globalPages: { folder: number; cursor?: string }[] = []
async function searchFolders(query: Search, target: number, signal: AbortSignal, force: boolean) {
  if (!target) globalPages.length = 0
  let { folder: index, cursor } = globalPages[target] ?? { folder: 0 }
  const sources = [...folders.value]
  const found: Summary[] = []
  while (index < sources.length && found.length < limit.value) {
    const mailbox = sources[index]!.name
    const result = await webmail.page(props.account.id, mailbox, query, limit.value - found.length, cursor, signal, force)
    if (signal.aborted) return
    found.push(...result.messages.map(row => ({ ...row, mailbox })))
    if (result.next_cursor) {
      if (cursor === result.next_cursor || !result.messages.length) throw new Error('Invalid mail cursor')
      cursor = result.next_cursor
    } else { cursor = undefined; index++ }
  }
  globalPages[target + 1] = { folder: index, cursor }
  messages.value = found
  next.value = index < sources.length
}
async function updateCounts(refresh = false) {
  counts?.abort()
  const controller = counts = new AbortController()
  const total = folders.value.length
  try {
    for (let start = 0; start < total; start += 32) {
      const result = await webmail.counts(props.account.id, start, controller.signal, refresh)
      if (controller.signal.aborted || !Array.isArray(result)) return
      for (const item of result) {
        const match = folders.value.find(f => f.name === item.name)
        if (match) match.unread = item.unread
      }
    }
  } catch {
    if (!controller.signal.aborted) for (const item of folders.value) item.unread = undefined
  }
}
function offerUndo(reference: string, mailbox: string) {
  $q.notify({ type: 'positive', message: t('webmail.moved'), timeout: 7000, actions: [
    { label: t('webmail.undo'), color: 'white', handler: () => { void undoMove() } },
  ] })
  async function undoMove() {
    if (lifecycle.signal.aborted || changing.value) return
    changing.value = true
    try {
      await webmail.change(props.account.id, reference, { action: 'move', mailbox })
      if (!lifecycle.signal.aborted) { await loadPage(); void updateCounts() }
    } catch { if (!lifecycle.signal.aborted) warn() }
    finally { changing.value = false }
  }
}
function cancelScheduled(draft: DraftRow) {
  showConfirmationDialog({ title: t('webmail.cancelSend'), message: t('webmail.cancelPrompt', { name: draft.preview.subject }),
    ok: { color: 'primary', label: t('webmail.cancelSend') }, cancel: true }).onOk(async () => {
    if (lifecycle.signal.aborted) return
    try {
      await webmail.cancel(props.account.id, draft)
      if (!lifecycle.signal.aborted) onDraft()
    } catch { if (!lifecycle.signal.aborted) warn() }
  })
}
function snooze(reference: string | null) {
  if (!reference || !settingsReady.value) { warn(); return }
  snoozing.value = reference
  if (Date.parse(settings.value.snoozed[reference] ?? '') > Date.now()) void setSnooze('')
}
async function setSnooze(until: string) {
  const reference = snoozing.value
  const snoozed = { ...settings.value.snoozed }
  if (until) snoozed[reference] = until
  else { delete snoozed[reference]; snoozing.value = '' }
  if (await saveSettings({ ...settings.value, snoozed })) {
    snoozing.value = ''
    if (selected.value === reference) selected.value = null
    checked.value = checked.value.filter(ref => ref !== reference)
    if (location.value === 'snoozed') refresh()
  }
}
function rowClick(event: Event, row: (typeof rows.value)[number]) {
  if (event instanceof MouseEvent && selectable.value && (event.ctrlKey || event.metaKey || event.shiftKey)) {
    event.preventDefault()
    const ids = rows.value.map(r => r.ref)
    const anchor = ids.indexOf(rangeStart)
    const index = ids.indexOf(row.ref)
    if (event.shiftKey && anchor >= 0) {
      const range = ids.slice(Math.min(anchor,index), Math.max(anchor,index)+1)
      checked.value = [...new Set([...checked.value, ...range])]
    } else {
      checked.value = checked.value.includes(row.ref) ? checked.value.filter(ref => ref !== row.ref) : [...checked.value, row.ref]
      rangeStart = row.ref
    }
    return
  }
  rangeStart = row.ref
  void openRow(row)
}
function dragStart(event: DragEvent, reference: string) {
  if (!selectable.value || !event.dataTransfer || changing.value) { event.preventDefault(); return }
  drag.value = reference
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData('application/x-galaris-mail', 'move')
}
function drop(dest: Folder) {
  const ref = drag.value
  drag.value = ''
  if (!ref || !selectable.value || !messages.value.some(m => m.ref === ref)) return
  const action: Change = { action: 'move', mailbox: dest.name }
  if (checked.value.includes(ref) && checked.value.length > 1) applySelection(action)
  else void change(ref, action)
}
function keyboard(event: KeyboardEvent) {
  if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || editor.value ||
      document.querySelector('.q-dialog, .q-menu') || (event.target instanceof Element &&
      event.target.closest('input,textarea,select,[contenteditable=true]'))) return
  if (event.key === 'Escape' && selected.value) {
    if (expanded.value) expanded.value = false
    else selected.value = null
    return
  }
  if (!settings.value.shortcuts || changing.value) return
  const item = flags.value
  const key = event.key.toLowerCase()
  if (key === '/' && searchInput.value) searchInput.value.focus()
  else if (busy.value || !navigable.value.length) return
  else if (key === 'j' || key === 'k') step(key === 'j' ? 1 : -1)
  else if (!item) return
  else if (key === 'r' && composeAllowed.value) void compose('reply', undefined, item.ref)
  else if (key === 's' && sourceFolder.value?.writable) void change(item.ref, { action: 'flags', flagged: !item.flagged })
  else if (key === 'e' && sourceFolder.value?.writable) {
    const archive = folders.value.find(f => f.role === 'archive' && f.writable && f !== sourceFolder.value)
    if (archive) void change(item.ref, { action: 'move', mailbox: archive.name })
  } else return
  event.preventDefault()
}
let scroll = 0
watch(selected, async (value, previous) => {
  if (editor.value?.inline) editor.value = null
  if (value && !previous) scroll = rowList.value?.$el.scrollTop ?? 0
  if (!value) expanded.value = false
  await nextTick()
  if (value) rowList.value?.$el.querySelector('.q-item--active')?.scrollIntoView({ block: 'nearest' })
  else if (rowList.value) rowList.value.$el.scrollTop = scroll
}, { flush: 'pre' })
watch(() => settings.value.threads, () => { checked.value = [] })
// The server owns delivery. Only wake this view for the next visible deadline.
watch([drafts, () => settings.value.snoozed], ([rows, snoozed], _, onCleanup) => {
  const scheduled = rows.reduce((first, draft) => {
    const time = Date.parse(draft.send_at ?? '')
    return time < first ? time : first
  }, Infinity)
  const wakeups = Object.values(snoozed).map(value => Date.parse(value))
  if (!wakeups.length && !Number.isFinite(scheduled)) return
  now.value = Date.now()
  onCleanup(startVisiblePolling(() => {
    now.value = Date.now()
    if (location.value === 'drafts' && !editor.value && !busy.value && scheduled <= now.value) refresh()
  }, () => {
    // Keep the normal retry cadence when a due draft is still queued.
    let next = scheduled <= now.value ? now.value + 15_000 : scheduled
    for (const time of wakeups) if (time > now.value && time < next) next = time
    return Number.isFinite(next) ? Math.min(next - now.value, 2_147_483_647) : null
  }))
})
onMounted(() => {
  if (props.account.live_updates) {
    unsubscribe = watchMailbox(props.account.id, () => {
      if (!syncing.value && !changing.value) void monitor.refresh()
    })
  }
  monitor.schedule()
  void loadFolders()
  document.addEventListener('keydown', keyboard, { signal: lifecycle.signal })
})
onBeforeUnmount(() => {
  clearTimeout(hover)
  unsubscribe?.()
  monitor.stop()
  stopSync()
  counts?.abort()
  lifecycle.abort()
  folderRequest?.abort()
  request?.abort()
})
</script>

<style scoped>
.move-dialog { width: 420px; max-width: 100%; }
.mail-side, .mail-index { display: flex; flex-direction: column; min-width: 0; min-height: 0; }
.mail-rows, .folders { overflow-y: auto; }
.mail-rows.compact .q-item { min-height: 36px; }
.mail-rows.compact .q-item :deep(.q-item__label) { font-size: 13px; }
.mail-index { container-type: inline-size; }
@container (width < 240px) {
  .mail-index :deep(input::placeholder) { text-overflow: ellipsis; }
  .mail-index :deep(.q-field__prepend) { display: none; }
  .mail-index :deep(.q-chip) { font-size: 12px; }
}
.mail-side > *, .mail-index > * { flex-shrink: 0; }
.mail-side > .folders, .mail-index > .mail-rows { flex-shrink: 1; }
@media (min-width: 1024px) {
  .mail-index, .mail-side, .reader { height: 100%; overflow-y: auto; }
  .mail-side { padding: 12px; }
}
</style>
