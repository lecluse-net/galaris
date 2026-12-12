<template>
  <section class="document-conversation" :class="{ 'document-conversation--dark': $q.dark.isActive }" :aria-label="t('chat.documentPanel.title')">
    <q-toolbar :class="inDialog ? 'galaris-dialog-title' : 'document-conversation-header'">
      <q-icon name="forum" :color="inDialog ? undefined : 'primary'" />
      <q-toolbar-title class="text-subtitle1">{{ t('chat.documentPanel.title') }}</q-toolbar-title>
      <StatusBadge v-if="deepRoom?.enabled" role="status" tone="active" :label="t('chat.deep.mode')" />
      <q-btn v-if="canCreate" flat round dense icon="add" :aria-label="t('chat.newRoom')" :disable="openingCreate" @click="openCreate">
        <q-tooltip>{{ t('chat.newRoom') }}</q-tooltip>
      </q-btn>
      <q-btn v-close-popup="inDialog" flat round dense icon="close" :aria-label="t('chat.documentPanel.hide')" @click="emit('close')" />
    </q-toolbar>
    <q-banner v-if="error" dense role="alert">
      {{ error }}
      <q-btn color="primary" outline :label="t('common.retry')" @click="retry" />
    </q-banner>
    <q-linear-progress v-if="initializing || restoring" indeterminate />
    <template v-if="store.enabled">
      <slot name="context" />
      <div class="document-conversation-filter q-pa-sm">
        <q-select :model-value="store.selectedRoom" :options="roomOptions" option-label="label" option-value="id"
          outlined dense use-input input-debounce="250" :label="t('chat.documentPanel.choose')"
          :loading="searching || restoring" @filter="filterRooms" @update:model-value="selectRoom">
          <template #prepend>
            <InternalAgentAvatar v-if="store.selectedRoom" :agent-id="store.selectedRoom.agent_id" :name="store.selectedRoom.agent_name" size="28px" />
          </template>
          <template #before-options>
            <ListPagination class="document-conversation-pagination" :page="roomsPage" :page-size="roomsPageSize"
              :total="roomsTotal" :loading="searching" :label="t('chat.home.conversationPages')" :page-size-label="t('chat.home.perPage')"
              @update:page="changePage" @update:page-size="changePageSize" />
          </template>
          <template #option="scope">
            <q-item v-bind="scope.itemProps">
              <q-item-section avatar><InternalAgentAvatar :agent-id="scope.opt.agent_id" :name="scope.opt.agent_name" size="32px" /></q-item-section>
              <q-item-section>
                <q-item-label>{{ scope.opt.label }}</q-item-label>
                <q-item-label caption>{{ scope.opt.agent_name }}</q-item-label>
              </q-item-section>
            </q-item>
          </template>
          <template #no-option><q-item><q-item-section>{{ t('chat.documentPanel.empty') }}</q-item-section></q-item></template>
        </q-select>
      </div>
      <template v-if="store.selectedRoom">
        <q-separator />
        <q-scroll-area ref="scrollArea" class="document-conversation-messages" @scroll="onScroll">
          <MessageTimeline :room-id="store.selectedRoom.id" :messages="store.messages" :activity="store.activity"
            :live-round="store.liveRound" :pending-transcriptions="store.pendingVoiceTranscriptions"
            :deep-submissions="deepRoom?.submissions" :deep-events="deepEvents"
            @deep-stop="stopDeep" @deep-inspect="deep.openActivity"
            :agent-id="store.selectedRoom.agent_id" :agent-name="store.selectedRoom.agent_name"
            :loading="store.loadingSelectedRoom" :allow-reply="canSend" :can-read-documents="canReadDocuments"
            :can-edit-documents="false" @reply="replyingTo = $event" @controlled="refresh"
            @open-document="emit('open-document', $event.id)" @block-rendered="followBottom" @layout-changed="followBottom"
            @message-visible="markVisibleRead" />
        </q-scroll-area>
        <q-separator />
        <Composer v-if="canSend" :room-id="store.selectedRoom.id" :agent-id="store.selectedRoom.agent_id" :sending="store.sending" :commands="store.commands"
          :deep-mode="deepRoom?.enabled"
          :reply-to="replyingTo" :before-send="prepare" :max-attachment-bytes="store.status?.max_attachment_bytes ?? 0"
          @cancel-reply="replyingTo = null" @send="send" @error="reportError" />
        <div v-else class="q-pa-sm text-caption">{{ t('chat.readOnly') }}</div>
      </template>
      <div v-else class="q-pa-md text-caption">{{ t('chat.documentPanel.start') }}</div>
    </template>
    <div v-else-if="!initializing && !error" class="q-pa-md">{{ t('chat.disabled') }}</div>
    <RoomCreateDialog v-model="createOpen" :agents="recipients" :saving="creating" @create="createRoom" />
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { isAxiosError } from 'axios'
import { useQuasar, type QScrollArea } from 'quasar'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { sessionGeneration } from '@/core/api'
import { websocket } from '@/core/websocket'
import { ListPagination, StatusBadge, type DocumentFocus, type ProcessEditorContext } from '@/core/util'
import { useChatState } from '../stores/chat'
import { chatService } from '../services/chatService'
import { useConversationVisibility } from '../useConversationVisibility'
import { useDeepConversation } from '../useDeepConversation'
import MessageTimeline from './MessageTimeline.vue'
import Composer from './Composer.vue'
import RoomCreateDialog from './RoomCreateDialog.vue'
import InternalAgentAvatar from './InternalAgentAvatar.vue'
import type { ChatEditorContext, MessengerAgent, MessengerMessage, MessengerRoom, ReasoningEffort } from '../types'

