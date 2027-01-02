import type { AIMessage, AIResult, Work } from '@/app/work'

export interface ChatEditorContext { object_uri?: string; context_text?: string }
export type ComposerTextFormat = 'composer' | 'composer_with_topic'

export interface MessengerStatus { enabled: boolean; chat_enabled: boolean; max_attachment_bytes: number; page_sizes: number[] }
export interface MessengerInteraction {
  id: string
  reference: string
  title: string
  body: string
  body_html?: string | null
  process_diagram?: Record<string, unknown> | null
  options: { id: string; label: string }[]
  free_text: boolean
  status: 'PENDING' | 'PROCESSING' | 'RESOLVED' | 'EXPIRED'
  expires_at: string | null
  selected_option_id: string | null
  connection_unavailable?: boolean
  can_answer: boolean
  is_authorization?: boolean
}
export interface ChatInboxSummary { unread_count: number; pending_question_count?: number; pending_question_next_expiry?: string | null }
export interface PushConfiguration { available: boolean; public_key: string }
export interface PushSubscriptionRead { id: string; enabled: boolean }
export interface PushSubscriptionPayload { endpoint: string; expiration_time: number | null; keys: { p256dh: string; auth: string } }
export interface FrequentEmojiList { items: string[]; limit: number }
export interface DictationResult { text: string }
export interface MessageSpeechStatus { available_agent_ids: number[] }
export interface WebRtcIceServer { urls: string[]; username: string | null; credential: string | null }
export interface VoiceCallStatus { available: boolean; ice_servers: WebRtcIceServer[] }
export interface WebRtcIceCandidate { candidate: string | null; sdp_mid: string | null; sdp_m_line_index: number | null }
export type ReasoningEffort = 'none' | 'low' | 'medium' | 'high' | 'xhigh' | 'max'
export type ChatCommandCode =
  | 'deep'
  | 'steer'
  | 'work'
  | 'exec'
  | 'plan'
  | 'standard'
  | 'high'
  | 'effort'
  | 'approve'
