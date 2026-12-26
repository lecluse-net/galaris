<template>
  <div ref="container" class="resource-preview-container">
    <q-list v-if="showTasks && projectReferences.length" bordered separator class="rounded-borders">
      <q-item v-for="item in projectReferences" :key="item.uri" clickable
        @click="detailTarget = { kind: item.kind, id: String(item.id), title: '' }">
        <q-item-section side>#{{ item.id }}</q-item-section>
        <q-item-section><ProjectResourceCard  :task-id="item.id" :project="item.project" /></q-item-section>
      </q-item>
    </q-list>
    <div
      v-if="loading || previews.length"
      :class="previews.length ? 'resource-preview-list resource-preview-grid' : 'resource-preview-loading'"
      :aria-live="previews.length ? undefined : 'polite'"
    >
      <q-skeleton v-if="!previews.length" type="rect" height="88px" animation="fade" />
      <ResourcePreviewBlock
        v-for="preview in previews"
        :key="preview.uri"
        placement="below-page"
        :title="preview.title || (preview.deleted ? t('chat.resourcePreview.kinds.document') : '')"
        :disabled="preview.deleted || resourceKind(preview) === 'audio' || (isDirectory(preview) && !canOpenDirectory(preview))"
        :description="preview.kind === 'document' ? '' : preview.description"
        :subtitle="preview.deleted ? t('chat.resourcePreview.documentDeleted') : [kindLabel(preview), preview.subtitle].filter(Boolean).join(' · ')"
        :uri="preview.uri"
        :image="imageUrls[preview.uri]"
        :icon="documentFolderId(preview.uri) || isDirectory(preview) ? 'folder' : kindIcon(preview.kind)"
        :href="preview.open_mode === 'external' ? preview.external_url ?? undefined : undefined"
        :open-label="preview.open_mode === 'external'
          ? t('chat.resourcePreview.openExternal')
          : t(canOpenDirectory(preview) ? 'code.openDirectory' : downloadOnly(preview) ? 'chat.resourcePreview.download' : 'chat.resourcePreview.open', { title: preview.title })"
        @open="handlePreviewClick($event, preview)"
      >
        <template v-if="documentFolderId(preview.uri)" #preview>
          <LibraryIcon :icon="typeof preview.metadata.icon === 'string' ? preview.metadata.icon : null" size="80px" />
        </template>
        <template v-else-if="preview.deleted" #preview>
          <q-icon name="delete_outline" size="32px" style="color: var(--solaire-gray-accent)" />
        </template>
        <template v-else-if="documentId(preview) && canReadDocuments" #preview>
          <WorkingDocumentThumbnail
            :document-id="documentId(preview)!"
            :revision="typeof preview.metadata.revision === 'number' ? preview.metadata.revision : null"
            :updated-at="typeof preview.metadata.updated_at === 'string' ? preview.metadata.updated_at : null"
            :agent-id="documentAgentId"
            fill
          />
        </template>
        <template v-else-if="resourceKind(preview) === 'model3d'" #preview>
          <Model3dThumbnail :source="modelSource(preview)" />
        </template>
        <template v-if="documentId(preview) && !preview.deleted" #title-icon>
          <DocumentIcon :document-id="documentId(preview)!" :title="preview.title" />
        </template>
        <template v-if="!preview.deleted && resourceKind(preview) === 'audio'" #player>
          <AudioResourcePlayer :source="audioSource(preview)" :data-audio-uri="preview.uri" />
        </template>
        <template v-if="!preview.deleted" #actions>
          <q-btn v-if="preview.kind === 'code'" flat round dense icon="code" :aria-label="t('code.title')"
            @click="emit('openRepository', preview.uri.replace('galaris://code/', ''))" />
          <q-btn
            v-if="canCoedit(preview)"
            flat
            round
            dense
            size="sm"
            icon="vertical_split"
            class="resource-preview-action"
            :aria-label="t('chat.resourcePreview.coedit')"
            @click="openCoediting(preview)"
          >
            <q-tooltip>{{ t('chat.resourcePreview.coedit') }}</q-tooltip>
          </q-btn>
          <q-btn
            v-if="canOpenStandalone(preview)"
            flat
            round
            dense
            size="sm"
            icon="open_in_new"
            class="resource-preview-action"
            :href="preview.external_url ?? undefined"
            target="_blank"
            rel="noopener noreferrer"
            :loading="openingResourceUri === preview.uri"
            :aria-label="t('chat.resourcePreview.openNewTab')"
            @click="openStandalone($event, preview)"
          >
            <q-tooltip>{{ t('chat.resourcePreview.openNewTab') }}</q-tooltip>
          </q-btn>
          <q-btn
            v-if="preview.download_available"
            flat
            round
            dense
            size="sm"
            icon="download"
            class="resource-preview-action"
            :loading="downloadingUri === preview.uri"
            :aria-label="t('chat.resourcePreview.download')"
            @click="downloadPreview(preview)"
          >
            <q-tooltip>{{ t('chat.resourcePreview.download') }}</q-tooltip>
          </q-btn>
          <q-btn
            v-if="preview.open_mode !== 'external' && resourceKind(preview) !== 'audio' && !downloadOnly(preview) && (!isDirectory(preview) || canOpenDirectory(preview))"
            flat
            round
            dense
            size="sm"
            :icon="canOpenDirectory(preview) ? 'code' : preview.kind === 'document' ? 'edit_note' : 'open_in_full'"
            class="resource-preview-action"
            :aria-label="t(canOpenDirectory(preview) ? 'code.openDirectory' : 'chat.resourcePreview.open', { title: preview.title })"
            @click="openPreview(preview)"
          >
            <q-tooltip>{{ t(canOpenDirectory(preview) ? 'code.openDirectory' : 'chat.resourcePreview.open', { title: preview.title }) }}</q-tooltip>
          </q-btn>
        </template>
      </ResourcePreviewBlock>
    </div>
  </div>
  <FullscreenPreview
    v-model="dialogOpen"
    :immersive="immersivePreview"
    :interactive="inlineResourceKind === 'html' || inlineResourceKind === 'model3d' || inlineResourceKind === 'markdown' || inlineResourceKind === 'text'"
    :spatial="inlineResourceKind === 'model3d'"
    :viewer-label="t('chat.resourcePreview.viewerLabel')"
  >
    <template #actions>
          <q-btn
            v-if="selected?.download_available"
            flat
            round
            dense
            icon="download"
            color="white"
            :loading="downloadingResource"
            :aria-label="t('chat.resourcePreview.download')"
            @click="downloadSelected"
          >
            <q-tooltip>{{ t('chat.resourcePreview.download') }}</q-tooltip>
          </q-btn>
    </template>
    <template v-if="selected" #default="{ fit }">
        <Model3dViewer v-if="inlineResourceKind === 'model3d'" :source="modelSource(selected)" />
        <div
          v-else-if="selected.kind === 'youtube' && selected.embed_url"
          class="resource-preview-video-frame"
          :class="{ 'resource-preview-content--fit': fit }"
        >
          <iframe
            :src="selected.embed_url"
            :title="selected.title"
            allow="accelerometer; autoplay; encrypted-media; gyroscope; picture-in-picture"
            allowfullscreen
            sandbox="allow-scripts allow-same-origin allow-presentation"
          />
        </div>
        <img
          v-else-if="isInlineImagePreview(selected) && imageUrls[selected.uri]"
          :src="imageUrls[selected.uri]"
          :alt="selected.title"
          class="resource-preview-dialog-image"
          :class="{ 'resource-preview-content--fit': fit }"
        />
        <div
          v-else-if="selected.download_available && inlineResourceKind"
          class="resource-preview-file"
        >
          <div
            v-if="resourceLoading"
            class="resource-preview-file-loading"
            aria-live="polite"
          >
            <q-spinner color="primary" size="32px" />
            <span>{{ t('chat.resourcePreview.loadingFile') }}</span>
          </div>
          <q-banner
            v-else-if="resourceLoadError"
            dense
            rounded
            class="resource-preview-file-error"
          >
            {{ t('chat.resourcePreview.fileLoadError') }}
            <template #action>
              <q-btn outline color="primary"

                dense
                no-caps
                :label="t('chat.resourcePreview.retryFile')"
                @click="retryResource"
              />
            </template>
          </q-banner>
          <TextResourcePreview
            v-else-if="resourceUrl && (inlineResourceKind === 'markdown' || inlineResourceKind === 'text')"
            :content="resourceText"
            :title="selected.title"
            :fit="fit"
            :markdown="inlineResourceKind === 'markdown'"
            :media-type="selected.media_type"
          />
          <img
            v-else-if="resourceUrl && inlineResourceKind === 'image'"
            :src="resourceUrl"
            :alt="selected.title"
            class="resource-preview-dialog-image"
            :class="{ 'resource-preview-content--fit': fit }"
          />
          <iframe
            v-else-if="resourceUrl && inlineResourceKind === 'html'"
            :src="resourceUrl"
            :title="selected.title"
            class="resource-preview-file-frame"
            :class="{ 'resource-preview-content--fit': fit }"
            sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-popups-to-escape-sandbox allow-downloads allow-presentation"
            referrerpolicy="no-referrer"
          />
          <iframe
            v-else-if="resourceUrl && inlineResourceKind === 'pdf'"
            :src="resourceUrl"
            :title="selected.title"
            class="resource-preview-file-frame"
            :class="{ 'resource-preview-content--fit': fit }"
          />
          <video
            v-else-if="resourceUrl && inlineResourceKind === 'video'"
            :src="resourceUrl"
            controls
            class="resource-preview-file-video"
            :class="{ 'resource-preview-content--fit': fit }"
          />
        </div>

        <template v-if="selected.kind !== 'document' && !immersivePreview">
          <RichText v-if="selected.content && selected.content_format === 'html'" :content="selected.content" />
          <Markdown
            v-else-if="selected.content && selected.content_format === 'markdown'"
            :content="selected.content"
            class="resource-preview-document"
            :class="{ 'resource-preview-content--fit': fit }"
          />
          <CodeEditor
            v-else-if="selected.content && selected.content_format === 'json'"
            :model-value="prettyJson(selected.content)"
            language="json"
            readonly
            :show-error="false"
            :visible-lines="18"
            class="resource-preview-json"
            :class="{ 'resource-preview-content--fit': fit }"
          />
          <pre
            v-else-if="selected.content && selected.content_format === 'text'"
            class="resource-preview-text"
            :class="{ 'resource-preview-content--fit': fit }"
          >{{ selected.content }}</pre>
          <div
            v-else-if="selected.description"
            class="resource-preview-dialog-description"
            :class="{ 'resource-preview-content--fit': fit }"
          >
            {{ selected.description }}
          </div>

          <q-banner
            v-if="selected.download_available && !inlineResourceKind && selected.kind === 'file'"
            dense
            rounded
            class="resource-preview-file-error"
          >
            {{ t('chat.resourcePreview.noInlinePreview') }}
          </q-banner>

          <q-banner v-if="selected.truncated" dense rounded class="resource-preview-truncated">
            {{ t('chat.resourcePreview.truncated') }}
          </q-banner>
        </template>
    </template>
  </FullscreenPreview>

  <ConversationDocumentDialog
    v-model="documentDialogOpen"
    :document-id="selectedDocumentId"
    :agent-id="documentAgentId"
    :title="selected?.title ?? t('chat.workingDocument')"
    :editable="canEditDocuments && viewerAgentId === null"
    @changed="syncPreviewFromDocument"
    @unavailable="onSelectedDocumentUnavailable"
  />
  <ResourceDetailDialog v-if="datasetDialogOpen && datasetTarget" :target="datasetTarget"
    @close="datasetDialogOpen = false" @changed="invalidateMessagePreviewReaders" />
  <ResourceDetailDialog v-if="detailTarget" :target="detailTarget" @close="detailTarget = null"
    @changed="invalidateMessagePreviewReaders" />
