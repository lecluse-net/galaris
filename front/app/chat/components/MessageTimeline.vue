<template>
  <div ref="timelineElement" class="message-timeline">
    <div
      v-if="loading && !messages.length && !showEphemeralBubble"
      class="conversation-loading-state"
      role="status"
      aria-live="polite"
    >
      <div class="conversation-loading-bubble" aria-hidden="true">
        <span />
        <span />
        <span />
      </div>
      <span class="conversation-loading-label">{{ t('chat.loadingRoom') }}</span>
    </div>
    <div
      v-else-if="!messages.length && !showEphemeralBubble"
      class="conversation-empty-state text-grey"
    >
      {{ t('chat.emptyRoom') }}
    </div>
    <TimelineWindow ref="timelineWindow" :items="timelineEntries" :scope="`${roomId}:${viewerAgentId ?? 'user'}`"
      :retain="entry => Boolean(entry.isLive || entry.deepActive || entry.pendingTranscription || entry.message?.id === speechPlayingMessageId)"
      :aria-label="t('chat.messageHistory')" @rendered="onWindowRendered" @navigate="emit('historyNavigation')">
      <template #default="{ entry }">
    <div
      class="message-row"
      :class="{
        'message-row--sent': entry.isMine,
        'message-row--live': entry.liveRound || entry.deepActive,
        'message-row--transcribing': entry.pendingTranscription,
      }"
      :aria-live="entry.liveRound || entry.deepActive || entry.pendingTranscription ? 'polite' : undefined"
      :data-message-id="entry.message?.id"
    >
      <InternalAgentAvatar
        v-if="entry.senderAgentId !== null"
        :agent-id="entry.senderAgentId"
        :name="entry.senderName"
        size="32px"
        class="message-avatar"
      />
      <InternalParticipantAvatar
        v-else
        :name="entry.senderName"
        :user-id="entry.senderUserId"
        :avatar-url="entry.avatarUrl"
        size="32px"
        class="message-avatar"
      />
      <div
        class="message-stack"
        :class="{ 'message-stack--trace': entry.activity || entry.liveRound || entry.deep || entry.message?.deep_submission_id || entry.pendingTranscription }"
      >
        <div class="message-meta">
          <button
            type="button"
            class="message-round-copy"
            :disabled="!entry.copyRoundId"
            :title="entry.copyRoundId ? t('chat.copyRoundId') : undefined"
            @click="copyRoundId(entry.copyRoundId)"
          >
            <span class="message-sender">{{ entry.senderName }}</span>
            <template v-if="entry.createdAt">
              <span aria-hidden="true">·</span>
              <time :datetime="entry.createdAt">{{ formatTimestamp(entry.createdAt) }}</time>
            </template>
          </button>
          <TopicBadge
            v-if="entry.message && (entry.message.topic_id || canAssignMessageTopic)"
            :topic-id="entry.message.topic_id"
            :title="topicTitle(entry.message.topic_id)"
            subject-kind="message"
            :subject-id="entry.message.id"
            :allow-topic-change="canAssignMessageTopic"
            :reassign-topic="(topicId, scope) => reassignMessageTopic(entry.message!, topicId, scope)"
          />
          <TopicBadge
            v-else-if="entry.liveRound?.topic_id && !$q.screen.lt.md"
            :topic-id="entry.liveRound.topic_id"
            :title="topicTitle(entry.liveRound.topic_id)"
            :allow-topic-change="false"
          />
          <div
            v-if="entry.message && (canReadMessage(entry.message) || (allowReply && !entry.message.is_mine))"
            class="message-actions"
          >
            <!-- eslint-disable-next-line galaris/ui-conventions -- Keep the inline message action borderless. -->
            <q-btn flat color="primary"
              v-if="canReadMessage(entry.message)"
              dense
              no-caps
              :icon-right="speechPlayingMessageId === entry.message.id ? 'stop_circle' : 'volume_up'"
              :label="speechPlayingMessageId === entry.message.id ? t('chat.stopReadingMessage') : t('chat.readMessage')"
              :aria-label="speechPlayingMessageId === entry.message.id ? t('chat.stopReadingMessage') : t('chat.readMessage')"
              :loading="speechLoadingMessageId === entry.message.id"
              :disable="speechLoadingMessageId !== null && speechLoadingMessageId !== entry.message.id"
              class="message-action"
              @click="toggleMessageSpeech(entry.message)"
            />
            <!-- eslint-disable-next-line galaris/ui-conventions -- Keep the inline message action borderless. -->
            <q-btn flat color="primary"
              v-if="allowReply && !entry.message.is_mine"
              dense
              no-caps
              icon-right="reply"
              :label="t('chat.reply')"
              :aria-label="t('chat.reply')"
              class="message-action"
              @click="$emit('reply', entry.message)"
            />
          </div>
        </div>
        <div class="message-bubble" :class="{ 'message-bubble--live': entry.liveRound || entry.deepActive }">
          <div class="message-body">
            <VoiceTranscriptionStatus v-if="entry.pendingTranscription" />
            <DeepExecutionTrace
              v-if="entry.deep"
              :room-id="roomId" :viewer-agent-id="viewerAgentId"
              :submission="entry.deep" :events="deepEvents[entry.deep.id] ?? []"
              :show-response="!entry.message" :controllable="allowReply && viewerAgentId === null"
              :can-fork="canForkDeep" :forking="forkingDeep === entry.deep.id"
              @stop="emit('deepStop', entry.deep.id)" @inspect="emit('deepInspect', entry.deep.id)"
              @fork="emit('deepFork', entry.deep.id)"
            />
            <ChatExecutionDetails
              v-else-if="entry.message?.deep_submission_id"
              :label="t('chat.executionDetail')" :badge-label="t('chat.deep.mode')"
              icon="settings_suggest" :tools="[]" :expandable="false"
            >
              <template v-if="canForkDeep && entry.message.deep_can_fork" #controls>
                <q-btn
                  flat round dense size="sm" icon="call_split" :aria-label="t('chat.deep.fork')"
                  :loading="forkingDeep === entry.message.deep_submission_id"
                  @click="emit('deepFork', entry.message.deep_submission_id)"
                >
                  <q-tooltip>{{ t('chat.deep.fork') }}</q-tooltip>
                </q-btn>
              </template>
            </ChatExecutionDetails>
            <AgentExecutionTrace
              v-else-if="entry.activity || entry.liveRound"
              :room-id="roomId"
              :activity="entry.activity"
              :viewer-agent-id="viewerAgentId"
              :live-round="entry.liveRound"
              :allow-control="allowReply && viewerAgentId === null"
              @controlled="emit('controlled')"
            />
            <div v-if="entry.message?.reply_to" class="reply-preview text-caption text-grey-7 q-mb-xs">
              ↪ {{ repliedMessage(entry.message.reply_to)?.sender?.display_name || t('chat.reply') }} · {{ repliedMessage(entry.message.reply_to)?.text || entry.message.reply_to }}
            </div>
            <InteractionChoice
              v-if="entry.message?.interaction?.options.length"
              :key="entry.message.interaction.id"
              :room-id="roomId"
              :interaction="entry.message.interaction"
              :readonly="!allowReply || viewerAgentId !== null"
            />
            <div v-else-if="entry.pendingTranscription && entry.text" class="message-text">{{ entry.text }}</div>
            <SafeMessageContent v-else-if="entry.text" class="message-text" :content="entry.text"
              :room-id="roomId" :viewer-agent-id="viewerAgentId"
              :message-id="entry.message?.sender?.is_ai || entry.message?.deep_submission_id ? entry.message?.id : undefined"
              :streaming="Boolean(entry.liveRound?.active)"
              :preview-file="entry.message && entry.text.includes('file://') ? uri => requestFilePreview(entry.message!.id, uri) : undefined" />
            <template v-if="entry.message?.mcp_presentations?.length">
              <McpResultCard v-for="presentation in entry.message.mcp_presentations" :key="presentation.id"
                :room-id="roomId" :message-id="entry.message.id" :presentation="presentation"
                :can-filter="allowReply && viewerAgentId === null" :can-insert="canInsertMcpTable"
                @insert="emit('insertMcpTable', $event)" />
            </template>
            <MessageResourcePreviews
              v-if="entry.message && !entry.message.id.startsWith('pending:') && (entry.message.resource_uris?.length || hasPreviewableReference(entry.message.text))"
              :room-id="roomId"
              :message-id="entry.message.id"
              :conversation-agent-id="agentId"
              :requested-file="fileRequest?.messageId === entry.message.id ? fileRequest : null"
              :resource-uris="entry.message.resource_uris"
              :message-text="entry.message.text"
              :viewer-agent-id="viewerAgentId"
              :can-read-documents="canReadDocuments"
              :can-edit-documents="canEditDocuments"
              @open-document="emit('openDocument', $event)"
              @open-repository="emit('openRepository', $event)"
              @open-directory="(uri, messageId) => emit('openDirectory', uri, messageId)"
            />
            <div v-for="file in entry.message?.files ?? []" :key="file.id" :data-attachment-id="file.id" class="attachment q-mt-xs">
              <button
                v-if="isModel3dFile(file)"
                type="button"
                class="image-preview-button model3d-attachment"
                :aria-label="t('chat.openAttachmentPreview', { name: file.name })"
                @click="openPreview(file)"
              >
                <Model3dThumbnail :source="modelSource(file)" />
              </button>
              <audio
                v-else-if="isAudioFile(file) && mediaUrls[file.id]"
                controls
                preload="metadata"
                :src="mediaUrls[file.id]"
                class="audio-note"
              />
              <button
                v-else-if="isImageFile(file) && mediaUrls[file.id]"
                type="button"
                class="image-preview-button"
                :aria-label="t('chat.openAttachmentPreview', { name: file.name })"
                @click="openPreview(file)"
              >
                <img :src="mediaUrls[file.id]" :alt="file.name" class="image-preview" />
              </button>
              <video
                v-else-if="isVideoFile(file) && mediaUrls[file.id]"
                controls
                playsinline
                preload="metadata"
                :src="mediaUrls[file.id]"
                class="video-player"
              />
              <iframe
                v-else-if="isPdfFile(file) && mediaUrls[file.id]"
                :src="mediaUrls[file.id]"
                :title="t('chat.pdfPreview', { name: file.name })"
                class="pdf-reader"
              />
              <MarkdownAttachmentPreview
                v-else-if="isMarkdownFile(file) && activatedFileIds.has(file.id)"
                :room-id="roomId"
                :file="file"
                :viewer-agent-id="viewerAgentId"
                :cached-content="mediaTexts[file.id]"
                @loaded="storeMarkdownContent"
              />
              <div class="attachment-actions">
                <q-btn outline color="primary"

                  dense
                  no-caps
                  :href="attachmentStandaloneHref(file)"
                  rel="noopener noreferrer"
                  :icon="canOpenPreview(file) ? 'open_in_full' : 'attach_file'"
                  :label="file.name"
                  @click="attachmentAction($event, file)"
                />
                <q-btn
                  v-if="attachmentStandaloneHref(file)"
                  flat
                  round
                  dense
                  icon="open_in_new"
                  :href="attachmentStandaloneHref(file)"
                  target="_blank"
                  rel="noopener noreferrer"
                  :aria-label="t('chat.resourcePreview.openNewTab')"
                >
                  <q-tooltip>{{ t('chat.resourcePreview.openNewTab') }}</q-tooltip>
                </q-btn>
                <q-btn
                  flat
                  round
                  dense
                  icon="download"
                  :aria-label="t('chat.downloadAttachment', { name: file.name })"
                  @click="download(file.id, file.name)"
                >
                  <q-tooltip>{{ t('chat.downloadAttachment', { name: file.name }) }}</q-tooltip>
                </q-btn>
                <FileContextMenu :key="`${roomId}:${viewerAgentId}:${file.id}`" :name="file.name" :uri="file.uri ?? undefined" target=".attachment"
                  :open="() => canOpenPreview(file) ? openPreview(file) : download(file.id, file.name)" :download="() => download(file.id, file.name)"
                  :rename="allowReply && viewerAgentId === null ? name => renameFile(file, name) : undefined" />
                <q-btn
                  v-if="mediaLoadErrors[file.id]"
                  flat
                  round
                  dense
                  color="negative"
                  icon="refresh"
                  :aria-label="t('chat.retryAttachmentPreview', { name: file.name })"
                  @click="retryMedia(file)"
                >
                  <q-tooltip>{{ t('chat.retryAttachmentPreview', { name: file.name }) }}</q-tooltip>
                </q-btn>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
      </template>
    </TimelineWindow>
  </div>
  <FullscreenPreview
    v-model="previewOpen"
    :immersive="previewIsImmersive"
    :interactive="Boolean(previewFile && (isHtmlFile(previewFile) || isModel3dFile(previewFile) || isMarkdownFile(previewFile) || isTextFile(previewFile)))"
    :spatial="Boolean(previewFile && isModel3dFile(previewFile))"
    :viewer-label="t('chat.resourcePreview.viewerLabel')"
  >
    <template #actions>
      <RenameFileButton v-if="previewFile && allowReply && viewerAgentId === null" :key="`${roomId}:${viewerAgentId}:${previewFile.id}`"
        :name="previewFile.name" :rename="name => renameFile(previewFile!, name)" />
      <q-btn
        v-if="previewFile"
        flat
        round
        dense
        icon="download"
        color="white"
        :aria-label="t('chat.downloadAttachment', { name: previewFile.name })"
        @click="download(previewFile.id, previewFile.name)"
      >
        <q-tooltip>{{ t('chat.downloadAttachment', { name: previewFile.name }) }}</q-tooltip>
      </q-btn>
    </template>
    <template v-if="previewFile" #default="{ fit }">
        <Model3dViewer v-if="isModel3dFile(previewFile)" :source="modelSource(previewFile)" />
        <img
          v-else-if="isImageFile(previewFile) && mediaUrls[previewFile.id]"
          :src="mediaUrls[previewFile.id]"
          :alt="previewFile.name"
          class="attachment-preview-image"
          :class="{ 'attachment-preview-content--fit': fit }"
        />
        <video
          v-else-if="isVideoFile(previewFile) && mediaUrls[previewFile.id]"
          controls
          playsinline
          preload="metadata"
          :src="mediaUrls[previewFile.id]"
          class="attachment-preview-video"
          :class="{ 'attachment-preview-content--fit': fit }"
        />
        <iframe
          v-else-if="isHtmlFile(previewFile) && mediaUrls[previewFile.id]"
          :src="mediaUrls[previewFile.id]"
          :title="previewFile.name"
          sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-popups-to-escape-sandbox allow-downloads allow-presentation"
          referrerpolicy="no-referrer"
          class="attachment-preview-html"
          :class="{ 'attachment-preview-content--fit': fit }"
        />
        <iframe
          v-else-if="isPdfFile(previewFile) && mediaUrls[previewFile.id]"
          :src="mediaUrls[previewFile.id]"
          :title="t('chat.pdfPreview', { name: previewFile.name })"
          class="attachment-preview-pdf"
          :class="{ 'attachment-preview-content--fit': fit }"
        />
        <TextResourcePreview
          v-else-if="(isMarkdownFile(previewFile) || isTextFile(previewFile)) && hasMediaText(previewFile.id)"
          :content="mediaTexts[previewFile.id]"
          :title="previewFile.name"
          :fit="fit"
          :markdown="isMarkdownFile(previewFile)"
          :media-type="previewFile.mime_type"
        />
        <div v-else class="q-pa-xl text-center">
          <template v-if="mediaLoadErrors[previewFile.id]">
            <p role="alert">{{ t('chat.attachmentPreviewError', { name: previewFile.name }) }}</p>
            <q-btn color="primary" :label="t('chat.retryAttachmentPreview', { name: previewFile.name })" @click="retryMedia(previewFile)" />
          </template>
          <template v-else>
            <q-spinner color="primary" size="32px" />
            <p role="status">{{ t('chat.loadingAttachmentPreview', { name: previewFile.name }) }}</p>
          </template>
        </div>
    </template>
  </FullscreenPreview>