const { projectTaskId, documentId = null, beforeSend, captureDocumentFocus, captureProcessContext, visible = true, inDialog = false } = defineProps<{
  projectTaskId?: number
  documentId?: string | null
  beforeSend?: () => Promise<boolean>
  captureDocumentFocus?: () => DocumentFocus | null
  captureProcessContext?: () => ProcessEditorContext
  visible?: boolean
  inDialog?: boolean
}>()
const emit = defineEmits<{ close: []; 'open-document': [id: string] }>()
const { t, locale } = useI18n()
const $q = useQuasar()
const privilegeStore = usePrivilegeStore()
const store = reactive(useChatState(() => documentId))
const deep = useDeepConversation(() => {
  const room = store.selectedRoom
  return visible && room?.source === null && room.kind === 'direct' && store.viewerAgentId === null ? room.id : null
})
const { room: deepRoom, events: deepEvents } = deep
const { markVisibleMessageRead: markVisibleRead } = useConversationVisibility({
  roomId: () => store.selectedRoom?.id ?? null,
  visible: () => visible,
  canRead: () => !store.loadingSelectedRoom && store.viewerAgentId === null,
  markRead: id => store.markSelectedRoomRead(id),
  setDisplayedRoom: id => store.setDisplayedRoom(id),
})
const scrollArea = useTemplateRef<QScrollArea>('scrollArea')
const initializing = ref(false), searching = ref(false), error = ref('')
const initialized = ref(false), restoring = ref(false)
const openingCreate = ref(false), creating = ref(false), createOpen = ref(false)
const recipients = ref<MessengerAgent[]>([])
const replyingTo = ref<MessengerMessage | null>(null)
const canCreate = computed(() => privilegeStore.hasPrivilege(privileges.CHAT_MANAGE) && store.status?.chat_enabled === true)
const canSend = computed(() => privilegeStore.hasPrivilege(privileges.CHAT_SEND) && store.selectedRoom?.writable === true && store.viewerAgentId === null)
const canReadDocuments = computed(() => [privileges.DOCUMENT_ACCESS, privileges.DOCUMENT_EDIT, privileges.DOCUMENT_ADMIN].some(privilege => privilegeStore.hasPrivilege(privilege)))
const rooms = ref<MessengerRoom[]>([])
const roomsPage = ref(1), roomsPageSize = ref(50), roomsTotal = ref(0)
const roomOptions = computed(() => rooms.value.filter(room => room.conversation_type !== 'audio'))
let roomSearch = ''
let disposed = false, searchGeneration = 0, recipientsGeneration = 0
let contextGeneration = 0, contextDocumentId: string | null = documentId, restored = false
let preferenceWrites: Promise<void> = Promise.resolve()
let following = true, preparedDocumentId: string | null = null
let preparedDocumentFocus: DocumentFocus | null = null
let preparedProcessContext: ProcessEditorContext | null = null
let retryAction: () => Promise<unknown> = initialize