</template>

<script setup lang="ts">
import { WorkingDocumentIcon as DocumentIcon, WorkingDocumentThumbnail } from '@/core/util'
import { RichText, richTextExcerpt } from '@/core/util'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, shallowRef, watch } from 'vue'
import { onReadSessionChanged } from '@/core/util/facade'
import { useI18n } from 'vue-i18n'
import { useQuasar } from 'quasar'
import {
  browserResourceKind,
  CodeEditor,
  FullscreenPreview,
  AudioResourcePlayer,
  ResourcePreviewBlock,
  Model3dThumbnail,
  Model3dViewer,
  isolatedBrowserResourceUrl,
  Markdown,
  TextResourcePreview,
  saveBlobAsResource,
  queuePreview,
  ResourceDetailDialog,
  richLinkTarget,
  documentFolderId,
  LibraryIcon,
} from '@/core/util'
import type { ResourceDetailTarget } from '@/core/util'
import type { BrowserResourceKind, Model3dSource, WorkingDocumentSnapshot } from '@/core/util'
import { invalidateMessagePreviewReaders, useMessagePreviewFreshness } from '../useMessagePreviewFreshness'
import { useAuthStore } from '@/core/user'
import { usePrivilegeStore } from '@/core/authorize'
import { projectReference, ProjectResourceCard } from '@/app/project/interface'
import type { ConversationDocumentReference, MessageResourcePreview, MessageResourcePreviewKind } from '../types'
import { chatService } from '../services/chatService'
import ConversationDocumentDialog from './ConversationDocumentDialog.vue'