</template>
<script setup lang="ts">
import { RenameFileButton } from '@/core/util'
import { FileContextMenu } from '@/core/util'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, useTemplateRef, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail } from '@/core/api'
import { browserResourceKind, FullscreenPreview, isolatedBrowserResourceUrl, TextResourcePreview, shouldOpenInline, model3dFormat, Model3dThumbnail, Model3dViewer, queuePreview, type Model3dSource } from '@/core/util'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { TopicBadge, useTopicRefs, type TopicAssignmentChangeScope } from '@/app/topic'
import SafeMessageContent from './SafeMessageContent.vue'
import McpResultCard from './McpResultCard.vue'
import InteractionChoice from './InteractionChoice.vue'
import InternalAgentAvatar from './InternalAgentAvatar.vue'
import InternalParticipantAvatar from './InternalParticipantAvatar.vue'
import { defineAsyncView, onReadSessionChanged } from '@/core/util/facade'
const AgentExecutionTrace = defineAsyncView(() => import('./AgentExecutionTrace.vue'))
import DeepExecutionTrace from './DeepExecutionTrace.vue'
import ChatExecutionDetails from './ChatExecutionDetails.vue'
const MarkdownAttachmentPreview = defineAsyncView(() => import('./MarkdownAttachmentPreview.vue'))
import TimelineWindow from './TimelineWindow.vue'
import MessageResourcePreviews from './MessageResourcePreviews.vue'
import VoiceTranscriptionStatus from './VoiceTranscriptionStatus.vue'
import type { ConversationActivity, ConversationDocumentReference, DeepEvent, DeepSubmission, LiveAgentRound, MessageTopicChange, MessengerFile, MessengerMessage, PendingVoiceTranscription } from '../types'
import { chatService } from '../services/chatService'
import { useMessagePreviewFreshness } from '../useMessagePreviewFreshness'
import { visibleMessageText } from '../messageDirectives'
import { displayMessageText } from '../messagePresentation'
import { conversationTimelineEntries, conversationTimelineEntryText, conversationTimelineRenderKey, shouldShowLiveConversationRound, withDeepTimelineReplies } from '../liveState'

