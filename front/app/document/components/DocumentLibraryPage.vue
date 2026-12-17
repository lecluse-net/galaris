<template>
  <q-page class="documents-page q-py-md q-pl-md" :class="{ 'viewport-page--desktop': !$q.screen.lt.md }" :inert="documentFullscreen">
    <PageHeader help-key="documents" :help-text="$t('contextHelpPages.documents')" :icon="navigationIcon('description')" :title="t('nav.documents')" :description="t('nav.documents_desc')">
      <template #actions>
        <div class="row items-center q-gutter-xs">
          <q-btn v-if="!$q.screen.lt.md" flat round :icon="libraryOpen ? fullDocumentIcon : libraryDocumentIcon" :aria-label="t('documents.toggleLibrary')" :aria-expanded="libraryOpen" @click="libraryOpen = !libraryOpen"><q-tooltip>{{ t('documents.toggleLibrary') }}</q-tooltip></q-btn>
          <q-btn v-if="canAccessChat && selectedDocumentId && !$q.screen.lt.md" flat round icon="forum" :aria-label="t('documents.conversation')" :aria-expanded="chatOpen" :color="chatOpen ? 'primary' : undefined" @click="chatOpen = !chatOpen"><q-tooltip>{{ t('documents.conversation') }}</q-tooltip></q-btn>
          <DocumentNavigationButtons :can-go-back="canGoBack" :can-go-forward="canGoForward" @back="navigateHistory(-1)" @forward="navigateHistory(1)" />
        </div>
      </template>
    </PageHeader>

    <q-banner v-if="importingFileName" dense role="status" class="q-mb-sm">
      <template #avatar><q-spinner color="primary" /></template>
      {{ t('documents.importingFile', { name: importingFileName }) }}
      <template #action><q-btn outline color="primary" :label="t('documents.imports.title')" @click="importDialogOpen = true" /></template>
    </q-banner>
    <q-card flat bordered class="documents-workspace">
      <q-splitter v-model="splitterModel" :limits="splitterLimits" class="documents-splitter" :class="{ 'documents-splitter--list': listingOpen, 'documents-splitter--collapsed': !libraryOpen }">
        <template #before>
          <DocumentLibraryNavigation ref="navigation" :selected-document-id="selectedDocumentId" :creation-tag-id="createMenuOpen ? createDocumentTag?.id : null" :creation-document-id="createMenuOpen ? createDocumentParent?.item.id : null" :importing-files="Boolean(importingFileName)" @files-dropped="importDroppedFiles" @action="documentRowAction" @browse="openListing" @loaded="onLibraryLoaded" @select="selectEntry" @create="openCreateDocument" />
        </template>
        <template #separator>
          <LibrarySplitterHandle v-model="splitterModel" :limits="splitterLimits" :label="t('documents.library.resize')" />
        </template>
        <template #after>
          <q-splitter v-model="conversationSplitterModel" :limits="conversationSplitterLimits" :disable="!chatOpen || $q.screen.lt.md"
            class="documents-conversation-splitter" :class="{ 'documents-conversation-splitter--closed': !chatOpen || $q.screen.lt.md }">
            <template #before>
              <div class="documents-main-pane" :class="{ 'documents-main-pane--map-and-list': listBesideMap }">
              <DocumentBulkList v-if="listingOpen" :folder="listingFolder" @dragstart="(event, entries) => navigation?.startDocumentSelectionDrag(event, entries)" @dragend="navigation?.clearDrag()" @action="documentRowAction" @create="(entry, type) => openCreateDocument(undefined, entry, false, type)" @close="listingOpen = false" @select="selectEntry" @deleted="onDocumentDeleted" @changed="ids => navigation?.refreshDocuments(ids)" />
              <div v-if="!listingOpen && !selectedDocumentId" class="documents-placeholder text-grey-7">
                <q-icon name="article" size="48px" />
                <div>{{ t('documents.selectDocument') }}</div>
              </div>
              <DocumentEditor
                v-if="!$q.screen.lt.md && selectedDocumentId && (!listingOpen || listBesideMap)"
                :key="`${selectedAgentId}:${selectedDocumentId}`"
                ref="documentEditor"
                :document-id="selectedDocumentId" :agent-id="selectedAgentId"
                :initial-document="selectedInitialDocument"
                @loaded="loadedDocumentId = $event.id"
                @updated="onDocumentUpdated" @unavailable="onDocumentUnavailable" @deleted="onDocumentDeleted"
              />
              </div>
            </template>
            <template #separator>
              <LibrarySplitterHandle v-model="conversationSplitterModel" :limits="conversationSplitterLimits" :step="2"
                :label="t('documents.resizeConversation')" :disabled="!chatOpen || $q.screen.lt.md" />
            </template>
            <template #after>
              <aside v-if="chatStarted && canAccessChat" class="documents-chat-pane">
                <Teleport :to="mobileChatHost ?? 'body'" :disabled="!$q.screen.lt.md || !mobileChatHost">
                  <AgentConversationPanel :object-uri="displayedDocumentId && 'document://' + displayedDocumentId" :before-send="prepareChatMessage" :context-text="captureChatDocumentFocus" :visible="chatOpen"
                    @close="chatOpen = false" @open-document="openChatDocument" />
                </Teleport>
              </aside>
            </template>
          </q-splitter>
        </template>
      </q-splitter>
    </q-card>

    <q-dialog
      v-model="mobileDocumentOpen"
      allow-focus-outside
      no-route-dismiss
      :no-esc-dismiss="documentFullscreen"
      maximized
      @before-hide="flushMobileDocumentEditor"
      @hide="clearMobileDocument"
    >
      <q-card class="documents-mobile-dialog galaris-dialog-card">
        <q-card-section v-show="!documentFullscreen" class="galaris-dialog-title row items-center no-wrap">
          <DocumentNavigationButtons class="q-mr-sm" :can-go-back="canGoBack" :can-go-forward="canGoForward" @back="navigateHistory(-1)" @forward="navigateHistory(1)" />
          <div ref="mobileHeading" class="documents-mobile-heading">
            <div class="documents-mobile-heading-fallback row items-center no-wrap">
              <DocumentIcon v-if="mobileDocumentId" :document-id="mobileDocumentId" :document-format="mobileInitialDocument?.document_format" :title="mobileDocumentTitle" size="32px" class="q-mr-sm" />
              <div class="text-h6 ellipsis">{{ mobileDocumentTitle }}</div>
            </div>
          </div>
          <q-btn v-close-popup flat round dense icon="close" :aria-label="t('common.close')" />
        </q-card-section>
        <div class="documents-mobile-editor galaris-dialog-body">
          <DocumentEditor
            v-if="$q.screen.lt.md && mobileDocumentId !== null"
            :key="`${mobileDocumentAgentId}:${mobileDocumentId}`"
            ref="mobileDocumentEditor"
            :document-id="mobileDocumentId"
            :agent-id="mobileDocumentAgentId"
            :initial-document="mobileInitialDocument"
            :heading-target="mobileHeading"
            @loaded="loadedMobileDocumentId = $event.id"
            content-min-height="min(42vh, 420px)"
            @updated="onDocumentUpdated"
            @unavailable="onMobileDocumentUnavailable"
            @deleted="onDocumentDeleted"
          />
        </div>
      </q-card>
    </q-dialog>

    <q-dialog v-if="$q.screen.lt.md && canAccessChat" v-model="chatOpen" maximized>
      <q-card class="documents-mobile-chat galaris-dialog-card">
        <DialogHeader :title="t('documents.conversation')" :close-label="t('common.close')" />
        <div ref="mobileChatHost" class="documents-mobile-chat-host" />
      </q-card>
    </q-dialog>

    <q-menu ref="typeMenu" v-model="createMenuOpen" :target="createMenuTarget" no-parent-event no-route-dismiss anchor="bottom left" self="top left">
      <q-list dense role="menu" :aria-label="t('documents.documentFormat')">
        <q-item v-for="type in documentFormats" :key="type.code" v-close-popup clickable role="menuitem" @click="chooseDocumentFormat(type.code)">
          <q-item-section avatar><q-icon :name="type.icon" /></q-item-section>
          <q-item-section>{{ formatDisplayLabel(type, t, locale) }}</q-item-section>
        </q-item>
        <q-separator />
        <q-item v-close-popup clickable role="menuitem" @click="openDocumentImport">
          <q-item-section avatar><q-icon name="file_open" /></q-item-section>
          <q-item-section>{{ t('documents.importFrom') }}</q-item-section>
        </q-item>
      </q-list>
    </q-menu>
    <DocumentImportDialog v-if="importMounted" v-model="importDialogOpen" :files="importFiles" :agent-id="selectedAgentId" :tag="createDocumentTag"
      :parent="createDocumentParent" :at-root="createDocumentAtRoot" :complete="completeImportedDocument" @progress="importingFileName = $event" @files-consumed="importFiles = []" @structure-changed="navigation?.reload()" />
    <q-dialog v-model="createDocumentOpen">
      <q-card class="documents-create-dialog galaris-dialog-card">
        <q-card-section class="galaris-dialog-title row items-center no-wrap">
          <q-icon name="note_add" size="24px" class="q-mr-sm" />
          <q-icon :name="documentFormats.find(type => type.code === createDocumentFormat)?.icon" size="24px" class="q-mr-sm" />
          <div class="text-h6">{{ createDocumentParent ? t('documents.library.newSubdocument', { name: createDocumentParent.item.title }) : createDocumentTag ? t('documents.library.newDocument', { name: createDocumentTag.name }) : t('documents.createDocument') }}</div>
          <q-space />
          <q-btn v-close-popup flat round dense icon="close" :aria-label="t('common.close')" />
        </q-card-section>
        <q-card-section class="q-gutter-md galaris-dialog-body">
          <OwnerSelect v-model="createDocumentOwner" :options="createOwnerChoices" :loading="createOwnerOptionsLoading" @open="refreshCreateOwners">
          </OwnerSelect>
          <q-input
            v-model="createDocumentTitle"
            outlined autofocus
            :label="t('documents.title')"
            :rules="[value => Boolean(value.trim()) || t('documents.required')]"
            @keyup.enter="createDocument"
          />
        </q-card-section>
        <q-separator />
        <q-card-actions class="galaris-dialog-actions" align="right">
          <q-btn outline color="primary" v-close-popup  no-caps :label="t('document.cancel')" />
          <q-btn
            color="primary" unelevated no-caps icon="add"
            :loading="creatingDocument"
            :disable="!createDocumentTitle.trim() || !selectedCreateDocumentOwner"
            :label="t('documents.create')"
            @click="createDocument"
          />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </q-page>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { navigationIcon } from '@/core/navigation'
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { useQuasar, type QMenu } from 'quasar'
import { documentFormats, formatDisplayLabel, type DocumentCreationMode, type DocumentFormatCode } from '../documentFormats'
import { useAgentChoices } from '@/app/agent'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { AgentConversationPanel, conversationPanel } from '@/core/util'
import { OwnerSelect } from '@/app/share'
import { documentIdFromRouteQuery, documentNavigationKey, documentResourceHref, DocumentNavigationButtons, documentWorkspaceViewKey, PageHeader, useDocumentHistory } from '@/core/util'
import { websocket } from '@/core/websocket'
import { DatasetDocumentRedirect, documentService } from '../services/documentService'
import { useDocumentFormatStore } from '../stores/documentFormatStore'
import type { DocumentRowAction } from '@/app/document/libraryShortcuts'
import type {
  DocumentTag,
  DocumentLibraryEntry,
  DocumentOwnerKind,
  DocumentOwnerOptions,
  DocumentDetail,
  DocumentRecord,
  DocumentNodeKind,
} from '../types'
import DocumentEditor from '@/app/document/components/DocumentEditor.vue'
import DocumentIcon from '@/app/document/components/DocumentIcon.vue'
import DocumentLibraryNavigation from '@/app/document/components/DocumentLibraryNavigation.vue'
import { LibrarySplitterHandle } from '@/core/util'
import { defineAsyncView } from '@/core/util/facade'
const DocumentBulkList = defineAsyncView(() => import('./DocumentBulkList.vue'))
const DocumentImportDialog = defineAsyncView(() => import('./DocumentImportDialog.vue'))