export interface ChatCommandCatalog { commands: ChatCommandCode[] }
export interface DeepFailureInfo {
  code: 'skills' | 'skills_work_required' | 'access' | 'http' | 'configuration' | 'provider' | 'tool_schema' | 'unavailable' | 'protocol' | 'quota'
    | 'authorization_expired' | 'timeout' | 'cancelled' | 'effect_unknown' | 'runtime' | 'unrecorded'
  http_status: number | null
}
export interface DeepSubmission {
  usage?: {
    calls: number
    seconds: number
    input_tokens: number
    output_tokens: number
    tokens: number
    inference_cost: number | null
    estimated: boolean
    subscription: boolean
    cost: number | null
  }
  id: string
  session_id: string
  message_id: string
  response_message_id: string | null
  state: 'queued' | 'running' | 'completed' | 'failed' | 'interrupted' | 'cancelled' | 'steering' | 'steered'
  sequence: number
  stop_requested: boolean
  has_activity: boolean
  approvals: string[]
  failure?: DeepFailureInfo | null
  can_steer?: boolean
}
export interface DeepRoom { enabled: boolean; submissions: DeepSubmission[] }
export interface DeepEvent { sequence: number; kind: 'text' | 'activity' | 'failure'; payload: Record<string, unknown> }
export type MessengerAgent = import('@/app/agent/facade').DialogueAgent
export interface RecipientCatalog { agents: MessengerAgent[] }
export interface MessengerMember { id: string; external_id: string; display_name: string; avatar_url: string | null; galaris_user_id?: number | null; is_ai: boolean; agent_id: number | null; role: 'owner' | 'manager' | 'member'; joined_at: string | null; muted: boolean }
export interface MessengerFile { id: string; uri: string; name: string; mime_type: string; size_bytes: number | null; kind: string }
export interface MessengerInteractionAnswer { title: string; reference: string; answer: string }
export interface MessengerMessage { resource_uris?: string[]; mcp_presentations?: import('./mcpApps').McpPresentation[]; deep_submission_id?: string | null; interaction?: MessengerInteraction | null; interaction_answer?: MessengerInteractionAnswer | null; id: string; external_id: string; room_id: string; direction: string; text: string; topic_id: string | null; topic_overridden: boolean; sender: MessengerMember | null; reply_to: string | null; files: MessengerFile[]; status: string; created_at: string; is_mine: boolean; optimistic_after_id?: string | null }
export type MessageTopicChangeScope = 'message' | 'following_same_topic'
export interface MessageTopicUpdateResult { updated_messages: number }
export interface MessageTopicChange {
  message_id: string
  previous_topic_id: string | null
  topic_id: string
  scope: MessageTopicChangeScope
}
export type MessageResourcePreviewKind = 'calendar' | 'code' | 'document' | 'memory' | 'work' | 'text' | 'voice' | 'goal' | 'goal_cycle' | 'process' | 'skill' | 'file' | 'resource' | 'web' | 'youtube'
export type MessageResourceContentFormat = 'html' | 'markdown' | 'text' | 'json' | 'none'
export interface MessageResourcePreview { uri: string; deleted: boolean; kind: MessageResourcePreviewKind; title: string; subtitle: string; description: string; media_type: string; content: string | null; content_format: MessageResourceContentFormat; truncated: boolean; image_available: boolean; download_available: boolean; open_mode: 'inline' | 'external'; external_url: string | null; embed_url: string | null; metadata: Record<string, unknown> }
export interface MessengerRoom { id: string; external_id: string; label: string; kind: string; conversation_type: 'text' | 'audio'; topic_id: string | null; connection_id: number; agent_id: number; agent_name: string; agent_active: boolean; source: string | null; messenger_label: string; messenger_active: boolean; writable: boolean; role: string; muted: boolean; unread_count: number; pending_question_until?: string | null; pending_question_without_deadline?: boolean; show_last_message: boolean; archived: boolean; last_message: MessengerMessage | null; members: MessengerMember[] }
export interface ChatViewerAgent { agent_id: number; code: string; display_name: string }
export interface ChatParticipant { value: string; label: string }
export interface ChatIdentityMapping { service_id: number; service_code: string; service_label: string; source: string; external_id: string | null; display_name: string | null }
export interface Page<T> { items: T[]; total: number; page: number; page_size: number }
export interface MessagePage<T> extends Page<T> { provider_history: boolean; history_has_more: boolean; history_next_cursor: string | null }
export type ConversationControlAction = 'pause' | 'stop' | 'resume' | 'restart' | 'respond'
export interface ConversationControlResult { round_id: string; status: string; control_action: string | null }
export interface ConversationActivity { id: string; response_message_id: string | null; message_ids?: string[]; topic_id: string | null; status: string; control_action?: string | null; response_only?: boolean; available_actions?: ConversationControlAction[]; attempt?: number; effect_started: boolean; tools_used: string[]; execution_time: number; cost: number; process_started: boolean; created_at: string; finished_at: string | null }
export type ConversationInteractionKind = 'thinking' | 'tool_call' | 'ai_message' | 'error'
export interface ConversationActivityInteraction { sequence: number; kind: ConversationInteractionKind; content: string; tool_name: string | null; tool_call_external_id?: string; arguments: Record<string, unknown>; result: Record<string, unknown>; success: boolean; execution_time: number; cost: number }
export interface ConversationActivityDetail { id: string; status: string; success: boolean; execution_time: number; cost: number; result: string; tools_used: string[]; interactions: ConversationActivityInteraction[]; created_at: string; finished_at: string | null }
export interface ConversationWork extends Work { tree_parent_id: string | null; directly_linked: boolean }
export interface ConversationWorkTree extends Page<ConversationWork> {}
export interface ConversationDocumentReference { id: string; uri: string; label: string; revision: number | null; source_work_id: string | null; updated_at: string | null }
export interface ConversationDocumentList extends Page<ConversationDocumentReference> {}
export interface ConversationDocumentDetail { id: string; revision: number; title: string; node_kind: 'memory' | 'document'; read_only: boolean; updated_at: string | null; access: { can_read: boolean; can_write: boolean }; payload: { text?: string | null; base64?: string | null } }
export interface ConversationDocumentUpdate { expected_revision: number; title: string; payload: { text: string }; reason: string }
export type ConversationProcessStatus = 'queued' | 'running' | 'waiting' | 'success' | 'error' | 'cancelling' | 'cancelled' | 'unknown'
export interface ConversationProcess { id: string; process_id: number; workflow_id: string | null; process_label: string | null; launcher_agent_id: number; launcher_agent_code: string | null; work_id: string | null; await_work_id: string | null; service_code: string; engine_run_id: string | null; correlation_id: string; status: ConversationProcessStatus; input: Record<string, unknown>; output: Record<string, unknown> | null; engine_metadata: Record<string, unknown>; error_code: string | null; error_message: string | null; started_at: string | null; finished_at: string | null; created_at: string; updated_at: string | null; fresh: boolean; summary: string }
export interface ConversationProcessList extends Page<ConversationProcess> {}
export interface RealtimeMessageEvent { data?: { room_id?: string; message_id?: string; is_new?: boolean; personal_room?: boolean } }
export type RealtimeCallStatus = 'ringing' | 'active' | 'stopping' | 'ended'
export interface RealtimeCallEvent { data?: { room_id?: string; call_id?: string; expires_at?: number; status?: RealtimeCallStatus } }
export type VoiceTranscriptionStatus = 'started' | 'updated' | 'completed' | 'failed'
export interface RealtimeVoiceTranscriptionEvent { data?: { room_id?: string; transcription_id?: string; status?: VoiceTranscriptionStatus; started_at?: string; message_id?: string | null; text?: string } }
export interface PendingVoiceTranscription { id: string; room_id: string; started_at: string; message_id: string | null; text: string; sender: MessengerMember | null; is_mine: boolean }
export interface LiveAgentRound { room_id: string; round_id: string; attempt?: number; terminal_received?: boolean; topic_id: string | null; active: boolean; success: boolean; last_sequence: number; ai_result: AIResult }
export interface RealtimeRuntimeEvent { data?: { room_id?: string; round_id?: string; attempt?: number; streaming?: boolean; topic_id?: string | null; kind?: 'started' | 'message' | 'reset' | 'snapshot' | 'finished'; sequence?: number; base_sequence?: number | null; success?: boolean; message?: AIMessage | null; result?: AIResult | null } }
export interface ConversationActivityPage extends Page<ConversationActivity> { runtime?: RealtimeRuntimeEvent['data'] | null }
export interface ActiveCall { call_id: string; started_at: number }