const props = withDefaults(defineProps<{ roomId: string; messages: MessengerMessage[]; activity: ConversationActivity[]; liveRound: LiveAgentRound | null; pendingTranscriptions?: PendingVoiceTranscription[]; deepSubmissions?: readonly DeepSubmission[]; deepEvents?: Record<string, DeepEvent[]>; canForkDeep?: boolean; forkingDeep?: string | null; agentId: number; agentName: string; loading?: boolean; viewerAgentId?: number | null; showAgentAvatars?: boolean; allowReply?: boolean; canReadDocuments?: boolean; canEditDocuments?: boolean; canInsertMcpTable?: boolean }>(), {
  pendingTranscriptions: () => [],
  deepSubmissions: () => [],
  deepEvents: () => ({}),
  canForkDeep: false,
  forkingDeep: null,
  loading: false,
  viewerAgentId: null,
  showAgentAvatars: true,
  allowReply: true,
  canReadDocuments: false,
  canEditDocuments: false,
  canInsertMcpTable: false,
})
const emit = defineEmits<{
  insertMcpTable: [html: string]
  reply: [message: MessengerMessage]
  openDocument: [document: Pick<ConversationDocumentReference, 'id' | 'label'>]
  openRepository: [id: string]
  openDirectory: [uri: string, messageId: string]
  topicChanged: [change: MessageTopicChange]
  blockRendered: []
  layoutChanged: []
  messageVisible: [messageId: string]
  controlled: []
  historyNavigation: []
  deepInspect: [submissionId: string]
  deepStop: [submissionId: string]
  deepFork: [submissionId: string]
}>()
const { t, locale } = useI18n()
const timestampFormatter = computed(() => new Intl.DateTimeFormat(locale.value, {
  dateStyle: 'short',
  timeStyle: 'short',
}))
const $q = useQuasar()
async function renameFile(file: MessengerFile, name: string): Promise<void> {
  const room = props.roomId, viewer = props.viewerAgentId
  await chatService.renameAttachment(room, file.id, name)
  if (room !== props.roomId || viewer !== props.viewerAgentId) return
  emit('controlled')
  if (previewFile.value?.id === file.id) previewFile.value = { ...file, name }
}
useMessagePreviewFreshness()
const topicAccess = usePrivilegeStore()
const canAssignMessageTopic = computed(() => props.viewerAgentId === null && topicAccess.hasPrivilege(privileges.TOPIC_EDIT))
const { resolveTopicRefs, topicTitle } = useTopicRefs()
const timelineElement = useTemplateRef<HTMLElement>('timelineElement')
const timelineWindow = useTemplateRef<{ goTo(key: string): Promise<boolean> }>('timelineWindow')
function goToMessage(messageId: string): Promise<boolean> {
  const entry = timelineEntries.value.find(item => item.message?.id === messageId)
  return timelineWindow.value?.goTo(entry?.key ?? `message:${messageId}`) ?? Promise.resolve(false)
}
function goToDeepSubmission(submissionId: string): Promise<boolean> {
  return timelineWindow.value?.goTo(`deep:${submissionId}`) ?? Promise.resolve(false)
}
defineExpose({ goToMessage, goToDeepSubmission })
const mediaUrls = reactive<Record<string, string>>({})
const mediaTexts = reactive<Record<string, string>>({})
const mediaLoading = reactive<Record<string, boolean>>({})
const mediaLoadErrors = reactive<Record<string, boolean>>({})
const activatedFileIds = reactive(new Set<string>())
const mediaRequests = new Map<string, AbortController>()
const mediaSizes = new Map<string, number>()
const nearbyFileIds = new Set<string>()
const previewOpen = ref(false)
const previewFile = ref<MessengerFile | null>(null)
const speechAvailableAgentIds = ref<Set<number>>(new Set())
const speechLoadingMessageId = ref<string | null>(null)
const speechPlayingMessageId = ref<string | null>(null)
const speechBuffers = new Map<string, AudioBuffer>()
let generation = 0
let mediaScopeKey = ''
let speechContext: AudioContext | null = null
let speechSource: AudioBufferSourceNode | null = null
let speechScopeGeneration = 0
let speechRequestGeneration = 0
let timelineResizeObserver: ResizeObserver | null = null
let messageVisibilityObserver: IntersectionObserver | null = null
let attachmentVisibilityObserver: IntersectionObserver | null = null
const visibleMessageIds = new Set<string>()
const audioFilenamePattern = /\.(?:aac|flac|m4a|mp3|oga|ogg|opus|wav|weba)$/i
const imageFilenamePattern = /\.(?:avif|bmp|gif|ico|jpe?g|png|webp)$/i
const htmlFilenamePattern = /\.x?html?$/i
const pdfFilenamePattern = /\.pdf$/i
const videoFilenamePattern = /\.(?:m4v|mkv|mov|mp4|ogv|webm)$/i
const messagesByExternalId = computed(() => new Map(props.messages.map(message => [message.external_id, message])))
const activityByMessageId = computed(() => new Map(
  props.activity
    .filter(item => item.response_message_id)
    .map(item => [item.response_message_id as string, item]),
))
const activityByRoundId = computed(() => new Map(props.activity.map(item => [item.id, item])))
const roundIdByMessageId = computed(() => {
  const result = new Map<string, string>()
  for (const activity of props.activity) {
    for (const messageId of activity.message_ids ?? []) {
      if (!result.has(messageId)) result.set(messageId, activity.id)
    }
    if (activity.response_message_id) result.set(activity.response_message_id, activity.id)
  }
  return result
})
const showLiveBubble = computed(() => shouldShowLiveConversationRound(
  props.liveRound,
  props.roomId,
  props.activity,
  props.messages,
))
const showEphemeralBubble = computed(() => showLiveBubble.value || props.pendingTranscriptions.length > 0)
// Parsing historic message content must not be repeated for every live fragment.
const messageTexts = computed(() => new Map(props.messages.map(message => [message.id, displayMessageText(message, t)])))
const liveRoundIdentity = computed(() => props.liveRound?.room_id === props.roomId ? props.liveRound.round_id : null)
const historicEntries = computed(() => withDeepTimelineReplies(conversationTimelineEntries(
  props.roomId,
  props.messages,
  props.activity,
  null,
  props.pendingTranscriptions,
), props.deepSubmissions))
const timelineEntries = computed(() => {
  const liveKey = liveRoundIdentity.value ? `response:${liveRoundIdentity.value}` : null
  const showLive = showLiveBubble.value
  const entries = historicEntries.value.filter(entry => !showLive || !liveKey || entry.key !== liveKey || entry.message)
  if (showLive && liveKey) entries.splice(
    entries.findIndex(entry => !entry.message) < 0 ? entries.length : entries.findIndex(entry => !entry.message),
    0, { key: liveKey, message: null, liveRound: null, pendingTranscription: null },
  )
  return entries.map(entry => {
    const message = entry.message
    const isLive = entry.key === liveKey && (Boolean(message) || showLive)
    const activity = isLive
      ? activityByRoundId.value.get(liveRoundIdentity.value!)
      : message
        ? activityByMessageId.value.get(message.id)
        : entry.activity
    const pendingTranscription = entry.pendingTranscription
    const showAgent = Boolean(isLive || activity || entry.deep)
    return {
      ...entry,
      isLive,
      deepActive: !message && Boolean(entry.deep && ['queued', 'running', 'steering'].includes(entry.deep.state)),
      // The history stays stable across fragments. Only a rendered live bubble
      // reads the changing snapshot, including its terminal durable handoff.
      get liveRound() {
        const round = isLive ? props.liveRound : null
        return round && message ? { ...round, active: false } : round
      },
      isMine: message?.is_mine ?? pendingTranscription?.is_mine ?? false,
      senderName: message?.sender?.display_name || pendingTranscription?.sender?.display_name || (showAgent ? props.agentName : t('chat.message')),
      senderAgentId: props.showAgentAvatars
        ? message?.sender?.agent_id ?? pendingTranscription?.sender?.agent_id ?? (showAgent ? props.agentId : null)
        : null,
      avatarUrl: message?.sender?.avatar_url ?? pendingTranscription?.sender?.avatar_url,
      senderUserId: message?.sender?.galaris_user_id ?? pendingTranscription?.sender?.galaris_user_id,
      activity,
      copyRoundId: message ? roundIdByMessageId.value.get(message.id) : undefined,
      createdAt: message?.created_at ?? pendingTranscription?.started_at ?? entry.deepInputCreatedAt ?? null,
      get text() {
        return message ? messageTexts.value.get(message.id) ?? ''
          : visibleMessageText(conversationTimelineEntryText({ ...entry, liveRound: isLive ? props.liveRound : null }))
      },
    }
  })
})
const timelineRenderKey = computed(() => conversationTimelineRenderKey(
  props.roomId,
  timelineEntries.value,
))
const previewIsImmersive = computed(() => Boolean(
  previewFile.value
  && (
    isImageFile(previewFile.value)
    || isHtmlFile(previewFile.value)
    || isPdfFile(previewFile.value)
    || isVideoFile(previewFile.value)
  ),
))