function reportError(): void { if (!disposed) error.value = t('chat.error') }
async function run(action: () => Promise<unknown>): Promise<void> {
  error.value = ''
  retryAction = action
  try { await action() } catch { reportError() }
}
function retry(): void { void run(retryAction) }
async function initialize(): Promise<void> {
  const generation = searchGeneration
  initializing.value = true
  try {
    await store.setViewerAgent(null)
    if (!disposed) {
      await store.initialize()
      if (!disposed && generation === searchGeneration) {
        rooms.value = store.rooms
        roomsTotal.value = store.roomsTotal
        roomsPage.value = 1
        roomsPageSize.value = 50
        roomSearch = ''
      }
      if (!disposed) initialized.value = true
    }
    if (disposed) store.releaseSelectedRoom()
  } finally { initializing.value = false }
}
async function selectRoom(room: MessengerRoom): Promise<void> {
  const generation = ++contextGeneration, id = documentId
  restored = true
  restoring.value = false
  following = true
  await Promise.all([
    run(async () => {
      try { await store.selectRoom(room) }
      catch (failure) { if (!disposed && generation === contextGeneration) throw failure }
    }),
    id ? rememberRoom(id, room.id, generation) : Promise.resolve(),
  ])
  followBottom()
}
async function rememberRoom(id: string, roomId: string, generation: number): Promise<void> {
  const session = sessionGeneration()
  const write = () => session === sessionGeneration() ? rememberRoom(id, roomId, generation) : Promise.resolve()
  preferenceWrites = preferenceWrites.catch(() => undefined).then(() => {
    if (session === sessionGeneration()) return chatService.setDocumentConversation(id, roomId)
  })
  try { await preferenceWrites }
  catch {
    if (!disposed && generation === contextGeneration && session === sessionGeneration()) { retryAction = write; reportError() }
  }
}
async function restoreRoom(id: string | null, generation: number): Promise<void> {
  const session = sessionGeneration()
  const current = () => !disposed && generation === contextGeneration && documentId === id && visible && session === sessionGeneration()
  restoring.value = true
  try {
    // A quick return to a document must read after its previous selection was saved.
    await preferenceWrites.catch(() => undefined)
    if (!current()) return
    if (id) {
      const roomId = await chatService.documentConversation(id)
      if (!current()) return
      if (roomId) {
        let room: MessengerRoom
        try { room = await chatService.room(roomId, null, id) }
        catch (failure) {
          if (isAxiosError(failure) && [403, 404].includes(failure.response?.status ?? 0)) {
            if (current()) restored = true
            return
          }
          throw failure
        }
        if (!current()) return
        await store.selectRoom(room)
        followBottom()
      }
    }
    if (current()) restored = true
  } catch (failure) {
    if (current()) throw failure
  } finally { if (current()) restoring.value = false }
}
function filterRooms(value: string, update: (callback: () => void) => void): void {
  const generation = searchGeneration + 1
  void loadRooms(value, 1).then(() => { if (!disposed && generation === searchGeneration) update(() => undefined) })
}
async function loadRooms(search = roomSearch, page = roomsPage.value, pageSize = roomsPageSize.value): Promise<void> {
  const generation = ++searchGeneration
  searching.value = true
  error.value = ''
  retryAction = () => loadRooms(search, page, pageSize)
  try {
    const result = await chatService.rooms(page, pageSize, search, null, false, false, null, documentId)
    if (disposed || generation !== searchGeneration) return
    rooms.value = result.items
    roomsTotal.value = result.total
    roomsPage.value = page
    roomsPageSize.value = pageSize
    roomSearch = search
  } catch (failure) {
    if (!disposed && generation === searchGeneration) {
      if (isAxiosError(failure) && [403, 404].includes(failure.response?.status ?? 0)) {
        rooms.value = []
        roomsTotal.value = 0
        store.disconnect()
        store.purge()
      }
      reportError()
    }
  } finally {
    if (!disposed && generation === searchGeneration) searching.value = false
  }
}
function changePage(page: number): void { void loadRooms(roomSearch, page) }
function changePageSize(size: number): void { void loadRooms(roomSearch, 1, size) }
function refresh(): void { void run(() => store.refreshSelected()) }
async function stopDeep(submissionId: string): Promise<void> {
  const roomId = store.selectedRoom?.id
  if (!roomId) return
  await run(async () => {
    await chatService.stopDeep(roomId, submissionId)
    if (store.selectedRoom?.id === roomId) deep.scheduleRefresh()
  })
}
async function openCreate(): Promise<void> {
  if (!canCreate.value || openingCreate.value) return
  const id = documentId, generation = contextGeneration, session = sessionGeneration()
  const request = ++recipientsGeneration
  openingCreate.value = true
  await run(async () => {
    const result = await chatService.recipients('', id)
    if (!disposed && canCreate.value && request === recipientsGeneration && id === documentId && generation === contextGeneration && visible && session === sessionGeneration()) { recipients.value = result.agents; createOpen.value = true }
  })
  openingCreate.value = false
}
async function createRoom(agentId: number, label: string, topicId: string | null, showLastMessage: boolean): Promise<void> {
  if (creating.value || !canCreate.value) return
  creating.value = true
  error.value = ''
  retryAction = initialize
  const generation = ++contextGeneration, id = documentId
  const session = sessionGeneration()
  restored = true
  restoring.value = false
  try {
    const room = await chatService.createRoom(agentId, label, topicId, showLastMessage, id)
    if (disposed || generation !== contextGeneration || documentId !== id || session !== sessionGeneration()) return
    createOpen.value = false
    await Promise.all([
      store.selectRoom(room),
      loadRooms('', 1),
      id ? rememberRoom(id, room.id, generation) : Promise.resolve(),
    ])
  } catch { if (!disposed && generation === contextGeneration && session === sessionGeneration()) reportError() }
  finally { creating.value = false }
}
async function prepare(): Promise<boolean> {
  const room = store.selectedRoom?.id, id = documentId
  preparedDocumentId = null
  preparedDocumentFocus = null
  preparedProcessContext = captureProcessContext?.() ?? null
  if (beforeSend && !await beforeSend()) return false
  if (disposed || room !== store.selectedRoom?.id || id !== documentId) return false
  if (room && id) {
    try { await chatService.room(room, null, id) }
    catch (failure) {
      if (!disposed && room === store.selectedRoom?.id && id === documentId) {
        if (isAxiosError(failure) && [403, 404].includes(failure.response?.status ?? 0)) {
          void store.selectRoom(null)
          void loadRooms()
        }
        reportError()
      }
      return false
    }
    if (disposed || room !== store.selectedRoom?.id || id !== documentId) return false
  }
  preparedDocumentId = id
  preparedDocumentFocus = id ? captureDocumentFocus?.() ?? null : null
  return true
}
async function send(text: string, files: File[] | undefined, effort: ReasoningEffort | undefined, workRequested: boolean, acknowledge: (accepted: boolean) => void, resourceUris: string[], draft: { revision: number; clientMessageId: string } | undefined, expectedDeep: boolean): Promise<void> {
  let accepted = false
  const roomId = store.selectedRoom?.id
  error.value = ''
  try {
    if (disposed) return
    const id = documentId === preparedDocumentId ? preparedDocumentId : null
    const editor: ChatEditorContext | null = id ? { document_editor: true }
      : preparedProcessContext ? { process_editor_context: preparedProcessContext }
      : projectTaskId ? { project_task_id: projectTaskId } : null
    accepted = await store.send(text, files, replyingTo.value?.id ?? null, null, effort ?? null, workRequested,
      id, locale.value, id ? preparedDocumentFocus : null, null, resourceUris, draft, editor, 'composer', expectedDeep)
    if (accepted && store.selectedRoom?.id === roomId) {
      replyingTo.value = null
      following = true
      followBottom()
      deep.scheduleRefresh()
    }
  } catch (failure) {
    if (deep.applyModeConflict(roomId, failure)) {
      if (!disposed && visible && store.selectedRoom?.id === roomId) $q.notify({ type: 'warning', message: t('chat.deep.modeChanged') })
    } else if (projectTaskId && isAxiosError(failure) && failure.response?.status === 403) {
      if (!disposed) error.value = t('project.detail.chatDenied')
    } else reportError()
  }
  finally { acknowledge(accepted) }
}
function followBottom(): void {
  if (!following || !visible) return
  void nextTick(() => { if (!disposed && following) scrollArea.value?.setScrollPosition('vertical', scrollArea.value.getScroll().verticalSize, 0) })
}
async function onScroll(info: ReturnType<QScrollArea['getScroll']>): Promise<void> {
  following = info.verticalSize - info.verticalContainerSize - info.verticalPosition < 48
  if (info.verticalPosition > 100 || !store.hasOlderMessages || store.loadingOlderMessages) return
  const room = store.selectedRoom?.id, size = info.verticalSize, position = info.verticalPosition
  await run(() => store.loadOlderMessages())
  await nextTick()
  if (!disposed && store.selectedRoom?.id === room) scrollArea.value?.setScrollPosition('vertical', position + scrollArea.value.getScroll().verticalSize - size, 0)
}
function showDocument(event: { data?: { room_id?: string; document_id?: string } }): void {
  if (visible && canReadDocuments.value && !store.selectedRoom?.source && event.data?.room_id === store.selectedRoom?.id && event.data?.document_id) emit('open-document', event.data.document_id)
}
function documentAccessChanged(event: { data?: { id?: string } }): void {
  if (event.data?.id && event.data.id !== documentId) return
  const request = ++recipientsGeneration, id = documentId
  if (createOpen.value) {
    const current = () => !disposed && request === recipientsGeneration && id === documentId
    void run(async () => {
      try {
        const result = await chatService.recipients('', id)
        if (!current()) return
        if (recipients.value.some(previous => !result.agents.some(agent => agent.agent_id === previous.agent_id))) createOpen.value = false
        recipients.value = result.agents
      } catch (failure) {
        if (current()) { createOpen.value = false; recipients.value = []; throw failure }
      }
    })
  } else recipients.value = []
  if (visible && initialized.value) {
    void loadRooms()
    if (store.selectedRoom) void run(() => store.refreshSelected())
  }
}
watch(() => store.selectedRoom?.id, () => { replyingTo.value = null; following = true })
watch(() => [documentId, visible, initialized.value] as const, ([id, shown, ready]) => {
  const generation = ++contextGeneration
  recipientsGeneration++
  if (id !== contextDocumentId) {
    contextDocumentId = id
    restored = false
    createOpen.value = false
    recipients.value = []
    searchGeneration++
    rooms.value = []
    roomsTotal.value = 0
    store.purge()
    void store.selectRoom(null)
    if (shown && ready) void loadRooms('', 1)
  }
  restoring.value = false
  if (shown && ready && !restored) void run(() => restoreRoom(id, generation))
  else if (shown && ready) documentAccessChanged({})
}, { flush: 'sync' })
watch(() => store.enabled, enabled => {
  if (!enabled) {
    searchGeneration++
    rooms.value = []
    roomsTotal.value = 0
    searching.value = false
  }
})
watch(() => [store.messages.length, store.liveRound, visible], followBottom)
onMounted(() => {
  websocket.onEvent('chat', 'document_show', showDocument)
  for (const event of ['update', 'delete', 'invalidate']) websocket.onEvent('document', event, documentAccessChanged)
  void run(initialize)
})
onBeforeUnmount(() => {
  disposed = true; searchGeneration++; recipientsGeneration++
  websocket.offEvent('chat', 'document_show', showDocument)
  for (const event of ['update', 'delete', 'invalidate']) websocket.offEvent('document', event, documentAccessChanged)
  store.releaseSelectedRoom()
})
</script>