interface MemoryRealtimeEvent { data: { id: string; node_kind: DocumentNodeKind } }

const { t, locale } = useI18n()
const fullDocumentIcon = 'M6.5 5h11a2.5 2.5 0 0 1 2.5 2.5v9a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 16.5v-9A2.5 2.5 0 0 1 6.5 5z@@fill:none;stroke:currentColor;stroke-width:2;stroke-linejoin:round'
const libraryDocumentIcon = 'M6.5 5h11a2.5 2.5 0 0 1 2.5 2.5v9a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 16.5v-9A2.5 2.5 0 0 1 6.5 5zM10 5v14M4 12h6@@fill:none;stroke:currentColor;stroke-width:2;stroke-linejoin:round'
const $q = useQuasar()
const route = useRoute()
const router = useRouter()
const documentFullscreen = ref(route.query.fullscreen === '1' && Boolean(documentIdFromRouteQuery(route.query.document_id)))
const agentStore = useAgentChoices()
const privilegeStore = usePrivilegeStore()
const canCreateDocument = computed(() => privilegeStore.hasAnyPrivilege([privileges.DOCUMENT_EDIT, privileges.DOCUMENT_ADMIN]))
const canAccessChat = computed(() => Boolean(conversationPanel) && privilegeStore.hasPrivilege(privileges.CHAT_ACCESS))
const chatOpen = ref(false), chatStarted = ref(false), libraryOpen = ref(true)
const loadedDocumentId = ref<string | null>(null), loadedMobileDocumentId = ref<string | null>(null)
watch(chatOpen, open => { if (open) chatStarted.value = true }, { flush: 'sync' })
watch(canAccessChat, allowed => { if (!allowed) { chatOpen.value = false; chatStarted.value = false } })
const documentEditor = useTemplateRef<InstanceType<typeof DocumentEditor>>('documentEditor')
const mobileChatHost = useTemplateRef<HTMLElement>('mobileChatHost')
const mobileDocumentEditor = useTemplateRef<InstanceType<typeof DocumentEditor>>('mobileDocumentEditor')
const mobileHeading = useTemplateRef<HTMLElement>('mobileHeading')
const navigation = useTemplateRef<InstanceType<typeof DocumentLibraryNavigation>>('navigation')
const entries = ref<DocumentLibraryEntry[]>([])
const splitterModel = ref(30)
const splitterLimits: [number, number] = [15, 55]
const conversationSplitterModel = ref(60)
const conversationSplitterLimits: [number, number] = [30, 80]
const listingOpen = ref(false)
const listingFolder = ref<DocumentTag | null>(null)
const listBesideMap = computed(() => listingOpen.value && !$q.screen.lt.md && documentEditor.value?.canEditMindMap)
const selectedNodeKey = ref<string | null>(null)
const selectedAgentId = ref<number | null>(null)
const selectedInitialDocument = ref<DocumentDetail | null>(null)
const mobileDocumentOpen = ref(false)
const mobileDocumentId = ref<string | null>(null)
const mobileDocumentAgentId = ref<number | null>(null)
const mobileInitialDocument = ref<DocumentDetail | null>(null)
const history = useDocumentHistory({
  active: () => !disposed,
  href: documentResourceHref,
  navigate: async (id, position) => {
    await openRouteDocument(id, position)
    return ($q.screen.lt.md ? mobileDocumentId.value : selectedDocumentId.value) === id
  },
})
const navigatingHistory = ref(false)
const canGoBack = computed(() => !navigatingHistory.value && history.canGoBack.value)
const canGoForward = computed(() => !navigatingHistory.value && history.canGoForward.value)
const typeMenu = useTemplateRef<QMenu>('typeMenu')
const createMenuOpen = ref(false)
const createMenuTarget = shallowRef<HTMLElement | false>(false)
const createDocumentFormat = ref<DocumentFormatCode>('text')
const importDialogOpen = ref(false)
const importMounted = ref(false)
watch(importDialogOpen, open => { if (open) importMounted.value = true })
const importFiles = shallowRef<File[]>([])
const lastImportedDocument = shallowRef<{ document: DocumentRecord; actor: number | null } | null>(null)
const createDocumentOpen = ref(false)
const creatingDocument = ref(false)
const importingFileName = ref('')
const createDocumentOwner = ref('')
const createDocumentActorAgentId = ref<number | null>(null)
const createDocumentTitle = ref('')
const createDocumentTag = ref<DocumentTag | null>(null)
const createDocumentParent = ref<DocumentLibraryEntry | null>(null)
const createDocumentAtRoot = ref(false)
const createOwnerOptions = ref<DocumentOwnerOptions>({ agents: [], users: [] })
const createOwnerOptionsLoading = ref(false)
let pageMounted = false
let leavingPage = false
let disposed = false
let selectionGeneration = 0
const removeNavigationObserver = router.afterEach((_to, _from, failure) => {
  // A later guard may cancel leaving; the still-mounted library must stay usable.
  if (failure && !disposed) leavingPage = false
})