watch(timelineRenderKey, () => emit('blockRendered'), { flush: 'post', immediate: true })

function emitNewestVisibleMessage(): void {
  const message = [...props.messages].reverse().find(item => visibleMessageIds.has(item.id))
  if (message) emit('messageVisible', message.id)
}

function observeMessageVisibility(): void {
  messageVisibilityObserver?.disconnect()
  visibleMessageIds.clear()
  messageVisibilityObserver = new IntersectionObserver(entries => {
    for (const entry of entries) {
      const messageId = (entry.target as HTMLElement).dataset.messageId
      if (!messageId) continue
      const enoughVisible = entry.isIntersecting && entry.intersectionRect.height >= Math.min(
        80,
        entry.boundingClientRect.height * 0.25,
      )
      if (enoughVisible) visibleMessageIds.add(messageId)
      else visibleMessageIds.delete(messageId)
    }
    emitNewestVisibleMessage()
  }, { threshold: [0, 0.25, 0.5] })
  for (const element of timelineElement.value?.querySelectorAll<HTMLElement>('[data-message-id]') ?? []) {
    messageVisibilityObserver.observe(element)
  }
}

function onWindowRendered(): void {
  observeMessageVisibility()
  observeAttachmentVisibility()
}

// A streamed row keeps its render key when the saved message takes over, but its
// durable ID must start participating in visibility and read acknowledgements.
const messageVisibilityKey = computed(() => props.messages.map(message => message.id).join('\0'))
watch([timelineRenderKey, messageVisibilityKey], async () => {
  await nextTick()
  observeMessageVisibility()
}, { flush: 'post' })