<style scoped src="../conversationBackground.css"></style>

<style scoped>
.document-conversation {
  --chat-surface: white;
  --chat-surface-raised: var(--solaire-gray-light); --chat-surface-soft: var(--solaire-gray-light);
  --chat-surface-sent: var(--solaire-blue-light); --chat-surface-selected: var(--solaire-blue-light);
  --chat-text: currentColor; --chat-text-secondary: currentColor;
  --chat-border: color-mix(in srgb, currentColor 20%, transparent); --chat-border-strong: var(--chat-border); --chat-received-border: var(--chat-border);
  --chat-thinking-bg: var(--solaire-yellow-light); --chat-thinking-text: currentColor;
  display: flex; flex-direction: column; height: 100%; min-width: 0; min-height: 0; overflow: hidden;
  background: var(--chat-page-bg);
}
.document-conversation--dark {
  --chat-surface: var(--solaire-gray-dark);
  --chat-surface-raised: var(--solaire-gray-dark); --chat-surface-soft: var(--solaire-gray-dark);
  --chat-surface-sent: var(--solaire-blue-dark); --chat-surface-selected: var(--solaire-blue-dark);
  --chat-thinking-bg: var(--solaire-yellow-dark);
}
.document-conversation-header, .document-conversation-filter { background: var(--chat-surface); }
.document-conversation-messages { flex: 1; min-height: 150px; }
.document-conversation :deep(.composer-shell) { max-height: 45%; overflow: auto; }
.document-conversation-pagination { position: sticky; top: 0; z-index: 1; margin-top: 0; padding: 8px; background: white; }
:global(body.body--dark) .document-conversation-pagination { background: var(--solaire-gray-dark); }
</style>