const selectedDocumentId = computed(() => {
  const parts = selectedNodeKey.value?.split(':') ?? []
  return parts[0] === 'document' && parts.length >= 3 ? parts.slice(2).join(':') : null
})
const displayedDocumentId = computed(() => {
  if ($q.screen.lt.md) return mobileDocumentOpen.value && loadedMobileDocumentId.value === mobileDocumentId.value ? loadedMobileDocumentId.value : null
  return !listingOpen.value && loadedDocumentId.value === selectedDocumentId.value ? loadedDocumentId.value : null
})
watch(displayedDocumentId, () => { chatOpen.value = false }, { flush: 'sync' })
watch(() => [selectedDocumentId.value, selectedAgentId.value], () => { loadedDocumentId.value = null }, { flush: 'sync' })
watch(() => [mobileDocumentId.value, mobileDocumentAgentId.value], () => { loadedMobileDocumentId.value = null }, { flush: 'sync' })
async function prepareChatMessage(): Promise<boolean> {
  const generation = selectionGeneration, id = displayedDocumentId.value
  const editor = $q.screen.lt.md ? mobileDocumentEditor.value : documentEditor.value
  if (editor && !await editor.flush()) {
    $q.notify({ type: 'negative', message: t('documents.autosaveError') })
    return false
  }
  return !disposed && generation === selectionGeneration && displayedDocumentId.value === id
}
function captureChatDocumentFocus(): string | undefined {
  if (!displayedDocumentId.value) return
  const editor = $q.screen.lt.md ? mobileDocumentEditor.value : documentEditor.value
  const focus = editor?.captureFocus()
  return focus ? JSON.stringify(focus) : undefined
}
async function openChatDocument(id: string): Promise<void> {
  await openRouteDocument(id)
  if ($q.screen.lt.md && mobileDocumentId.value === id) chatOpen.value = false
}
const mobileDocumentTitle = computed(() => (
  entries.value.find(entry => entry.item.id === mobileDocumentId.value)?.item.title
  ?? t('nav.documents')
))
const createOwnerChoices = computed(() => [...createOwnerOptions.value.users, ...createOwnerOptions.value.agents])
const selectedCreateDocumentOwner = computed(() => createOwnerChoices.value.find(option => createOwnerValue(option.kind, option.id) === createDocumentOwner.value) ?? null)
function createOwnerValue(kind: DocumentOwnerKind, id: number): string { return `${kind}:${id}` }
function preferredAgent(entry: DocumentLibraryEntry): number | null {
  if (entry.user_access?.can_write) return null
  if (entry.item.owner_agent_id !== null && entry.agent_ids.includes(entry.item.owner_agent_id)) return entry.item.owner_agent_id
  return entry.writable_agent_ids[0] ?? entry.agent_ids[0] ?? null
}
function recordNavigation(id: string, position?: number): void {
  history.record(id, position)
}
async function navigateHistory(direction: -1 | 1): Promise<void> {
  if (navigatingHistory.value) return
  const target = history.target(direction)
  if (!target) return
  navigatingHistory.value = true
  try {
    await history.go(direction)
  } finally {
    navigatingHistory.value = false
  }
}
async function selectDocument(id: string, agentId: number | null, initialDocument: DocumentDetail | null = null, historyIndex?: number): Promise<void> {
  const selection = ++selectionGeneration
  if (id !== selectedDocumentId.value && documentEditor.value) {
    const saved = await documentEditor.value.flush()
    if (!saved) {
      $q.notify({ type: 'negative', message: t('documents.autosaveError') })
      return
    }
  }
  if (disposed || leavingPage || selection !== selectionGeneration) return
  listingOpen.value = false
  selectedInitialDocument.value = initialDocument
  selectedAgentId.value = agentId
  selectedNodeKey.value = `document:${agentId ?? 'user'}:${id}`
  recordNavigation(id, historyIndex)
}
async function openMobileDocument(id: string, agentId: number | null, initialDocument: DocumentDetail | null = null, historyIndex?: number): Promise<void> {
  const selection = ++selectionGeneration
  if (id !== mobileDocumentId.value && mobileDocumentEditor.value) {
    const saved = await mobileDocumentEditor.value.flush()
    if (!saved) {
      $q.notify({ type: 'negative', message: t('documents.autosaveError') })
      return
    }
  }
  if (disposed || leavingPage || selection !== selectionGeneration) return
  mobileInitialDocument.value = initialDocument
  mobileDocumentId.value = id
  mobileDocumentAgentId.value = agentId
  mobileDocumentOpen.value = true
  recordNavigation(id, historyIndex)
}
function onLibraryLoaded(loaded: DocumentLibraryEntry[]): void {
  entries.value = loaded
  if (!importDialogOpen.value && !importingFileName.value && !listingOpen.value && !selectedDocumentId.value && !documentIdFromRouteQuery(route.query.document_id) && !$q.screen.lt.md && loaded[0]) void selectEntry(loaded[0])
}
async function openListing(folder: DocumentTag | null): Promise<void> {
  const selection = ++selectionGeneration
  if (documentEditor.value && !await documentEditor.value.flush()) {
    $q.notify({ type: 'negative', message: t('documents.autosaveError') })
    return
  }
  if (disposed || leavingPage || selection !== selectionGeneration) return
  listingFolder.value = folder
  listingOpen.value = true
}
async function selectEntry(entry: DocumentLibraryEntry): Promise<void> {
  const actor = preferredAgent(entry)
  if ($q.screen.lt.md) await openMobileDocument(entry.item.id, actor)
  else await selectDocument(entry.item.id, actor)
}
async function documentRowAction(entry: DocumentLibraryEntry, action: DocumentRowAction): Promise<void> {
  await selectEntry(entry)
  await nextTick()
  const editor = $q.screen.lt.md ? mobileDocumentEditor.value : documentEditor.value
  editor?.requestRowAction(action, entry.item.id)
}
function openCreateDocument(tag?: DocumentTag, parent?: DocumentLibraryEntry, atRoot = false, type?: DocumentCreationMode, event?: Event): void {
  if (!canCreateDocument.value) return
  if (importingFileName.value) { importDialogOpen.value = true; return }
  createDocumentTag.value = tag ?? null
  createDocumentParent.value = parent ?? null
  createDocumentAtRoot.value = atRoot
  if (type === 'import') { openDocumentImport(); return }
  if (type) { void chooseDocumentFormat(type); return }
  const target = event?.currentTarget ?? window.document.activeElement
  if (!(target instanceof HTMLElement)) return
  createMenuTarget.value = target
  void nextTick(() => typeMenu.value?.show())
}
async function chooseDocumentFormat(type: DocumentFormatCode): Promise<void> {
  createDocumentFormat.value = type
  await prepareCreateDocument(createDocumentTag.value ?? undefined, createDocumentParent.value ?? undefined, createDocumentAtRoot.value)
}
function openDocumentImport(): void {
  importDialogOpen.value = true
}
async function prepareCreateDocument(tag?: DocumentTag, parent?: DocumentLibraryEntry, atRoot = false, title = ''): Promise<void> {
  createDocumentTag.value = tag ?? null
  createDocumentParent.value = parent ?? null
  createDocumentAtRoot.value = atRoot
  createDocumentActorAgentId.value = selectedAgentId.value ?? agentStore.sortedAgents[0]?.id ?? null
  createDocumentTitle.value = title
  createDocumentOwner.value = ''
  createOwnerOptions.value = { agents: [], users: [] }
  createDocumentOpen.value = true
  createOwnerOptionsLoading.value = true
  try {
    createOwnerOptions.value = await documentService.listDocumentOwnerOptions()
    createDocumentActorAgentId.value ??= createOwnerOptions.value.agents[0]?.id ?? null
    const currentUser = createOwnerOptions.value.users.find(option => option.is_current_user)
    if (currentUser) createDocumentOwner.value = createOwnerValue('user', currentUser.id)
  } catch {
    $q.notify({ type: 'negative', message: t('documents.ownerLoadError') })
  } finally {
    createOwnerOptionsLoading.value = false
  }
}
async function refreshCreateOwners(): Promise<void> {
  try {
    const owners = await documentService.listDocumentOwnerOptions()
    if (!disposed && createDocumentOpen.value) createOwnerOptions.value = owners
  } catch { if (!disposed) $q.notify({ type: 'negative', message: t('documents.ownerLoadError') }) }
}
function importDroppedFiles(files: File[], tag?: DocumentTag, parent?: DocumentLibraryEntry, atRoot = false): void {
  if (!canCreateDocument.value || importingFileName.value || creatingDocument.value || createDocumentOpen.value || !files.length) return
  createDocumentTag.value = tag ?? null
  createDocumentParent.value = parent ?? null
  createDocumentAtRoot.value = atRoot
  importFiles.value = [...importFiles.value, ...files]
  importDialogOpen.value = true
}
async function completeImportedDocument(document: DocumentRecord, actor: number | null, tag: DocumentTag | null, parent: DocumentLibraryEntry | null, atRoot: boolean): Promise<void> {
  await finishDocumentCreation(document, actor, tag, parent, atRoot, () => !disposed && !leavingPage, false)
  if (!disposed && !leavingPage) lastImportedDocument.value = { document, actor }
}
watch(importDialogOpen, visible => {
  const imported = lastImportedDocument.value
  if (visible || importingFileName.value || !imported || disposed || leavingPage) return
  lastImportedDocument.value = null
  if ($q.screen.lt.md) void openMobileDocument(imported.document.id, imported.actor)
  else void selectDocument(imported.document.id, imported.actor)
})
async function finishDocumentCreation(document: DocumentRecord, actor: number | null, tag?: DocumentTag | null, parent?: DocumentLibraryEntry | null, atRoot = false, active = () => !disposed, openCreated = true): Promise<void> {
  let classified = false
  if (tag || parent || atRoot) {
    try {
      if (parent) await documentService.moveDocumentUnderDocument(document.id, parent.item.id)
      else if (tag) await documentService.moveDocumentToTag(document.id, tag.id)
      else await documentService.moveDocumentToTag(document.id, null, true)
      classified = true
    } catch {
      if (active()) $q.notify({ type: 'warning', message: parent
        ? t('documents.createdUnnested', { name: parent.item.title })
        : t('documents.createdUnclassified', { name: tag?.name ?? t('documents.library.root') }) })
    }
  }
  if (!active()) return
  navigation.value?.refreshDocuments([document.id], classified ? tag?.id : undefined, classified ? parent?.item.id : undefined)
  if (openCreated) {
    if ($q.screen.lt.md) await openMobileDocument(document.id, actor)
    else await selectDocument(document.id, actor)
  }
  if ((!tag && !parent && !atRoot) || classified) $q.notify({ type: 'positive', message: t('documents.created') })
}
async function createDocument(): Promise<void> {
  const owner = selectedCreateDocumentOwner.value
  const actorAgentId = owner?.kind === 'agent' ? owner.id : createDocumentActorAgentId.value
  const title = createDocumentTitle.value.trim()
  const tag = createDocumentTag.value
  const parent = createDocumentParent.value
  const atRoot = createDocumentAtRoot.value
  if (!owner || !title || creatingDocument.value) return
  creatingDocument.value = true
  try {
    const document = await documentService.createDocument({
      document_format: createDocumentFormat.value,
      owner_kind: owner.kind,
      owner_id: owner.id,
      actor_agent_id: actorAgentId,
      title,
      folder: '',
    })
    createDocumentOpen.value = false
    await finishDocumentCreation(document, owner.kind === 'user' ? null : actorAgentId, tag, parent, atRoot)
  } catch {
    $q.notify({ type: 'negative', message: t('documents.createError') })
  } finally {
    creatingDocument.value = false
  }
}
function onDocumentUpdated(document: DocumentDetail): void {
  entries.value = entries.value.map(entry => entry.item.id === document.id ? { ...entry, item: document } : entry)
  navigation.value?.updateDocument(document)
}
function onDocumentDeleted(id: string): void {
  // Deleted visits no longer provide a destination, without shifting an in-flight cursor.
  history.forget(id)
  ++selectionGeneration
  if (selectedDocumentId.value === id) {
    selectedNodeKey.value = null
    if (!$q.screen.lt.md) documentFullscreen.value = false
  }
  if (mobileDocumentId.value === id) mobileDocumentOpen.value = false
  navigation.value?.removeDocument(id)
}
function onDocumentUnavailable(id: string): void {
  if (loadedDocumentId.value === id) loadedDocumentId.value = null
  if (loadedMobileDocumentId.value === id) loadedMobileDocumentId.value = null
  // A deletion already removed this row; avoid a second full-library refresh.
  if (entries.value.some(entry => entry.item.id === id)) navigation.value?.refreshDocuments([id])
}
function onMobileDocumentUnavailable(id: string): void {
  mobileDocumentOpen.value = false
  onDocumentUnavailable(id)
}
async function openRouteDocument(id: string, historyIndex?: number): Promise<void> {
  const selection = ++selectionGeneration
  const entry = entries.value.find(value => value.item.id === id)
  const agentId = entry ? preferredAgent(entry) : null
  if (agentId !== null || entry?.user_access?.can_read) {
    if ($q.screen.lt.md) await openMobileDocument(id, agentId, null, historyIndex)
    else await selectDocument(id, agentId, null, historyIndex)
    return
  }
  try {
    const detail = await documentService.getManagedDocument(id)
    if (disposed || leavingPage || selection !== selectionGeneration) return
    if ($q.screen.lt.md) await openMobileDocument(id, detail.agent_id, detail.item, historyIndex)
    else await selectDocument(id, detail.agent_id, detail.item, historyIndex)
  } catch (error) {
    if (disposed || leavingPage || selection !== selectionGeneration) return
    if (error instanceof DatasetDocumentRedirect) await router.replace(error.href)
    else $q.notify({ type: 'negative', message: t('documents.loadError') })
  }
}