function repliedMessage(externalId: string): MessengerMessage | undefined {
  const message = messagesByExternalId.value.get(externalId)
  return message ? { ...message, text: displayMessageText(message, t) } : undefined
}
async function reassignMessageTopic(
  message: MessengerMessage,
  topicId: string,
  scope: TopicAssignmentChangeScope,
): Promise<number> {
  const result = await chatService.updateMessageTopic(props.roomId, message.id, topicId, scope)
  emit('topicChanged', {
    message_id: message.id,
    previous_topic_id: message.topic_id,
    topic_id: topicId,
    scope,
  })
  return result.updated_messages
}
const fileRequest = ref<{ messageId: string; uri: string } | null>(null)
function requestFilePreview(messageId: string, uri: string): void {
  fileRequest.value = { messageId, uri }
}

function hasPreviewableReference(text: string): boolean {
  return /[a-z][a-z0-9+.-]*:\/\//i.test(text)
}
function canReadMessage(message: MessengerMessage): boolean {
  const text = message.text.trim()
  const sender = message.sender
  const speakerAgentId = sender?.agent_id
  return sender?.is_ai === true
    && speakerAgentId !== null
    && speakerAgentId !== undefined
    && speechAvailableAgentIds.value.has(speakerAgentId)
    && text.length > 0
    && text.length <= 10_000
}
async function unlockMessageSpeech(): Promise<AudioContext> {
  if (!speechContext || speechContext.state === 'closed') {
    speechContext = new AudioContext()
  }
  if (speechContext.state === 'suspended') await speechContext.resume()
  if (speechContext.state !== 'running') throw new Error('Audio output is unavailable')
  return speechContext
}
function stopMessageSpeech(): void {
  if (speechSource) {
    speechSource.onended = null
    try {
      speechSource.stop()
    } catch {
      // The source may already have reached its natural end.
    }
    speechSource.disconnect()
    speechSource = null
  }
  speechPlayingMessageId.value = null
}
function clearMessageSpeech(): void {
  speechRequestGeneration += 1
  speechLoadingMessageId.value = null
  stopMessageSpeech()
  speechBuffers.clear()
}
function playMessageSpeech(
  messageId: string,
  buffer: AudioBuffer,
  context: AudioContext,
): void {
  stopMessageSpeech()
  const source = context.createBufferSource()
  source.buffer = buffer
  source.connect(context.destination)
  speechSource = source
  speechPlayingMessageId.value = messageId
  source.onended = () => {
    if (speechSource === source) stopMessageSpeech()
  }
  try {
    source.start()
  } catch (error) {
    stopMessageSpeech()
    throw error
  }
}
async function audioContextForMessageSpeech(): Promise<AudioContext | null> {
  try {
    return await unlockMessageSpeech()
  } catch {
    $q.notify({ type: 'negative', message: t('chat.readMessageError') })
    return null
  }
}
async function toggleMessageSpeech(message: MessengerMessage): Promise<void> {
  if (speechPlayingMessageId.value === message.id) {
    stopMessageSpeech()
    return
  }
  const context = await audioContextForMessageSpeech()
  if (!context) return
  const cachedBuffer = speechBuffers.get(message.id)
  if (cachedBuffer) {
    playMessageSpeech(message.id, cachedBuffer, context)
    return
  }
  if (speechLoadingMessageId.value === message.id) return
  const scopeGeneration = speechScopeGeneration
  const requestGeneration = ++speechRequestGeneration
  speechLoadingMessageId.value = message.id
  try {
    const blob = await chatService.messageSpeechBlob(
      props.roomId,
      message.id,
      locale.value,
      props.viewerAgentId,
    )
    if (
      scopeGeneration !== speechScopeGeneration
      || requestGeneration !== speechRequestGeneration
    ) return
    const buffer = await context.decodeAudioData(await blob.arrayBuffer())
    if (
      scopeGeneration !== speechScopeGeneration
      || requestGeneration !== speechRequestGeneration
    ) return
    speechBuffers.set(message.id, buffer)
    playMessageSpeech(message.id, buffer, context)
  } catch {
    if (
      scopeGeneration === speechScopeGeneration
      && requestGeneration === speechRequestGeneration
    ) $q.notify({ type: 'negative', message: t('chat.readMessageError') })
  } finally {
    if (requestGeneration === speechRequestGeneration) speechLoadingMessageId.value = null
  }
}
async function loadMessageSpeechStatus(): Promise<void> {
  const currentGeneration = ++speechScopeGeneration
  clearMessageSpeech()
  speechAvailableAgentIds.value = new Set()
  try {
    const result = await chatService.messageSpeechStatus(props.roomId, props.viewerAgentId)
    if (currentGeneration === speechScopeGeneration) {
      speechAvailableAgentIds.value = new Set(result.available_agent_ids)
    }
  } catch {
    // A missing or inaccessible voice simply leaves the optional action hidden.
  }
}
function isAudioFile(file: MessengerFile): boolean {
  const mimeType = file.mime_type.toLowerCase()
  return file.kind === 'audio'
    || mimeType.startsWith('audio/')
    || ['application/ogg', 'application/x-ogg'].includes(mimeType)
    || audioFilenamePattern.test(file.name)
}
function isModel3dFile(file: MessengerFile): boolean {
  return model3dFormat(file.mime_type, file.name) !== null
}
function modelSource(file: MessengerFile): Model3dSource {
  const roomId = props.roomId
  const viewerAgentId = props.viewerAgentId
  return {
    key: `${roomId}:${viewerAgentId ?? 'user'}:${file.id}:${file.name}`,
    name: file.name,
    mediaType: file.mime_type,
    size: file.size_bytes,
    load: () => chatService.attachmentBlob(roomId, file.id, viewerAgentId),
  }
}
function isImageFile(file: MessengerFile): boolean {
  return file.kind === 'image'
    || file.mime_type.toLowerCase().startsWith('image/')
    || imageFilenamePattern.test(file.name)
}
function isMarkdownFile(file: MessengerFile): boolean {
  return browserResourceKind(file.mime_type, file.name) === 'markdown'
}
function isTextFile(file: MessengerFile): boolean {
  return browserResourceKind(file.mime_type, file.name) === 'text'
}
function isHtmlFile(file: MessengerFile): boolean {
  const mimeType = file.mime_type.split(';', 1)[0]?.trim().toLowerCase() ?? ''
  return ['text/html', 'application/xhtml+xml'].includes(mimeType)
    || htmlFilenamePattern.test(file.name)
}
function isPdfFile(file: MessengerFile): boolean {
  return file.mime_type.toLowerCase() === 'application/pdf' || pdfFilenamePattern.test(file.name)
}
function isVideoFile(file: MessengerFile): boolean {
  return file.kind === 'video'
    || file.mime_type.toLowerCase().startsWith('video/')
    || videoFilenamePattern.test(file.name)
}
function isPreviewableFile(file: MessengerFile): boolean {
  return isAudioFile(file)
    || isImageFile(file)
    || isHtmlFile(file)
    || isPdfFile(file)
    || isVideoFile(file)
    || isTextFile(file)
}
function hasMediaText(fileId: string): boolean {
  return fileId in mediaTexts
}
function canOpenPreview(file: MessengerFile): boolean {
  if (isModel3dFile(file)) return true
  if (isTextFile(file)) return true
  if (isMarkdownFile(file)) return hasMediaText(file.id)
  return isImageFile(file) || isHtmlFile(file) || isPdfFile(file) || isVideoFile(file)
}
function openPreview(file: MessengerFile): void {
  if (!canOpenPreview(file)) return
  loadMedia([file])
  previewFile.value = file
  previewOpen.value = true
}
function storeMarkdownContent(fileId: string, content: string): void {
  mediaTexts[fileId] = content
  rememberMedia(fileId, content.length * 2)
}
function attachmentStandaloneHref(file: MessengerFile): string | undefined {
  if (isHtmlFile(file) || isImageFile(file) || isPdfFile(file) || isVideoFile(file)) {
    return mediaUrls[file.id]
  }
  return undefined
}
function attachmentAction(event: Event, file: MessengerFile): void {
  if (canOpenPreview(file)) {
    if (!(event instanceof MouseEvent) || !shouldOpenInline(event)) return
    event.preventDefault()
    openPreview(file)
    return
  }
  event.preventDefault()
  void download(file.id, file.name)
}
function retryMedia(file: MessengerFile): void {
  delete mediaLoadErrors[file.id]
  void loadMedia([file])
}
function formatTimestamp(value: string): string {
  return timestampFormatter.value.format(new Date(value))
}
async function copyRoundId(roundId: string | undefined): Promise<void> {
  if (!roundId) return
  try {
    await navigator.clipboard.writeText(roundId)
    $q.notify({ type: 'positive', icon: 'content_copy', message: t('chat.roundIdCopied'), timeout: 1600 })
  } catch {
    $q.notify({ type: 'negative', icon: 'error', message: t('chat.copyRoundIdError') })
  }
}
function clearMedia(): void {
  for (const request of mediaRequests.values()) request.abort()
  mediaRequests.clear()
  activatedFileIds.clear()
  mediaSizes.clear()
  nearbyFileIds.clear()
  for (const url of Object.values(mediaUrls)) URL.revokeObjectURL(url)
  for (const key of Object.keys(mediaUrls)) delete mediaUrls[key]
  for (const key of Object.keys(mediaTexts)) delete mediaTexts[key]
  for (const key of Object.keys(mediaLoading)) delete mediaLoading[key]
  for (const key of Object.keys(mediaLoadErrors)) delete mediaLoadErrors[key]
}

