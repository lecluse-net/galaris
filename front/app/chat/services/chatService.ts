import { api, apiErrorDetail, AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { createSessionReadCache, invalidateSessionReads, saveBlobAsResource } from '@/core/util/facade'
import { agentDialogueService } from '@/app/agent/facade'
import type { DocumentFocus } from '@/core/util'
import type { DraftContent, DraftFile, DraftSnapshot, DraftSend } from '../drafts'
import type { ChatParticipant, MessengerInteraction } from '../types'
import type { McpTable } from '../mcpApps'
import { isAxiosError } from 'axios'
import type { CodeWorkspace } from '../code/types'
import type { ComposerTextFormat, DeepEvent, DeepRoom, RealtimeRuntimeEvent } from '../types'
import type { ChatEditorContext, ActiveCall, ChatCommandCatalog, ChatIdentityMapping, ChatInboxSummary, ChatViewerAgent, ConversationActivityPage, ConversationActivityDetail, ConversationDocumentDetail, ConversationDocumentList, ConversationDocumentReference, ConversationDocumentUpdate, ConversationProcessList, ConversationWorkTree, DictationResult, FrequentEmojiList, MessagePage, MessageResourcePreview, MessageSpeechStatus, MessageTopicChangeScope, MessageTopicUpdateResult, MessengerMessage, MessengerRoom, MessengerStatus, Page, PushConfiguration, PushSubscriptionPayload, PushSubscriptionRead, ReasoningEffort, RecipientCatalog, VoiceCallStatus, WebRtcIceCandidate } from '../types'

const base = '/chat'

// Navigation, preferences and the chat page may all open in the same session.
// Share only concurrent reads. Reopening must pick up changed server settings.
const statusReads = createSessionReadCache<MessengerStatus>({
  sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration,
  group: 'chat-status', maxAgeMs: 0, maxEntries: 1,
})

function messageContext(editor: ChatEditorContext | null, documentId: string | null, focus: DocumentFocus | null): ChatEditorContext | null {
  return editor ?? (documentId ? {
    object_uri: 'document://' + documentId,
    context_text: focus ? JSON.stringify(focus) : undefined,
  } : null)
}
const previewReads = createSessionReadCache<MessageResourcePreview[]>({
  sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration,
  group: 'chat-preview-metadata', maxAgeMs: 30_000, maxEntries: 128,
  maxBytes: 4 * 1024 * 1024, size: items => JSON.stringify(items).length * 2,
})
const previewImages = createSessionReadCache<Blob>({
  sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration,
  group: 'chat-preview-images', maxAgeMs: 30_000, maxEntries: 64,
  maxBytes: 16 * 1024 * 1024, size: blob => blob.size,
})

export class DictationNotConfiguredError extends Error {
  constructor() {
    super('Voice transcription is not configured')
    this.name = 'DictationNotConfiguredError'
  }
}

function draftFileUnavailable(error: unknown): boolean {
  return isAxiosError<{ detail?: { code?: string } }>(error)
    && error.response?.status === 409 && error.response.data.detail?.code === 'draft_file_unavailable'
}

export function deepModeFromConflict(error: unknown): boolean | undefined {
  if (!isAxiosError<{ detail?: { code?: string; deep_enabled?: boolean } }>(error) || error.response?.status !== 409) return
  const detail = error.response.data?.detail
  if (detail?.code === 'chat_mode_changed' && typeof detail.deep_enabled === 'boolean') return detail.deep_enabled
}

export function chatErrorDetail(error: unknown, t: (key: string) => string): string {
  if (isAxiosError<{ code?: string }>(error) && error.response?.status === 409) {
    switch (error.response.data?.code) {
      case 'chat_low_model_unavailable': return t('chat.sendErrors.lowModel')
      case 'chat_standard_model_unavailable': return t('chat.sendErrors.standardModel')
      case 'chat_high_model_unavailable': return t('chat.sendErrors.highModel')
      case 'chat_profile_unavailable': return t('chat.sendErrors.profile')
      case 'chat_deep_model_unavailable': return t('chat.sendErrors.deep')
      case 'chat_work_model_unavailable': return t('chat.sendErrors.work')
      case 'chat_image_input_unavailable': return t('chat.sendErrors.image')
      case 'chat_channel_disabled': return t('chat.sendErrors.channel')
      case 'chat_attachment_storage_unavailable': return t('chat.sendErrors.storage')
    }
  }
  return apiErrorDetail(error) ?? t('chat.error')
}

async function followLines<T>(url: string, params: Record<string, number | null>, signal: AbortSignal,
  receive: (value: T) => void): Promise<void> {
  const response = await api.get<ReadableStream<BufferSource>>(url, {
    adapter: 'fetch', responseType: 'stream', params, headers: { Accept: 'application/x-ndjson' }, signal,
  })
  const reader = response.data.pipeThrough(new TextDecoderStream()).getReader()
  let remaining = ''
  try {
    while (!signal.aborted) {
      const { done, value } = await reader.read()
      if (done) break
      const lines = (remaining + value).split('\n')
      remaining = lines.pop() ?? ''
      for (const line of lines) if (line.trim()) receive(JSON.parse(line))
    }
    // Older servers return one JSON page without a terminating newline.
    if (!signal.aborted && remaining.trim()) receive(JSON.parse(remaining))
  } finally {
    await reader.cancel()
  }
}

export const chatService = {
  async deepRoom(roomId: string, signal: AbortSignal): Promise<DeepRoom> {
    return (await api.get<DeepRoom>(`${base}/rooms/${roomId}/deep`, { signal })).data
  },
  async deepEvents(roomId: string, submissionId: string, after: number, signal: AbortSignal): Promise<DeepEvent[]> {
    return (await api.get<DeepEvent[]>(`${base}/rooms/${roomId}/deep/${submissionId}/events`, { params: { after, limit: 500 }, signal })).data
  },
  async followDeepEvents(roomId: string, submissionId: string, after: number, signal: AbortSignal,
    receive: (events: DeepEvent[]) => void): Promise<void> {
    return followLines(`${base}/rooms/${roomId}/deep/${submissionId}/events`, { after }, signal, receive)
  },
  async followRound(roomId: string, roundId: string, agentId: number | null, signal: AbortSignal,
    receive: (data: NonNullable<RealtimeRuntimeEvent['data']>) => void): Promise<void> {
    return followLines(`${base}/rooms/${roomId}/activity/${roundId}/stream`, { agent_id: agentId }, signal, receive)
  },
  async stopDeep(roomId: string, submissionId: string): Promise<void> {
    await api.post(`${base}/rooms/${roomId}/deep/${submissionId}/stop`)
  },
  async openMcpApp(roomId: string, messageId: string, id: string, signal: AbortSignal): Promise<string> {
    return (await api.get<{ html: string }>(
      base + '/rooms/' + roomId + '/messages/' + messageId + '/mcp-apps/' + id, { signal },
    )).data.html
  },
  async filterMcpApp(roomId: string, messageId: string, id: string, args: Record<string, unknown>, signal: AbortSignal): Promise<McpTable> {
    return (await api.post<McpTable>(
      base + '/rooms/' + roomId + '/messages/' + messageId + '/mcp-apps/' + id, { arguments: args }, { signal },
    )).data
  },
  async discardDraftFile(room: string, key: string): Promise<void> { await api.delete(`${base}/rooms/${room}/draft/files/${key}`) },
  async draft(room: string): Promise<DraftSnapshot> { return (await api.get<DraftSnapshot>(`${base}/rooms/${room}/draft`)).data },
  async saveDraft(room: string, revision: number, mutationKey: string, content: DraftContent | null): Promise<DraftSnapshot> { return (await api.put<DraftSnapshot>(`${base}/rooms/${room}/draft`, { expected_revision: revision, mutation_key: mutationKey, content })).data },
  async uploadDraftFile(room: string, key: string, file: File): Promise<DraftFile> { const form = new FormData(); form.append('file', file); return (await api.post<DraftFile>(`${base}/rooms/${room}/draft/files/${key}`, form)).data },
  async objectConversation(objectUri: string): Promise<string | null> {
    return (await api.get<{ room_id: string | null }>(`${base}/objects/${encodeURIComponent(objectUri)}/conversation`)).data.room_id
  },
  async setObjectConversation(objectUri: string, roomId: string | null): Promise<void> {
    await api.put(`${base}/objects/${encodeURIComponent(objectUri)}/conversation`, { room_id: roomId })
  },
  async renameAttachment(roomId: string, fileId: string, name: string): Promise<void> {
    await api.patch(`${base}/rooms/${roomId}/files/${fileId}`, { name })
    invalidateSessionReads('chat-preview-metadata')
  },
  async interaction(roomId: string, interactionId: string): Promise<MessengerInteraction> { return (await api.get<MessengerInteraction>(`${base}/rooms/${roomId}/interactions/${interactionId}`)).data },
  async answerInteraction(roomId: string, interactionId: string, optionId: string): Promise<MessengerInteraction> { return (await api.post<MessengerInteraction>(`${base}/rooms/${roomId}/interactions/${interactionId}/answer`, { option_id: optionId })).data },
  status(): Promise<MessengerStatus> {
    return statusReads.read('current', async signal => (await api.get<MessengerStatus>(`${base}/status`, { signal })).data)
  },
  invalidateStatus(): void { invalidateSessionReads('chat-status') },
  async inbox(): Promise<ChatInboxSummary> { return (await api.get<ChatInboxSummary>(`${base}/inbox`)).data },
  async pushConfiguration(): Promise<PushConfiguration> { return (await api.get<PushConfiguration>(`${base}/push/configuration`)).data },
  async registerPushSubscription(subscription: PushSubscriptionPayload): Promise<PushSubscriptionRead> { return (await api.post<PushSubscriptionRead>(`${base}/push/subscriptions`, subscription)).data },
  async deletePushSubscription(endpoint: string): Promise<void> { await api.delete(`${base}/push/subscriptions`, { data: { endpoint } }) },
  async frequentEmojis(): Promise<FrequentEmojiList> { return (await api.get<FrequentEmojiList>(`${base}/emojis/frequent`)).data },
  async recordEmojiUse(emoji: string): Promise<FrequentEmojiList> { return (await api.post<FrequentEmojiList>(`${base}/emojis/usage`, { emoji })).data },
  async identityMappings(): Promise<ChatIdentityMapping[]> { return (await api.get<ChatIdentityMapping[]>(`${base}/identities`)).data },
  async setIdentityMapping(toolId: number, externalId: string): Promise<ChatIdentityMapping> { return (await api.put<ChatIdentityMapping>(`${base}/identities/${toolId}`, { external_id: externalId })).data },
  async clearIdentityMapping(toolId: number): Promise<void> { await api.delete(`${base}/identities/${toolId}`) },
  async viewerAgents(): Promise<ChatViewerAgent[]> { return (await api.get<ChatViewerAgent[]>(`${base}/viewer-agents`)).data },
  async recipients(search = '', objectUri: string | null = null, signal?: AbortSignal): Promise<RecipientCatalog> {
    return (await api.get<RecipientCatalog>(`${base}/recipients`, {
      params: { search, ...(objectUri ? { object_uri: objectUri } : {}) }, signal,
    })).data
  },
  recipientPage: agentDialogueService.page,
  agentAvatarBlob: agentDialogueService.avatarBlob,
  async rooms(page = 1, pageSize = 50, search = '', agentId: number | null = null, includeExternal = false, includeArchived = false, recentDays: number | null = null, objectUri: string | null = null, unreadOnly = false, participant?: string): Promise<Page<MessengerRoom>> { return (await api.get<Page<MessengerRoom>>(`${base}/rooms`, { params: { page, page_size: pageSize, search, agent_id: agentId, include_external: includeExternal, include_archived: includeArchived, ...(recentDays === null ? {} : { recent_days: recentDays }), ...(objectUri ? { object_uri: objectUri } : {}), ...(unreadOnly ? { unread_only: true } : {}), ...(participant ? { participant } : {}) } })).data },
  async participants(search: string, viewerAgentId: number | null, signal: AbortSignal): Promise<ChatParticipant[]> {
    return (await api.get<ChatParticipant[]>(`${base}/rooms/participants`, {
      params: { search, agent_id: viewerAgentId }, signal,
    })).data
  },
  async activeAgentIds(signal: AbortSignal): Promise<number[]> {
    return (await api.get<number[]>(`${base}/rooms/active-agents`, { signal })).data
  },
  async room(roomId: string, agentId: number | null = null, objectUri: string | null = null): Promise<MessengerRoom> { return (await api.get<MessengerRoom>(`${base}/rooms/${roomId}`, { params: { agent_id: agentId, ...(objectUri ? { object_uri: objectUri } : {}) } })).data },
  async updateRoomPreferences(roomId: string, label: string, showLastMessage: boolean): Promise<MessengerRoom> { return (await api.patch<MessengerRoom>(`${base}/rooms/${roomId}`, { label, show_last_message: showLastMessage })).data },
  async setArchived(roomId: string, archived: boolean): Promise<MessengerRoom> { return (await api.patch<MessengerRoom>(`${base}/rooms/${roomId}/archive`, { archived })).data },
  async updateRoomTopic(roomId: string, topicId: string | null): Promise<MessengerRoom> { return (await api.patch<MessengerRoom>(`${base}/rooms/${roomId}/topic`, { topic_id: topicId })).data },
  async commands(roomId: string): Promise<ChatCommandCatalog> { return (await api.get<ChatCommandCatalog>(`${base}/rooms/${roomId}/commands`)).data },
  async createRoom(agentId: number, label: string, topicId: string | null, showLastMessage: boolean, objectUri: string | null = null): Promise<MessengerRoom> { return (await api.post<MessengerRoom>(`${base}/rooms`, { agent_id: agentId, label, topic_id: topicId, show_last_message: showLastMessage, ...(objectUri ? { object_uri: objectUri } : {}) })).data },
  async messages(roomId: string, page = 1, pageSize = 50, agentId: number | null = null, historyCursor: string | null = null, signal?: AbortSignal): Promise<MessagePage<MessengerMessage>> {
    return (await api.get<MessagePage<MessengerMessage>>(`${base}/rooms/${roomId}/messages`, {
      params: { page, page_size: pageSize, agent_id: agentId, history_cursor: historyCursor },
      signal,
    })).data
  },
  async messageSpeechStatus(roomId: string, agentId: number | null = null): Promise<MessageSpeechStatus> { return (await api.get<MessageSpeechStatus>(`${base}/rooms/${roomId}/speech/status`, { params: { agent_id: agentId } })).data },
  async messageSpeechBlob(roomId: string, messageId: string, language: string, agentId: number | null = null): Promise<Blob> { return (await api.post<Blob>(`${base}/rooms/${roomId}/messages/${messageId}/speech`, undefined, { params: { language, agent_id: agentId }, responseType: 'blob' })).data },
  async updateMessageTopic(roomId: string, messageId: string, topicId: string, scope: MessageTopicChangeScope): Promise<MessageTopicUpdateResult> { return (await api.patch<MessageTopicUpdateResult>(`${base}/rooms/${roomId}/messages/${messageId}/topic`, { topic_id: topicId, scope })).data },
  invalidateMessagePreviews(): void {
    invalidateSessionReads('chat-preview-metadata')
    invalidateSessionReads('chat-preview-images')
  },
  async messagePreviews(roomId: string, messageId: string, agentId: number | null = null, signal?: AbortSignal): Promise<MessageResourcePreview[]> {
    const key = JSON.stringify([roomId, messageId, agentId])
    const items = await previewReads.read(key, async sharedSignal => (await api.get<MessageResourcePreview[]>(`${base}/rooms/${roomId}/messages/${messageId}/previews`, { params: { agent_id: agentId }, signal: sharedSignal })).data, signal)
    return structuredClone(items)
  },
  async messageDirectoryRepository(roomId: string, messageId: string, uri: string): Promise<CodeWorkspace> { return (await api.post<CodeWorkspace>(`${base}/rooms/${roomId}/messages/${messageId}/previews/repository`, undefined, { params: { uri } })).data },
  async htmlThumbnail(roomId: string, messageId: string, index: number, agentId: number | null, signal: AbortSignal): Promise<Blob> {
    const response = await api.get<Blob>(`${base}/rooms/${roomId}/messages/${messageId}/previews/html/${index}`, {
      params: { agent_id: agentId }, responseType: 'blob', signal, timeout: 60_000,
    })
    if (response.data.type !== 'image/webp') throw new Error('Invalid HTML thumbnail')
    return response.data
  },
  async messagePreviewImageBlob(roomId: string, messageId: string, uri: string, agentId: number | null = null, signal?: AbortSignal, source: 'image' | 'content' = 'image', refreshMetadata = false): Promise<Blob> {
    return previewImages.read(JSON.stringify([roomId, messageId, agentId, uri, source]), async sharedSignal => {
      const blob = (await api.get<Blob>(`${base}/rooms/${roomId}/messages/${messageId}/previews/${source}`, { params: { uri, agent_id: agentId }, responseType: 'blob', signal: sharedSignal })).data
      // A generated capture can enrich its title/description. Invalidate once in
      // the shared transport so concurrent consumers still share that next read.
      if (refreshMetadata && blob.type.toLowerCase().startsWith('image/')) invalidateSessionReads('chat-preview-metadata', JSON.stringify([roomId, messageId, agentId]))
      return blob
    }, signal)
  },
  async messagePreviewContentBlob(roomId: string, messageId: string, uri: string, agentId: number | null = null, signal?: AbortSignal): Promise<Blob> { return (await api.get<Blob>(`${base}/rooms/${roomId}/messages/${messageId}/previews/content`, { params: { uri, agent_id: agentId }, responseType: 'blob', signal })).data },
  async activity(roomId: string, page = 1, pageSize = 50, agentId: number | null = null): Promise<ConversationActivityPage> { return (await api.get<ConversationActivityPage>(`${base}/rooms/${roomId}/activity`, { params: { page, page_size: pageSize, agent_id: agentId } })).data },
  async activityDetail(roomId: string, roundId: string, agentId: number | null = null): Promise<ConversationActivityDetail> { return (await api.get<ConversationActivityDetail>(`${base}/rooms/${roomId}/activity/${roundId}`, { params: { agent_id: agentId } })).data },
  async controlResponse(roomId: string, roundId: string, action: import('../types').ConversationControlAction, expectedAttempt: number): Promise<import('../types').ConversationControlResult> {
    return (await api.post<import('../types').ConversationControlResult>(`${base}/rooms/${roomId}/activity/${roundId}/control`, { action, expected_attempt: expectedAttempt })).data
  },
  async work_items(roomId: string, fromMessageId: string | null | undefined, page = 1, pageSize = 10, agentId: number | null = null): Promise<ConversationWorkTree> { return (await api.get<ConversationWorkTree>(`${base}/rooms/${roomId}/work`, { params: { from_message_id: fromMessageId, page, page_size: pageSize, agent_id: agentId } })).data },
  async documents(roomId: string, fromMessageId: string, page = 1, pageSize = 10, agentId: number | null = null): Promise<ConversationDocumentList> { return (await api.get<ConversationDocumentList>(`${base}/rooms/${roomId}/documents`, { params: { from_message_id: fromMessageId, page, page_size: pageSize, agent_id: agentId } })).data },
  async createDocument(roomId: string, title: string): Promise<ConversationDocumentReference> { return (await api.post<ConversationDocumentReference>(`${base}/rooms/${roomId}/documents`, { title })).data },
  async document(documentId: string, agentId: number): Promise<ConversationDocumentDetail> { return (await api.get<ConversationDocumentDetail>(`/memory/items/${documentId}`, { params: { agent_id: agentId } })).data },
  async updateDocument(documentId: string, agentId: number, data: ConversationDocumentUpdate): Promise<void> { await api.put(`/memory/items/${documentId}`, data, { headers: { 'X-Editorial-Profile-Version': '1' }, params: { actor_agent_id: agentId } }) },
  async processes(roomId: string, fromMessageId: string, page = 1, pageSize = 50, agentId: number | null = null): Promise<ConversationProcessList> { return (await api.get<ConversationProcessList>(`${base}/rooms/${roomId}/processes`, { params: { from_message_id: fromMessageId, page, page_size: pageSize, agent_id: agentId } })).data },
  async send(roomId: string, text: string, replyToMessageId: string | null = null, topicId: string | null = null, clientMessageId: string = crypto.randomUUID(), reasoningEffortOverride: ReasoningEffort | null = null, workRequested = false, displayedDocumentId: string | null = null, language = '', documentFocus: DocumentFocus | null = null, displayedRepositoryId: string | null = null, resourceUris: readonly string[] = [], draft?: DraftSend, editor: ChatEditorContext | null = null, textFormat?: ComposerTextFormat, expectedDeep?: boolean): Promise<MessengerMessage> {
    const generation = sessionGeneration()
    try {
      return (await api.post<MessengerMessage>(`${base}/rooms/${roomId}/messages`, { client_message_id: draft?.clientMessageId ?? clientMessageId, ...(draft ? { draft_revision: draft.revision, draft_file_keys: draft.fileKeys } : {}), text, ...(textFormat ? { text_format: textFormat } : {}), ...(expectedDeep === undefined ? {} : { expected_deep: expectedDeep }), language, ...(resourceUris.length ? { resource_uris: resourceUris } : {}), topic_id: topicId, reply_to_message_id: draft ? draft.replyToMessageId ?? replyToMessageId : replyToMessageId, reasoning_effort_override: reasoningEffortOverride, work_requested: workRequested, ...(displayedRepositoryId ? { displayed_repository_id: displayedRepositoryId } : {}), ...messageContext(editor, displayedDocumentId, documentFocus) })).data
    } catch (error) {
      if (!draft?.fallbackFiles?.length || !draftFileUnavailable(error) || generation !== sessionGeneration()) throw error
      return chatService.upload(roomId, draft.fallbackFiles, text, replyToMessageId, topicId, clientMessageId,
        reasoningEffortOverride, workRequested, displayedDocumentId, language, documentFocus, displayedRepositoryId,
        resourceUris, { ...draft, fileKeys: [], fallbackFiles: undefined }, editor, textFormat, expectedDeep)
    }
  },
  async transcribeDictation(roomId: string, audio: Blob, language: string): Promise<DictationResult> {
    const form = new FormData()
    const mimeType = audio.type.split(';', 1)[0] || 'audio/webm'
    const extension = mimeType === 'audio/ogg' ? 'ogg' : mimeType === 'audio/mp4' ? 'm4a' : 'webm'
    form.append('audio', audio, `dictation.${extension}`)
    form.append('language', language)
    try {
      return (await api.post<DictationResult>(`${base}/rooms/${roomId}/dictation`, form)).data
    } catch (error) {
      if (isAxiosError(error) && error.response?.status === 503) {
        throw new DictationNotConfiguredError()
      }
      throw error
    }
  },
  async upload(roomId: string, files: readonly File[], text = '', replyToMessageId: string | null = null, topicId: string | null = null, clientMessageId: string = crypto.randomUUID(), reasoningEffortOverride: ReasoningEffort | null = null, workRequested = false, displayedDocumentId: string | null = null, language = '', documentFocus: DocumentFocus | null = null, displayedRepositoryId: string | null = null, resourceUris: readonly string[] = [], draft?: DraftSend, editor: ChatEditorContext | null = null, textFormat?: ComposerTextFormat, expectedDeep?: boolean): Promise<MessengerMessage> {
    const generation = sessionGeneration()
    const form = new FormData()
    if (draft) { form.append('draft_revision', String(draft.revision)); for (const key of draft.fileKeys ?? []) form.append('draft_file_keys', key) }
    if (resourceUris.length) form.append('resource_uris', JSON.stringify(resourceUris))
    if (displayedRepositoryId) form.append('displayed_repository_id', displayedRepositoryId)
    for (const file of files) form.append('files', file)
    form.append('client_message_id', draft?.clientMessageId ?? clientMessageId)
    form.append('language', language)
    if (expectedDeep !== undefined) form.append('expected_deep', String(expectedDeep))
    if (textFormat) {
      // Multipart serialization can normalize line breaks in string fields.
      form.append('composer_text', JSON.stringify(text))
      form.append('text_format', textFormat)
    } else {
      form.append('text', text)
    }
    if (topicId) form.append('topic_id', topicId)
    const reply = draft?.replyToMessageId ?? replyToMessageId
    if (reply) form.append('reply_to_message_id', reply)
    if (reasoningEffortOverride) form.append('reasoning_effort_override', reasoningEffortOverride)
    if (workRequested) form.append('work_requested', 'true')
    const context = messageContext(editor, displayedDocumentId, documentFocus)
    if (context?.object_uri) form.append('object_uri', context.object_uri)
    if (context?.context_text) form.append('context_text', context.context_text)
    try {
      return (await api.post<MessengerMessage>(`${base}/rooms/${roomId}/attachments`, form)).data
    } catch (error) {
      if (!draft?.fallbackFiles?.length || !draftFileUnavailable(error) || generation !== sessionGeneration()) throw error
      return chatService.upload(roomId, draft.fallbackFiles, text, replyToMessageId, topicId, clientMessageId,
        reasoningEffortOverride, workRequested, displayedDocumentId, language, documentFocus, displayedRepositoryId,
        resourceUris, { ...draft, fileKeys: [], fallbackFiles: undefined }, editor, textFormat, expectedDeep)
    }
  },
  async markRead(roomId: string, messageId: string | null = null): Promise<void> { await api.post(`${base}/rooms/${roomId}/read`, { message_id: messageId }) },
  async setMuted(roomId: string, muted: boolean): Promise<void> { await api.post(`${base}/rooms/${roomId}/mute`, { muted }) },
  async attachmentBlob(roomId: string, fileId: string, agentId: number | null = null, signal?: AbortSignal): Promise<Blob> { return (await api.get<Blob>(`${base}/rooms/${roomId}/files/${fileId}`, { params: { agent_id: agentId }, responseType: 'blob', signal })).data },
  async downloadFile(roomId: string, fileId: string, name: string, agentId: number | null = null): Promise<void> {
    const blob = await this.attachmentBlob(roomId, fileId, agentId)
    saveBlobAsResource(blob, name)
  },
  async startCall(roomId: string, sdp: string, language: string): Promise<{ call_id: string; sdp: string; type: RTCSdpType }> { return (await api.post(`${base}/rooms/${roomId}/calls`, { sdp, type: 'offer', language })).data },
  // An active call may retain this callback across a development hot reload.
  async addCallCandidate(roomId: string, callId: string, candidate: WebRtcIceCandidate | WebRtcIceCandidate[]): Promise<void> { await this.addCallCandidates(roomId, callId, Array.isArray(candidate) ? candidate : [candidate]) },
  async addCallCandidates(roomId: string, callId: string, candidates: WebRtcIceCandidate[]): Promise<void> { await api.post(`${base}/rooms/${roomId}/calls/${encodeURIComponent(callId)}/candidates`, { candidates }) },
  async callStatus(roomId: string): Promise<VoiceCallStatus> { return (await api.get<VoiceCallStatus>(`${base}/rooms/${roomId}/calls/status`)).data },
  async activeCall(roomId: string): Promise<ActiveCall | null> { return (await api.get<ActiveCall | null>(`${base}/rooms/${roomId}/calls/active`)).data },
  async stopCall(roomId: string, callId: string): Promise<void> { await api.delete(`${base}/rooms/${roomId}/calls/${encodeURIComponent(callId)}`) },
}