const props = withDefaults(defineProps<{
  roomId: string
  messageId: string
  resourceUris?: string[]
  messageText?: string
  requestedFile?: { uri: string } | null
  conversationAgentId?: number | null
  viewerAgentId?: number | null
  canReadDocuments?: boolean
  canEditDocuments?: boolean
}>(), {
  conversationAgentId: null,
  viewerAgentId: null,
  canReadDocuments: false,
  canEditDocuments: false,
})

const emit = defineEmits<{
  openRepository: [id: string]
  openDirectory: [uri: string, messageId: string]
  openDocument: [document: Pick<ConversationDocumentReference, 'id' | 'label'>]
}>()

const { t } = useI18n()
const $q = useQuasar()
const authStore = useAuthStore()
const privilegeStore = usePrivilegeStore()
const loading = ref(false)
const container = ref<HTMLElement | null>(null)
let visible = false
let needsRefresh = true
let sessionAvailable = true
const pendingImages = new Set<string>()
let pendingFile: string | null = null
let observer: IntersectionObserver | undefined
let controller: AbortController | undefined
const previews = ref<MessageResourcePreview[]>([])
const cdnHosts = [
  'jsdelivr.net', 'unpkg.com', 'cdnjs.cloudflare.com', 'esm.sh', 'skypack.dev',
  'ajax.googleapis.com', 'fonts.googleapis.com', 'fonts.gstatic.com', 'cloudfront.net',
  'bootstrapcdn.com', 'code.jquery.com', 'fastly.net', 'b-cdn.net', 'azureedge.net',
]
function isCdnPreview(item: MessageResourcePreview): boolean {
  if (!/^https?:\/\//i.test(item.uri)) return false
  try {
    const host = new URL(item.uri).hostname.replace(/\.$/, '')
    return /(^|[.-])cdn\d*([.-]|$)/.test(host)
      || cdnHosts.some(domain => host === domain || host.endsWith(`.${domain}`))
  } catch {
    return false
  }
}
const showTasks = ref(false)
const previewTasks = ref<string[]>([])
// The message preview cache can outlive a project grant. Use only its URI,
// resolving the card independently under the current viewer on every mount.
const projectReferences = computed(() => {
  const mentions = props.messageText?.match(/\bgalaris:\/\/(?:project|task|project_task)\/[1-9]\d{0,9}(?![\w/?#])/g) ?? []
  const uris = [...props.resourceUris ?? [], ...mentions, ...previewTasks.value]
  const refs = uris.map(projectReference).filter(item => item !== null)
  return [...new Map(refs.map(item => [item.uri, item])).values()].slice(0, 20)
})
const selected = ref<MessageResourcePreview | null>(null)
const dialogOpen = ref(false)
const documentDialogOpen = ref(false)
const datasetDialogOpen = ref(false)
const datasetTarget = computed(() => {
  const target = selected.value && richLinkTarget(selected.value.uri, selected.value.title, props.viewerAgentId)
  return target?.kind === 'dataset' ? target : null
})
const imageUrls = reactive<Record<string, string>>({})
const resourceUrl = ref<string | null>(null)
const resourceBlob = ref<Blob | null>(null)
const resourceText = ref('')
const resourceUri = ref<string | null>(null)
const resourceLoading = ref(false)
const resourceLoadError = ref(false)
const downloadingResource = ref(false)
const downloadingUri = ref<string | null>(null)
const openingResourceUri = ref<string | null>(null)
let generation = 0
let resourceGeneration = 0
let realtimeTimer: ReturnType<typeof setTimeout> | undefined
useMessagePreviewFreshness(scheduleRealtimeRefresh)

const iconByKind: Record<MessageResourcePreviewKind, string> = {
  calendar: 'calendar_month',
  code: 'code',
  document: 'description',
  memory: 'memory',
  work: 'psychology',
  text: 'forum',
  voice: 'record_voice_over',
  goal: 'flag',
  goal_cycle: 'autorenew',
  process: 'account_tree',
  skill: 'auto_awesome',
  file: 'insert_drive_file',
  resource: 'data_object',
  web: 'language',
  youtube: 'smart_display',
}

function kindIcon(kind: MessageResourcePreviewKind): string {
  return iconByKind[kind]
}

function isDirectory(preview: MessageResourcePreview): boolean {
  return preview.kind === 'file' && (preview.metadata.is_collection === true || preview.media_type === 'inode/directory')
}

function canOpenDirectory(preview: MessageResourcePreview): boolean {
  return isDirectory(preview) && preview.uri.startsWith('console://')
    && !preview.deleted && props.viewerAgentId === null && privilegeStore.hasPrivilege('CODE_ACCESS')
}

function kindLabel(preview: MessageResourcePreview): string {
  const targetKind = richLinkTarget(preview.uri)?.kind
  const aliases: Record<string, string> = {
    document_folder: 'folder',
    round: 'text',
    room: 'text',
    voice_session: 'voice',
    external_process_run: 'process_run',
  }
  const kind = isDirectory(preview) ? 'folder' : targetKind ? aliases[targetKind] ?? targetKind : preview.kind
  if (kind === 'code') return t('code.title')
  return t(`chat.resourcePreview.kinds.${kind}`)
}

const documentAgentId = computed(() => props.viewerAgentId ?? props.conversationAgentId)
const detailTarget = shallowRef<ResourceDetailTarget | null>(null)

function resourceKind(preview: MessageResourcePreview | null): BrowserResourceKind | null {
  if (!preview?.download_available) return null
  return browserResourceKind(preview.media_type, preview.title)
}

function downloadOnly(preview: MessageResourcePreview): boolean {
  return preview.download_available && resourceKind(preview) === null && !richLinkTarget(preview.uri)
}

function modelSource(preview: MessageResourcePreview): Model3dSource {
  const roomId = props.roomId
  const messageId = props.messageId
  const viewerAgentId = props.viewerAgentId
  return {
    key: `${roomId}:${messageId}:${viewerAgentId ?? 'user'}:${preview.uri}:${String(preview.metadata.revision ?? '')}`,
    name: preview.title,
    mediaType: preview.media_type,
    load: () => chatService.messagePreviewContentBlob(roomId, messageId, preview.uri, viewerAgentId),
  }
}

function isInlineImagePreview(preview: MessageResourcePreview): boolean {
  return resourceKind(preview) === 'image'
}

function audioSource(preview: MessageResourcePreview) {
  const { roomId, messageId, viewerAgentId } = props
  return {
    key: `${roomId}:${messageId}:${viewerAgentId ?? 'user'}:${preview.uri}:${String(preview.metadata.revision ?? '')}`,
    name: preview.title,
    load: (signal: AbortSignal) => chatService.messagePreviewContentBlob(roomId, messageId, preview.uri, viewerAgentId, signal),
  }
}

const inlineResourceKind = computed(() => resourceKind(selected.value))
const immersivePreview = computed(() => Boolean(
  selected.value
  && (
    selected.value.kind === 'youtube'
    || imageUrls[selected.value.uri]
    || inlineResourceKind.value
  ),
))

function clearImages(): void {
  for (const url of Object.values(imageUrls)) URL.revokeObjectURL(url)
  for (const key of Object.keys(imageUrls)) delete imageUrls[key]
}

function resetResource(): void {
  resourceGeneration += 1
  if (resourceUrl.value) URL.revokeObjectURL(resourceUrl.value)
  resourceUrl.value = null
  resourceBlob.value = null
  resourceText.value = ''
  resourceUri.value = null
  resourceLoading.value = false
  resourceLoadError.value = false
}

function documentId(preview: MessageResourcePreview | null): string | null {
  if (preview?.kind !== 'document') return null
  return /^document:\/\/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i
    .exec(preview.uri)?.[1] ?? null
}

const selectedDocumentId = computed(() => documentId(selected.value))

function canCoedit(preview: MessageResourcePreview): boolean {
  return !preview.deleted && !$q.screen.lt.md && props.canReadDocuments && props.canEditDocuments && props.viewerAgentId === null && documentId(preview) !== null
}

function openCoediting(preview: MessageResourcePreview): void {
  const id = documentId(preview)
  if (!id || !canCoedit(preview)) return
  emit('openDocument', { id, label: preview.title })
}

async function load(resetDialog = true): Promise<void> {
  controller?.abort()
  const currentGeneration = ++generation
  const selectedUri = resetDialog ? null : selected.value?.uri ?? null
  if (resetDialog) {
    pendingFile = null
    detailTarget.value = null
    previews.value = []
    previewTasks.value = []
    selected.value = null
    datasetDialogOpen.value = false
    dialogOpen.value = false
    documentDialogOpen.value = false
    resetResource()
  }
  clearImages()
  needsRefresh = true
  pendingImages.clear()
  if ((!visible && !pendingFile) || !sessionAvailable) { loading.value = false; return }
  loading.value = true
  const request = new AbortController()
  controller = request
  try {
    const result = await queuePreview(() => chatService.messagePreviews(
      props.roomId,
      props.messageId,
      props.viewerAgentId,
      request.signal,
    ), request.signal)
    if (currentGeneration !== generation) return
    previewTasks.value = result.map(item => item.uri).filter(uri => projectReference(uri))
    const loaded = result.filter(item => !projectReference(item.uri) && !isCdnPreview(item))
    needsRefresh = false
    previews.value = loaded
    if (selectedUri) {
      const refreshedSelection = loaded.find(item => item.uri === selectedUri) ?? null
      selected.value = refreshedSelection
      if (!refreshedSelection || refreshedSelection.deleted) {
        detailTarget.value = null
        datasetDialogOpen.value = false
        dialogOpen.value = false
        documentDialogOpen.value = false
        resetResource()
      }
    }
    for (const item of loaded.filter(
      candidate => resourceKind(candidate) !== 'model3d' && (candidate.image_available || isInlineImagePreview(candidate)),
    )) {
      pendingImages.add(item.uri)
      void loadPreviewImage(item, currentGeneration, request.signal).finally(() => {
        if (currentGeneration !== generation) return
        pendingImages.delete(item.uri)
        if (isInlineImagePreview(item) && dialogOpen.value && selected.value?.uri === item.uri) {
          resourceLoading.value = false
          resourceLoadError.value = !imageUrls[item.uri]
        }
      })
    }
  } catch {
    // A message remains readable even when none of its linked resources can be previewed.
  } finally {
    if (currentGeneration === generation) {
      loading.value = false
      if (pendingFile) openRequestedFile(pendingFile)
    }
  }
}

const thumbnailRetryDelays = [0, 1_000, 2_000, 4_000, 8_000, 16_000, 30_000]

function waitForThumbnail(delay: number, signal: AbortSignal): Promise<void> {
  return new Promise(resolve => {
    const finish = (): void => { clearTimeout(timer); signal.removeEventListener('abort', finish); resolve() }
    const timer = setTimeout(finish, delay)
    if (signal.aborted) finish()
    else signal.addEventListener('abort', finish, { once: true })
  })
}

async function loadPreviewImage(
  preview: MessageResourcePreview,
  currentGeneration: number,
  signal: AbortSignal,
): Promise<void> {
  const directImage = isInlineImagePreview(preview)
  const retryDelays = directImage ? [0] : thumbnailRetryDelays
  for (const delay of retryDelays) {
    if (delay > 0) await waitForThumbnail(delay, signal)
    if (currentGeneration !== generation || signal.aborted) return
    try {
      const blob = await queuePreview(() => chatService.messagePreviewImageBlob(
            props.roomId,
            props.messageId,
            preview.uri,
            props.viewerAgentId,
            signal,
            directImage ? 'content' : 'image',
            preview.open_mode === 'external' && !preview.description,
          ), signal)
      if (currentGeneration !== generation) return
      if (blob.type && !blob.type.toLowerCase().startsWith('image/')) return
      const previousUrl = imageUrls[preview.uri]
      if (previousUrl) URL.revokeObjectURL(previousUrl)
      imageUrls[preview.uri] = URL.createObjectURL(blob)
      if (preview.open_mode === 'external' && !preview.description) {
        // The capture may have supplied metadata unavailable to the initial fetch.
        await queuePreview(() => chatService.messagePreviews(props.roomId, props.messageId, props.viewerAgentId, signal), signal).then(updated => {
          if (currentGeneration !== generation) return
          const enriched = updated.find(item => item.uri === preview.uri)
          if (enriched) previews.value = previews.value.map(item => item.uri === preview.uri ? enriched : item)
        }).catch(() => undefined)
      }
      return
    } catch {
      // Generated HTML thumbnails may still be running in the isolated browser.
    }
  }
}

function handlePreviewClick(event: MouseEvent, preview: MessageResourcePreview): void {
  if (preview.open_mode === 'external') return
  event.preventDefault()
  if (authStore.user?.document_open_mode !== 'dialog' && canCoedit(preview)) {
    openCoediting(preview)
    return
  }
  openPreview(preview)
}

function openRequestedFile(uri: string): void {
  pendingFile = null
  const file = !needsRefresh && previews.value.find(item => item.uri === uri && !item.deleted)
  if (!file) {
    $q.notify({ type: 'negative', message: t('chat.resourcePreview.fileLoadError') })
    return
  }
  if (resourceKind(file) === 'audio') {
    // Audio has an inline player instead of a separate dialog.
    void nextTick(() => container.value?.querySelector<HTMLAudioElement>(`[data-audio-uri="${CSS.escape(uri)}"] audio`)?.focus())
    return
  }
  openPreview(file)
}

watch(() => props.requestedFile, request => {
  pendingFile = null
  if (!request || !sessionAvailable) return
  if (!needsRefresh) return openRequestedFile(request.uri)
  pendingFile = request.uri
  if (!loading.value) void load(false)
})

function openPreview(preview: MessageResourcePreview): void {
  if (preview.deleted) return
  const target = richLinkTarget(preview.uri, preview.title, props.viewerAgentId)
  if (target && target.kind !== 'document' && target.kind !== 'dataset') {
    resetResource()
    selected.value = preview
    dialogOpen.value = documentDialogOpen.value = datasetDialogOpen.value = false
    detailTarget.value = target
    return
  }
  detailTarget.value = null
  if (isDirectory(preview)) {
    if (canOpenDirectory(preview)) emit('openDirectory', preview.uri, props.messageId)
    return
  }
  if (preview.kind === 'code') { emit('openRepository', preview.uri.replace('galaris://code/', '')); return }
  if (resourceKind(preview) === 'audio') return
  if (target?.kind === 'dataset') {
    resetResource()
    selected.value = preview
    dialogOpen.value = documentDialogOpen.value = false
    datasetDialogOpen.value = true
    return
  }
  datasetDialogOpen.value = false
  if (downloadOnly(preview)) {
    void downloadPreview(preview)
    return
  }
  resetResource()
  selected.value = preview
  if (preview.kind === 'document') {
    dialogOpen.value = false
    documentDialogOpen.value = true
    return
  }
  documentDialogOpen.value = false
  dialogOpen.value = true
  const kind = resourceKind(preview)
  if (!kind || kind === 'model3d') return
  // The card already fetches the full image. Its object URL also serves the dialog.
  if (kind === 'image' && (imageUrls[preview.uri] || pendingImages.has(preview.uri))) {
    resourceLoading.value = !imageUrls[preview.uri]
    return
  }
  void ensureResourceBlob()
}

function canOpenStandalone(preview: MessageResourcePreview): boolean {
  if (resourceKind(preview) === 'audio') return false
  return Boolean(
    preview.external_url
    || (preview.download_available && !['markdown', 'text'].includes(resourceKind(preview) ?? '') && resourceKind(preview)),
  )
}


async function fetchResourceBlob(preview: MessageResourcePreview): Promise<Blob> {
  return chatService.messagePreviewContentBlob(
    props.roomId,
    props.messageId,
    preview.uri,
    props.viewerAgentId,
  )
}

async function openStandalone(event: Event, preview: MessageResourcePreview): Promise<void> {
  if (preview.external_url) return
  event.preventDefault()
  if (!preview.download_available || openingResourceUri.value) return
  const tab = window.open('about:blank', '_blank')
  if (!tab) {
    $q.notify({ type: 'negative', message: t('chat.resourcePreview.openNewTabError') })
    return
  }
  tab.opener = null
  openingResourceUri.value = preview.uri
  try {
    const blob = await fetchResourceBlob(preview)
    const url = await isolatedBrowserResourceUrl(blob, preview.media_type, preview.title)
    if (tab.closed) {
      if (url.startsWith('blob:')) URL.revokeObjectURL(url)
      return
    }
    tab.location.replace(url)
  } catch {
    tab.close()
    $q.notify({ type: 'negative', message: t('chat.resourcePreview.openNewTabError') })
  } finally {
    if (openingResourceUri.value === preview.uri) openingResourceUri.value = null
  }
}

async function downloadPreview(preview: MessageResourcePreview): Promise<void> {
  if (!preview.download_available || downloadingUri.value) return
  downloadingUri.value = preview.uri
  try {
    saveBlobAsResource(await fetchResourceBlob(preview), preview.title)
  } catch {
    $q.notify({ type: 'negative', message: t('chat.resourcePreview.downloadError') })
  } finally {
    if (downloadingUri.value === preview.uri) downloadingUri.value = null
  }
}

async function downloadSelected(): Promise<void> {
  const preview = selected.value
  if (!preview?.download_available || downloadingResource.value) return
  downloadingResource.value = true
  try {
    const blob = await ensureResourceBlob()
    if (!blob) throw new Error('Resource unavailable')
    saveBlobAsResource(blob, preview.title)
  } catch {
    $q.notify({ type: 'negative', message: t('chat.resourcePreview.downloadError') })
  } finally {
    downloadingResource.value = false
  }
}

async function ensureResourceBlob(force = false): Promise<Blob | null> {
  const preview = selected.value
  if (!preview?.download_available) return null
  if (!force && resourceUri.value === preview.uri && resourceBlob.value) {
    return resourceBlob.value
  }
  const currentGeneration = ++resourceGeneration
  resourceLoading.value = true
  resourceLoadError.value = false
  try {
    const blob = await chatService.messagePreviewContentBlob(
      props.roomId,
      props.messageId,
      preview.uri,
      props.viewerAgentId,
    )
    if (currentGeneration !== resourceGeneration || selected.value?.uri !== preview.uri) return null
    const text = ['markdown', 'text'].includes(resourceKind(preview) ?? '') ? await blob.text() : ''
    const objectUrl = await isolatedBrowserResourceUrl(blob, preview.media_type, preview.title)
    if (currentGeneration !== resourceGeneration || selected.value?.uri !== preview.uri) {
      URL.revokeObjectURL(objectUrl)
      return null
    }
    if (resourceUrl.value) URL.revokeObjectURL(resourceUrl.value)
    resourceBlob.value = blob
    resourceText.value = text
    resourceUri.value = preview.uri
    resourceUrl.value = objectUrl
    return blob
  } catch {
    if (currentGeneration === resourceGeneration) resourceLoadError.value = true
    return null
  } finally {
    if (currentGeneration === resourceGeneration) resourceLoading.value = false
  }
}

function retryResource(): void {
  void ensureResourceBlob(true)
}

function previewDescription(content: string): string {
  return content.replace(/\s+/g, ' ').trim().slice(0, 500)
}

function syncPreviewFromDocument(document: WorkingDocumentSnapshot): void {
  invalidateMessagePreviewReaders()
  const uri = `document://${document.id}`
  const apply = (preview: MessageResourcePreview): MessageResourcePreview => (
    preview.uri === uri
      ? {
          ...preview,
          title: document.title,
          description: previewDescription(document.media_type === 'text/html' ? richTextExcerpt(document.payload.text ?? '') : document.payload.text ?? ''),
          content: document.payload.text ?? '',
          content_format: document.media_type === 'text/html' ? 'html' : 'markdown',
          truncated: false,
          metadata: { ...preview.metadata, revision: document.revision },
        }
      : preview
  )
  previews.value = previews.value.map(apply)
  if (selected.value?.uri === uri) selected.value = apply(selected.value)
}

function onSelectedDocumentUnavailable(documentIdValue: string): void {
  if (documentId(selected.value) !== documentIdValue) return
  documentDialogOpen.value = false
  invalidateMessagePreviewReaders()
}

function scheduleRealtimeRefresh(): void {
  needsRefresh = true
  if (realtimeTimer) clearTimeout(realtimeTimer)
  realtimeTimer = setTimeout(() => {
    realtimeTimer = undefined
    if (visible) void load(false)
  }, 180)
}

const stopSession = onReadSessionChanged(authenticated => {
  sessionAvailable = authenticated
  void load()
})

function prettyJson(content: string): string {
  try {
    return JSON.stringify(JSON.parse(content) as unknown, null, 2)
  } catch {
    return content
  }
}

watch(
  () => [
    props.roomId,
    props.messageId,
    props.conversationAgentId,
    props.viewerAgentId,
    props.canReadDocuments,
  ] as const,
  () => { void load() },
  { immediate: true },
)
watch(dialogOpen, open => {
  if (!open) {
    resetResource()
  }
})

onMounted(() => {
  observer = new IntersectionObserver(entries => {
    visible = entries.some(entry => entry.isIntersecting)
    if (visible) showTasks.value = true
    if (visible && needsRefresh && !loading.value) void load(false)
    else if (!visible && !pendingFile && !dialogOpen.value) {
      needsRefresh ||= loading.value || pendingImages.size > 0
      pendingImages.clear()
      generation++
      controller?.abort()
      loading.value = false
    }
  }, { rootMargin: '160px' })
  if (container.value) observer.observe(container.value)
})

onBeforeUnmount(() => {
  observer?.disconnect()
  controller?.abort()
  stopSession()
  generation += 1
  if (realtimeTimer) clearTimeout(realtimeTimer)
  clearImages()
  resetResource()
})
</script>

<style scoped>
.resource-preview-container { min-height: 1px; }
/* Keep the first card's space (86px visual plus borders) during the handoff. */
.resource-preview-loading,.resource-preview-list { margin-top: 8px; min-height: 88px; }
.resource-preview-video-frame { position: relative; width: 1280px; height: 720px; overflow: hidden; background: #000; }
.resource-preview-video-frame.resource-preview-content--fit { width: 100vw; height: var(--galaris-preview-height, 100dvh); min-height: var(--galaris-preview-height, 100dvh); }
.resource-preview-video-frame iframe { position: absolute; inset: 0; width: 100%; height: 100%; border: 0; }
.resource-preview-dialog-image { display: block; width: auto; max-width: none; max-height: none; margin: 0 auto; object-fit: contain; }
.resource-preview-dialog-image.resource-preview-content--fit { max-width: 100vw; max-height: var(--galaris-preview-height, 100dvh); }
.resource-preview-file { width: 100%; }
.resource-preview-file-loading { display: flex; min-height: 60vh; flex-direction: column; align-items: center; justify-content: center; gap: 12px; color: rgba(255, 255, 255, .72); }
.resource-preview-file-error { margin-top: 12px; color: var(--chat-text-muted, #667184); background: var(--chat-surface-soft, #e9edf3); }
.resource-preview-file-frame { display: block; width: 1280px; height: 800px; background: #fff; border: 0; }
.resource-preview-file-frame.resource-preview-content--fit { width: 100vw; height: var(--galaris-preview-height, 100dvh); min-height: var(--galaris-preview-height, 100dvh); }
.resource-preview-file-video { display: block; width: auto; max-width: none; max-height: none; margin: 0 auto; background: #000; }
.resource-preview-file-video.resource-preview-content--fit { max-width: 100vw; max-height: var(--galaris-preview-height, 100dvh); }
.resource-preview-document,.resource-preview-text,.resource-preview-json,.resource-preview-dialog-description { box-sizing: border-box; width: 960px; min-height: var(--galaris-preview-height, 100dvh); margin: 0; padding: 72px 22px 68px; color: var(--chat-text, #20242c); background: var(--chat-surface-raised, #fff); border: 0; border-radius: 0; }
.resource-preview-document.resource-preview-content--fit,.resource-preview-text.resource-preview-content--fit,.resource-preview-json.resource-preview-content--fit,.resource-preview-dialog-description.resource-preview-content--fit { width: 100vw; }
.resource-preview-text { overflow: auto; font: .8rem/1.5 ui-monospace, SFMono-Regular, Consolas, monospace; white-space: pre-wrap; overflow-wrap: anywhere; }
.resource-preview-json { padding: 72px 0 68px; }
.resource-preview-dialog-description { font-size: .88rem; line-height: 1.55; }
.resource-preview-truncated { margin-top: 12px; color: var(--chat-text-muted, #667184); background: var(--chat-surface-soft, #e9edf3); }

@media (max-width: 599px) {
  .resource-preview-document,.resource-preview-text,.resource-preview-dialog-description { padding: 13px; }
}
</style>