function touchMedia(fileId: string): void {
  const size = mediaSizes.get(fileId)
  if (size === undefined) return
  mediaSizes.delete(fileId)
  mediaSizes.set(fileId, size)
}

function trimMedia(): void {
  const protectedFiles = new Set(nearbyFileIds)
  if (previewOpen.value && previewFile.value) protectedFiles.add(previewFile.value.id)
  for (const element of timelineElement.value?.querySelectorAll<HTMLMediaElement>('audio, video') ?? []) {
    const fileId = element.closest<HTMLElement>('[data-attachment-id]')?.dataset.attachmentId
    if (fileId && !element.paused && !element.ended) protectedFiles.add(fileId)
  }
  let bytes = [...mediaSizes.values()].reduce((total, size) => total + size, 0)
  for (const [fileId, size] of mediaSizes) {
    if (bytes <= 32 * 1024 * 1024 && mediaSizes.size <= 32) break
    if (protectedFiles.has(fileId)) continue
    if (mediaUrls[fileId]) URL.revokeObjectURL(mediaUrls[fileId])
    delete mediaUrls[fileId]
    delete mediaTexts[fileId]
    activatedFileIds.delete(fileId)
    mediaSizes.delete(fileId)
    bytes -= size
  }
}

function rememberMedia(fileId: string, bytes: number): void {
  mediaSizes.delete(fileId)
  mediaSizes.set(fileId, bytes)
  trimMedia()
}

watch(previewOpen, open => { if (!open) trimMedia() })

function resetMedia(): void {
  generation += 1
  attachmentVisibilityObserver?.disconnect()
  clearMedia()
  previewOpen.value = false
  previewFile.value = null
}

let mediaSessionActive = true
const stopMediaSession = onReadSessionChanged(authenticated => {
  mediaSessionActive = authenticated
  resetMedia()
  if (authenticated) void nextTick(() => { if (timelineElement.value) observeAttachmentVisibility() })
})

function reconcileMedia(): void {
  const scopeKey = `${props.roomId}:${props.viewerAgentId ?? 'user'}`
  if (mediaScopeKey !== scopeKey) {
    resetMedia()
    mediaScopeKey = scopeKey
  }
  const visibleFileIds = new Set(
    props.messages.flatMap(message => message.files.map(file => file.id)),
  )
  for (const fileId of mediaSizes.keys()) if (!visibleFileIds.has(fileId)) mediaSizes.delete(fileId)
  for (const [fileId, request] of mediaRequests) {
    if (visibleFileIds.has(fileId)) continue
    request.abort()
    mediaRequests.delete(fileId)
    delete mediaLoading[fileId]
  }
  for (const fileId of activatedFileIds) {
    if (!visibleFileIds.has(fileId)) activatedFileIds.delete(fileId)
  }
  for (const [fileId, url] of Object.entries(mediaUrls)) {
    if (visibleFileIds.has(fileId)) continue
    URL.revokeObjectURL(url)
    delete mediaUrls[fileId]
  }
  for (const fileId of Object.keys(mediaTexts)) {
    if (!visibleFileIds.has(fileId)) delete mediaTexts[fileId]
  }
  for (const fileId of Object.keys(mediaLoadErrors)) {
    if (!visibleFileIds.has(fileId)) delete mediaLoadErrors[fileId]
  }
  if (previewFile.value && !visibleFileIds.has(previewFile.value.id)) {
    previewOpen.value = false
    previewFile.value = null
  }
}