provide(documentNavigationKey, id => openRouteDocument(id))
provide(documentWorkspaceViewKey, {
  fullscreen: documentFullscreen,
  canGoBack: () => canGoBack.value,
  canGoForward: () => canGoForward.value,
  navigateHistory,
})

function flushMobileDocumentEditor(): void {
  void mobileDocumentEditor.value?.flush()
}
function clearMobileDocument(): void {
  if (mobileDocumentOpen.value) return
  documentFullscreen.value = false
  mobileDocumentId.value = null
  mobileDocumentAgentId.value = null
}

function realtimeRefresh(response: MemoryRealtimeEvent): void {
  if (response.data.node_kind !== 'document') return
  navigation.value?.refreshDocuments([response.data.id])
}
function realtimeDelete(response: MemoryRealtimeEvent): void {
  if (response.data.node_kind === 'document') onDocumentDeleted(response.data.id)
}

watch(() => $q.screen.lt.md, mobile => {
  if (!mobile) mobileDocumentOpen.value = false
})
watch(createDocumentOwner, value => {
  const owner = createOwnerChoices.value.find(option => createOwnerValue(option.kind, option.id) === value)
  if (owner?.kind === 'agent') createDocumentActorAgentId.value = owner.id
})
watch(() => [route.query.document_id, route.query.fullscreen], async ([value, mode]) => {
  const id = documentIdFromRouteQuery(value)
  const currentId = $q.screen.lt.md ? mobileDocumentId.value : selectedDocumentId.value
  if (!pageMounted || !id) return
  if (id !== currentId) await openRouteDocument(id)
  if (mode === '1' && id === ($q.screen.lt.md ? mobileDocumentId.value : selectedDocumentId.value)) documentFullscreen.value = true
})
onBeforeRouteLeave(async () => {
  // An automatic selection must not replace the navigation while its lazy chunk loads.
  leavingPage = true
  try {
    const editor = $q.screen.lt.md ? mobileDocumentEditor.value : documentEditor.value
    const saved = editor ? await editor.flush() : true
    if (!saved) leavingPage = false
    return saved
  } catch (error) {
    leavingPage = false
    throw error
  }
})
onMounted(async () => {
  void useDocumentFormatStore().loadFormats().catch(() => { /* The catalogue dialog exposes retry without blocking document recovery. */ })
  void agentStore.fetchAgents().catch(() => { /* Optional agent labels must not block the library. */ })
  if (disposed) return
  const routeId = documentIdFromRouteQuery(route.query.document_id)
  if (routeId) await openRouteDocument(routeId)
  if (disposed) return
  if (!($q.screen.lt.md ? mobileDocumentId.value : selectedDocumentId.value)) documentFullscreen.value = false
  pageMounted = true
  websocket.createWebsocket()
  websocket.onEvent('document', 'create', realtimeRefresh)
  websocket.onEvent('document', 'update', realtimeRefresh)
  websocket.onEvent('document', 'delete', realtimeDelete)
})
onBeforeUnmount(() => {
  disposed = true
  pageMounted = false
  removeNavigationObserver()
  websocket.offEvent('document', 'create', realtimeRefresh)
  websocket.offEvent('document', 'update', realtimeRefresh)
  websocket.offEvent('document', 'delete', realtimeDelete)
})
</script>

