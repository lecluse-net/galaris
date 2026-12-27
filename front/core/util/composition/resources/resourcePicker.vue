<template>
  <q-dialog v-model="open" :maximized="$q.screen.lt.md" :allow-focus-outside="previewing" :no-esc-dismiss="previewing" @hide="emit('hide')">
    <q-card class="internal-file-picker galaris-dialog-card column no-wrap">
      <q-toolbar class="galaris-dialog-title">
        <q-toolbar-title>{{ t('documents.internalAttachments.add') }}</q-toolbar-title>
        <q-btn v-close-popup flat round dense icon="close" :aria-label="t('common.close')" />
      </q-toolbar>
      <div class="picker-toolbar">
        <AgentSelect v-model="selectedAgent" class="picker-agent" :options="agentOptions" :load-agents="false" outlined dense :label="t('agent.selectPlaceholder')" :loading="loadingAgents" :disable="busy" />
        <div class="picker-search">
          <q-input v-model="query" class="col" dense outlined clearable debounce="250" :disable="!browser?.canSearch || busy" :label="t('files.searchLocation')">
            <template #prepend><q-icon name="search" /></template>
          </q-input>
          <q-btn flat round dense color="primary" icon="refresh" :aria-label="t('files.refresh')" :disable="!browser?.canRefresh || busy" :loading="browser?.refreshing" @click="browser?.refresh()">
            <q-tooltip>{{ t('files.refresh') }}</q-tooltip>
          </q-btn>
        </div>
      </div>
      <q-input v-model="link" class="q-px-sm q-pb-sm col-auto" outlined dense hide-bottom-space
        :disable="busy || selected.length > 0" :label="t('attachmentLink.pasteFile')"
        :loading="checking" :error="!!linkError" :error-message="linkError" :hint="verified?.name"
        @paste.stop.prevent="paste" @keydown.enter.stop.prevent="verify">
        <template #prepend><q-icon name="content_paste" /></template>
        <template v-if="link && !checking" #append>
          <q-icon v-if="verified" name="check_circle" color="positive" />
          <q-btn v-else flat round dense icon="refresh" :aria-label="t('common.retry')" @click="verify" />
        </template>
      </q-input>
      <q-banner v-if="agentError" role="alert">{{ t('files.agentError') }} <q-btn outline color="primary" :label="t('common.retry')" @click="loadAgents" /></q-banner>
      <q-banner v-if="error" role="alert">{{ error }}</q-banner>
      <AgentFileBrowser v-if="authorizedAgent !== null" ref="browser" :key="authorizedAgent" v-model:selected="selected" v-model:query="query" :agent-id="authorizedAgent" :inert="busy || undefined" selection external-controls @confirm="confirm" @previewing="previewing = $event" />
      <q-card-section v-else class="col">{{ t('files.chooseAgent') }}</q-card-section>
      <footer class="picker-footer galaris-dialog-actions">
      <q-separator />
      <div class="picker-footer-content">
      <div class="picker-selection" :aria-label="t('files.selection')">
        <div class="text-caption text-weight-medium">{{ t('files.selectedCount', { count: selected.length }) }}</div>
        <div class="picker-selected-items">
          <q-chip v-for="entry in selected" :key="entry.uri" removable :disable="busy" @remove="selected = selected.filter(value => value.uri !== entry.uri)"><span class="ellipsis">{{ executionResourceLabel(entry, locale) ?? resourceLabel(entry, t) ?? entry.name }}</span><q-tooltip>{{ entry.uri }}</q-tooltip></q-chip>
        </div>
      </div>
      <q-card-actions align="right" class="galaris-dialog-actions q-pa-none">
        <q-btn v-close-popup outline color="primary" :label="t('common.cancel')" />
        <q-btn v-if="link.trim() && !selected.length" color="primary" :label="t('attachmentLink.attach')"
          :disable="busy || checking || !verified" @click="confirmLink" />
        <q-btn v-else color="primary" :label="t('files.selectFiles')" :disable="!validSelection || authorizedAgent === null" :loading="busy" @click="confirm" />
      </q-card-actions>
      </div>
      </footer>
    </q-card>
  </q-dialog>