function observeAttachmentVisibility(): void {
  attachmentVisibilityObserver?.disconnect()
  if (!mediaSessionActive) return
  const elements = [...timelineElement.value?.querySelectorAll<HTMLElement>('[data-attachment-id]') ?? []]
  const mountedFiles = new Set(elements.map(element => element.dataset.attachmentId))
  for (const fileId of nearbyFileIds) if (!mountedFiles.has(fileId)) nearbyFileIds.delete(fileId)
  for (const [fileId, request] of mediaRequests) {
    if (mountedFiles.has(fileId) || previewFile.value?.id === fileId) continue
    request.abort()
    mediaRequests.delete(fileId)
    delete mediaLoading[fileId]
    activatedFileIds.delete(fileId)
  }
  const currentGeneration = generation
  const files = new Map(props.messages.flatMap(message => message.files).map(file => [file.id, file]))
  const observer = new IntersectionObserver(entries => {
    if (generation !== currentGeneration || attachmentVisibilityObserver !== observer) return
    for (const entry of entries) {
      const file = files.get((entry.target as HTMLElement).dataset.attachmentId ?? '')
      if (!file) continue
      if (!entry.isIntersecting) {
        nearbyFileIds.delete(file.id)
        if (mediaUrls[file.id] || hasMediaText(file.id) || previewFile.value?.id === file.id) continue
        activatedFileIds.delete(file.id)
        mediaRequests.get(file.id)?.abort()
        mediaRequests.delete(file.id)
        delete mediaLoading[file.id]
        continue
      }
      nearbyFileIds.add(file.id)
      touchMedia(file.id)
      activatedFileIds.add(file.id)
      loadMedia([file])
    }
    trimMedia()
  }, { rootMargin: '160px' })
  attachmentVisibilityObserver = observer
  for (const element of elements) {
    observer.observe(element)
  }
}

function loadMedia(files: readonly MessengerFile[]): void {
  if (!mediaSessionActive) return
  const roomId = props.roomId
  const viewerAgentId = props.viewerAgentId
  const currentGeneration = generation
  for (const file of files) {
      if (
        !isPreviewableFile(file)
        || mediaUrls[file.id]
        || hasMediaText(file.id)
        || mediaLoading[file.id]
        || mediaLoadErrors[file.id]
      ) continue
      const request = new AbortController()
      mediaRequests.set(file.id, request)
      mediaLoading[file.id] = true
      const current = (): boolean => currentGeneration === generation
        && mediaRequests.get(file.id) === request && !request.signal.aborted
      void queuePreview(async () => {
        const blob = await chatService.attachmentBlob(roomId, file.id, viewerAgentId, request.signal)
        if (isTextFile(file)) {
          const text = await blob.text()
          if (!current()) return
          mediaTexts[file.id] = text
          rememberMedia(file.id, text.length * 2)
          return
        }
        if (!current()) return
        const objectUrl = await isolatedBrowserResourceUrl(blob, file.mime_type, file.name)
        if (!current()) {
          if (objectUrl.startsWith('blob:')) URL.revokeObjectURL(objectUrl)
          return
        }
        mediaUrls[file.id] = objectUrl
        rememberMedia(file.id, blob.size)
        delete mediaLoadErrors[file.id]
      }, request.signal).catch(() => {
        if (current()) mediaLoadErrors[file.id] = true
      }).finally(() => {
        if (!current()) return
        mediaRequests.delete(file.id)
        delete mediaLoading[file.id]
      })
  }
}

async function download(fileId: string, name: string): Promise<void> {
  try { await chatService.downloadFile(props.roomId, fileId, name, props.viewerAgentId) }
  catch (error) { $q.notify({ type: 'negative', message: apiErrorDetail(error) ?? t('chat.error') }) }
}

const mediaSignature = computed(() => props.messages
  .flatMap(message => message.files)
  .map(file => `${file.id}:${file.name}:${file.mime_type}:${file.kind}`)
  .join('|'))