<style scoped>
.documents-workspace, .documents-splitter { min-height: min(760px, calc(100vh - 260px)); }
.documents-workspace {
  position: relative;
  display: flex;
  border-top-right-radius: 0;
  border-bottom-left-radius: 0;
}
.documents-splitter { flex: 1; min-width: 0; }
.documents-conversation-splitter { height: 100%; min-width: 0; min-height: 0; }
.documents-conversation-splitter :deep(> .q-splitter__panel) { min-height: 0; }
.documents-conversation-splitter :deep(> .q-splitter__before) { overflow: auto; }
.documents-conversation-splitter :deep(> .q-splitter__after) { display: flex; flex-direction: column; align-self: stretch; height: auto; overflow: hidden; }
.documents-conversation-splitter--closed :deep(> .q-splitter__before) { width: 100% !important; }
.documents-conversation-splitter--closed :deep(> .q-splitter__after), .documents-conversation-splitter--closed :deep(> .q-splitter__separator) { display: none; }
.documents-chat-pane { display: flex; flex-direction: column; flex: 1; min-width: 0; min-height: 0; }
.documents-chat-pane :deep(> .document-conversation) { flex: 1; height: auto; }
.documents-mobile-chat { display: flex; flex-direction: column; }
.documents-mobile-chat-host { flex: 1; min-height: 0; }
.documents-splitter--collapsed :deep(> .q-splitter__before), .documents-splitter--collapsed :deep(> .q-splitter__separator) { display: none; }
.documents-splitter--collapsed :deep(> .q-splitter__after) { width: 100% !important; }
.documents-splitter :deep(> .q-splitter__before) { overflow: auto; }
.documents-main-pane { display: contents; }
.documents-main-pane--map-and-list {
  display: grid;
  grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
  height: 100%;
  min-height: 0;
}
.documents-main-pane--map-and-list :deep(> .bulk-list) {
  overflow: auto;
  border-inline-end: 1px solid var(--rich-editor-border);
}
.documents-placeholder { min-height: min(680px, calc(100vh - 320px)); display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 12px; text-align: center; }
.document-tree-row { min-width: 0; min-height: 28px; border-radius: 6px; padding: 1px 4px; transition: background-color 120ms ease, box-shadow 120ms ease; }
.document-tree-row[draggable='true'] { cursor: grab; }
.document-tree-row--drop { background: color-mix(in srgb, var(--q-primary) 16%, transparent); box-shadow: inset 0 0 0 1px var(--q-primary); }
.document-tree-row--moving { opacity: .55; }
.document-recent-badge { width: 8px; min-width: 8px; height: 8px; padding: 0; }
.documents-create-dialog { width: min(560px, calc(100vw - 32px)); }
.documents-mobile-dialog { display: flex; min-width: 0; flex-direction: column; }
.documents-mobile-editor { min-height: 0; flex: 1 1 auto; overflow: hidden; }
.documents-mobile-heading { flex: 1; min-width: 0; }
.documents-mobile-heading:has(> :deep(.document-editor-heading)) > .documents-mobile-heading-fallback { display: none; }
@media (min-width: 1024px) {
  .documents-page {
    display: flex;
    flex-direction: column;
    overflow: hidden;
    padding-bottom: 0;
  }

  .documents-page > :not(.documents-workspace) {
    flex-shrink: 0;
  }

  .documents-workspace {
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }

  .documents-splitter {
    height: 100%;
    min-height: 0;
  }

  .documents-splitter :deep(> .q-splitter__before),
  .documents-splitter :deep(> .q-splitter__after) {
    min-height: 0;
    overflow: auto;
  }
  .documents-splitter :deep(> .q-splitter__after) { overflow: hidden; }

  .documents-placeholder {
    height: 100%;
    min-height: 0;
  }
}
@media (max-width: 1023.98px) {
  .documents-splitter { height: calc(100dvh - 170px); min-height: 420px; }
  .documents-splitter :deep(> .q-splitter__before) { width: 100% !important; }
  .documents-splitter :deep(> .q-splitter__separator),
  .documents-splitter :deep(> .q-splitter__after) { display: none; }
  .documents-splitter--list :deep(> .q-splitter__before) { display: none; }
  .documents-splitter--list :deep(> .q-splitter__after) { display: block; width: 100% !important; overflow: auto; }
}
</style>