</template>
<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { onSessionReadInvalidation } from '@/core/util/facade'
import { AgentSelect, useAgentChoices } from '@/app/agent'
import { AgentFileBrowser } from '@/app/file_share'
import { resourceLabel, executionResourceLabel, type FileEntry } from '@/app/file_share/interface'
import { attachmentUri, resolveAttachment, type AttachmentEntry } from './attachmentUri'
const open = defineModel<boolean>({ default: false })
const { agentId = null, busy = false, error = '', single = false } = defineProps<{
  agentId?: number | null; busy?: boolean; error?: string; single?: boolean
}>()
const emit = defineEmits<{ select: [entries: AttachmentEntry[], agentId: number | null]; hide: []; files: [files: File[]] }>()
const { t, locale } = useI18n()
const access = usePrivilegeStore()
const selectedAgent = ref<number | null>(agentId), selected = ref<FileEntry[]>([])
const choices = useAgentChoices(undefined, () => open.value)
// Unmount the directory and its previews while the agent's access is rechecked.
const authorizedAgent = computed(() => choices.agents.some(agent => agent.id === selectedAgent.value) ? selectedAgent.value : null)
const loadingAgents = ref(false), agentError = ref(false)
const previewing = ref(false)
const query = ref<string | null>('')
const validSelection = computed(() => single ? selected.value.length === 1 && !selected.value[0]!.is_collection : selected.value.length > 0)
const browser = useTemplateRef<InstanceType<typeof AgentFileBrowser>>('browser')
let request: AbortController | undefined
const agentOptions = computed(() => choices.agents.map(agent => ({ value: agent.id, label: agent.label, hasAvatar: agent.has_avatar })))
async function loadAgents(): Promise<void> {
  request?.abort(); const controller = new AbortController(); request = controller
  loadingAgents.value = true; agentError.value = false
  try {
    await choices.fetchAgents(controller.signal)
    if (controller.signal.aborted) return
    const result = choices.agents
    selectedAgent.value = result.some(agent => agent.id === agentId) ? agentId : result[0]?.id ?? null
  } catch { if (!controller.signal.aborted) agentError.value = true }
  finally { if (!controller.signal.aborted) loadingAgents.value = false }
}
function confirm(): void { if (!busy && authorizedAgent.value !== null && validSelection.value) emit('select', selected.value, authorizedAgent.value) }
const link = ref(''), linkError = ref(''), checking = ref(false)
const verified = shallowRef<AttachmentEntry | null>(null)
let lookup: AbortController | undefined
let timer: ReturnType<typeof setTimeout> | undefined
function resetLink() {
  clearTimeout(timer)
  lookup?.abort()
  verified.value = null
  linkError.value = ''
  checking.value = false
}
function paste(event: ClipboardEvent) {
  const data = event.clipboardData
  if (!data || busy || selected.value.length) return
  if (data.files.length) {
    emit('files', Array.from(data.files))
    return
  }
  link.value = data.getData('text/plain').trim()
  void verify()
}
async function verify() {
  resetLink()
  if (!open.value || busy || !link.value.trim()) return
  const uri = attachmentUri(link.value)
  if (!uri) { linkError.value = t('attachmentLink.invalid'); return }
  const controller = new AbortController()
  lookup = controller
  checking.value = true
  try {
    const owner = authorizedAgent.value
    const entry = await resolveAttachment(uri, owner, controller.signal, access.hasAnyPrivilege([privileges.PROJECT_ACCESS, privileges.PROJECT_EDIT]))
    if (!controller.signal.aborted) verified.value = entry
  } catch {
    // Missing and private references have the same visible result.
  } finally {
    if (!controller.signal.aborted) {
      checking.value = false
      if (!verified.value) linkError.value = t('attachmentLink.unavailable')
    }
  }
}
function confirmLink() {
  const entry = verified.value
  if (!entry || busy || checking.value || selected.value.length) return
  emit('select', [entry], authorizedAgent.value)
}
watch([link, authorizedAgent], () => {
  resetLink()
  if (open.value && link.value.trim()) timer = setTimeout(() => { void verify() }, 250)
}, { flush: 'sync' })
onBeforeUnmount(resetLink)
watch(authorizedAgent, () => { selected.value = []; previewing.value = false; query.value = '' })
watch(open, (value, _, cleanup) => {
  function clearSelection() { link.value = ''; resetLink(); selected.value = [] }
  clearSelection()
  if (value) {
    cleanup(onSessionReadInvalidation('privileges', clearSelection))
    void loadAgents()
  } else { request?.abort(); previewing.value = false }
}, { immediate: true })
onBeforeUnmount(() => request?.abort())
</script>
<style scoped>
.internal-file-picker { width: 1000px; max-width: 96vw; height: 740px; max-height: 92dvh; }
.picker-toolbar { display: grid; grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); align-items: center; gap: 8px; padding: 8px; flex-shrink: 0; }
.picker-agent, .picker-search { min-width: 0; }
.picker-search { display: flex; align-items: center; gap: 4px; }
.picker-toolbar :deep(.q-field__control), .picker-toolbar :deep(.q-field__marginal) { height: 44px; min-height: 44px; }
.picker-footer { flex-shrink: 0; }
.picker-footer-content { display: flex; align-items: center; gap: 8px; padding: 6px 8px; }
.picker-selection { display: flex; align-items: center; gap: 8px; flex: 1; min-width: 0; min-height: 28px; }
.picker-selection > .text-caption { flex-shrink: 0; }
.picker-selected-items { display: flex; flex: 1; min-width: 0; flex-wrap: wrap; max-height: 100px; overflow: auto; gap: 4px; }
.picker-selected-items :deep(.q-chip) { margin: 0; max-width: 100%; }
.picker-footer-content > .q-card__actions { flex-shrink: 0; }
@media (max-width: 1023px) { .picker-footer-content { flex-wrap: wrap; } .picker-selection { flex-basis: 100%; } .picker-footer-content > .q-card__actions { width: 100%; } }
@media (max-width: 1023px) { .internal-file-picker { width: 100%; max-width: 100%; height: 100%; max-height: 100%; } }
</style>