watch(
  () => [props.roomId, props.viewerAgentId, mediaSignature.value] as const,
  async () => {
    reconcileMedia()
    const currentGeneration = generation
    await nextTick()
    if (currentGeneration === generation && timelineElement.value) observeAttachmentVisibility()
  },
  { immediate: true },
)
watch(
  () => props.messages.map(message => message.topic_id),
  topicIds => { void resolveTopicRefs(topicIds) },
  { immediate: true },
)
watch(
  () => props.liveRound?.topic_id ?? null,
  topicId => { void resolveTopicRefs([topicId]) },
  { immediate: true },
)
watch(
  () => [props.roomId, props.viewerAgentId] as const,
  () => void loadMessageSpeechStatus(),
  { immediate: true },
)
watch(
  () => props.messages.map(message => message.id),
  messageIds => {
    const visible = new Set(messageIds)
    if (speechPlayingMessageId.value && !visible.has(speechPlayingMessageId.value)) {
      stopMessageSpeech()
    }
    for (const messageId of speechBuffers.keys()) {
      if (visible.has(messageId)) continue
      speechBuffers.delete(messageId)
    }
  },
)
onMounted(() => {
  timelineResizeObserver = new ResizeObserver(() => emit('layoutChanged'))
  if (timelineElement.value) timelineResizeObserver.observe(timelineElement.value)
  observeMessageVisibility()
  observeAttachmentVisibility()
})
onBeforeUnmount(() => {
  stopMediaSession()
  timelineResizeObserver?.disconnect()
  timelineResizeObserver = null
  messageVisibilityObserver?.disconnect()
  messageVisibilityObserver = null
  visibleMessageIds.clear()
  attachmentVisibilityObserver?.disconnect()
  attachmentVisibilityObserver = null
  generation += 1
  speechScopeGeneration += 1
  clearMedia()
  clearMessageSpeech()
  if (speechContext && speechContext.state !== 'closed') {
    void speechContext.close()
  }
  speechContext = null
})
</script>
<style scoped>
.model3d-attachment { display: block; width: 260px; max-width: 100%; height: 180px; overflow: hidden; border-radius: 8px; }
/* Keep narrow panels compact; percentage spacing grows with the chat, not the viewport. */
.message-timeline { box-sizing: border-box; width: 100%; min-width: 0; min-height: 100%; padding: clamp(14px, calc(1% + 10px), 18px) clamp(5px, calc(2.5% - 11px), 20px) clamp(24px, calc(1% + 20px), 28px); overflow-x: hidden; color: var(--chat-text, #252b36); background: var(--chat-page-bg, #f1f3f6); }
.conversation-loading-state,.conversation-empty-state { display: flex; min-height: min(320px, 48vh); align-items: center; justify-content: center; }
.conversation-loading-state { flex-direction: column; gap: 13px; color: var(--chat-text-secondary, #596274); }
.conversation-loading-bubble { position: relative; display: flex; width: 62px; height: 40px; align-items: center; justify-content: center; gap: 5px; background: var(--chat-surface-raised, #fff); border: 1px solid color-mix(in srgb, var(--q-primary) 26%, var(--chat-border, rgba(53, 69, 94, .14))); border-radius: 18px 18px 18px 6px; box-shadow: 0 5px 18px color-mix(in srgb, var(--q-primary) 12%, transparent); }
.conversation-loading-bubble span { width: 7px; height: 7px; background: var(--q-primary); border-radius: 50%; animation: conversation-loading-dot 1.2s ease-in-out infinite; }
.conversation-loading-bubble span:nth-child(2) { animation-delay: .14s; }
.conversation-loading-bubble span:nth-child(3) { animation-delay: .28s; }
.conversation-loading-label { font-size: .82rem; font-weight: 600; letter-spacing: .01em; }
@keyframes conversation-loading-dot { 0%,60%,100% { opacity: .38; transform: translateY(0); } 30% { opacity: 1; transform: translateY(-5px); } }
.message-row { box-sizing: border-box; display: flex; width: 100%; min-width: 0; max-width: 100%; align-items: flex-start; gap: clamp(4px, calc(1% - 2.4px), 9px); margin: 0 0 16px; padding-right: clamp(8px, calc(15% - 88px), calc(6% + 20px)); }
.message-row--sent { flex-direction: row-reverse; padding-right: 0; padding-left: clamp(8px, calc(15% - 88px), calc(6% + 20px)); }
.message-row--live { align-items: flex-start; }
.message-avatar { flex: 0 0 auto; margin-top: 16px; }
.message-stack { display: flex; flex: 1 1 0; width: auto; min-width: 0; max-width: none; flex-direction: column; }
.message-row--sent .message-stack { align-items: flex-end; }
.message-meta { display: flex; width: auto; min-width: 0; max-width: 100%; min-height: 15px; align-items: center; flex-wrap: wrap; gap: 4px; margin: 0 5px 3px; color: var(--chat-text-secondary, #596274); font-size: .68rem; font-weight: 500; line-height: 1.2; }
.message-row--sent .message-meta { justify-content: flex-end; }
.message-sender { max-width: 180px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 650; }
.message-round-copy { display: inline-flex; min-width: 0; align-items: center; gap: 4px; padding: 0; color: inherit; font: inherit; line-height: inherit; text-align: inherit; background: transparent; border: 0; cursor: default; }
.message-round-copy:hover:not(:disabled),.message-round-copy:focus-visible:not(:disabled) { color: var(--q-primary); text-decoration: underline; text-underline-offset: 2px; }
.message-round-copy:focus-visible { border-radius: 3px; outline: 2px solid color-mix(in srgb, var(--q-primary) 45%, transparent); outline-offset: 2px; }
.message-round-copy:disabled { cursor: default; }
.message-bubble { box-sizing: border-box; width: 100%; min-width: 42px; max-width: 100%; padding: 8px 11px; overflow: hidden; color: var(--chat-text, #20242c); background: var(--chat-surface-raised, #fff); border: 1px solid var(--chat-received-border, rgba(86, 105, 137, .2)); border-radius: 0 13px 13px 13px; box-shadow: 0 2px 9px var(--chat-shadow, rgba(31, 45, 61, .07)); }
.message-bubble--live { min-width: 66px; }
.message-row--sent .message-bubble { background: var(--chat-surface-sent, #e6efff); border-radius: 13px 0 13px 13px; border-color: color-mix(in srgb, var(--q-primary) 42%, var(--chat-border, transparent)); }
.message-row:not(.message-row--sent) :deep(.execution-trace) { border-radius: 0 10px 0 0; }
.message-row--sent :deep(.execution-trace) { border-radius: 10px 0 0 0; }
.message-body { position: relative; min-width: 0; max-width: 100%; }
.message-text,.message-body :deep(.deep-response) { overflow-wrap: anywhere; font-size: calc(1em + 1pt); }
.reply-preview { max-width: 420px; border-left: 2px solid currentColor; padding-left: 5px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.message-actions { display: inline-flex; align-items: center; gap: 2px; margin: -2px 0 -2px auto; }
.message-action { min-height: 15px; padding: 0 2px; color: var(--chat-text-secondary, #596274); font-size: .67rem; font-weight: 600; line-height: 1; opacity: 1; }
.message-action:hover,.message-action:focus-visible { color: var(--q-primary); }
.message-action :deep(.q-icon) { margin-left: 3px; font-size: 11px; }
.attachment { min-width: 0; }
.attachment-actions { display: flex; min-width: 0; align-items: center; gap: 2px; }
.attachment-actions :deep(.q-btn:first-child) { flex: 0 1 auto; min-width: 0; max-width: 100%; }
.attachment-actions :deep(.q-btn:first-child .q-btn__content) { min-width: 0; flex-wrap: nowrap; }
.attachment-actions :deep(.q-btn:first-child .block) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.audio-note { display: block; width: min(420px, 100%); max-width: 100%; }
.image-preview-button { display: block; max-width: 100%; padding: 0; background: transparent; border: 0; border-radius: 8px; cursor: zoom-in; }
.image-preview-button:focus-visible { outline: 2px solid var(--q-primary); outline-offset: 2px; }
.image-preview { display: block; width: auto; max-width: 100%; height: auto; object-fit: contain; background: var(--chat-surface-soft, #0000000a); border-radius: 8px; }
.video-player { display: block; width: auto; max-width: 100%; max-height: min(520px, 62vh); background: #000; border-radius: 8px; }
.pdf-reader { display: block; width: 100%; height: min(520px, 62vh); min-height: 320px; background: var(--chat-surface-raised, #fff); border: 1px solid var(--chat-border, rgba(53, 69, 94, .14)); border-radius: 8px; }
.attachment-preview-image { display: block; width: auto; max-width: none; height: auto; max-height: none; margin: 0 auto; object-fit: contain; }
.attachment-preview-image.attachment-preview-content--fit { max-width: 100vw; max-height: var(--galaris-preview-height, 100dvh); }
.attachment-preview-video { display: block; width: auto; max-width: none; height: auto; max-height: none; margin: 0 auto; background: #000; }
.attachment-preview-video.attachment-preview-content--fit { max-width: 100vw; max-height: var(--galaris-preview-height, 100dvh); }
.attachment-preview-html,.attachment-preview-pdf { display: block; width: 1280px; height: 800px; background: var(--chat-surface-raised, #fff); border: 0; }
.attachment-preview-html.attachment-preview-content--fit,.attachment-preview-pdf.attachment-preview-content--fit { width: 100vw; height: var(--galaris-preview-height, 100dvh); }

@media (prefers-reduced-motion: reduce) {
  .conversation-loading-bubble span { animation: none; opacity: .75; }
}
</style>
