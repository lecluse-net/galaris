import { api } from '@/core/api'
import type { SharingState as DocumentSharing, SharingUpdate as DocumentSharingLevelUpdate } from '@/app/share'
import type { OwnerOption } from '@/app/share'
import { createOwnerOptionsCache } from '@/app/share/facade'
import type { SolaireColor } from '@/core/util'
import type { SimulationEvent } from '@/core/util/composition/processSimulationLab'

export type NodeKind = 'start' | 'end' | 'task' | 'human_task' | 'tool_call' | 'rest' | 'code' | 'python' | 'program' | 'call' | 'if' | 'inclusive' | 'complex' | 'parallel' | 'subprocess' | 'for' | 'while' | 'foreach' | 'timer' | 'event_wait' | 'message_throw' | 'send_task' | 'receive_task' | 'event_choice' | 'error_boundary' | 'timer_boundary' | 'message_boundary' | 'event_none' | 'link_throw' | 'link_catch' | 'signal_throw' | 'signal_catch' | 'signal_boundary' | 'escalation_throw' | 'escalation_boundary' | 'compensation_throw' | 'compensation_boundary' | 'cancel_boundary' | 'multiple_boundary' | 'multiple_throw'
import { valueTypes as sharedValueTypes } from '@/app/dataset/contracts'
export const valueTypes = sharedValueTypes.filter(type => type !== 'Dataset')
export type ValueType = typeof valueTypes[number]
export type { JsonValue, TypedValue } from '@/app/dataset'
import type { TypedValue } from '@/app/dataset'
export interface ProcessVariable { name: string; label?: string; description?: string; type: ValueType; nullable: boolean; default?: TypedValue; document_format?: string; mime_type?: string }
export interface ProcessActor { id: string; name: string; kind: 'agent' | 'human'; agent_id: number | null; user_id: number | null; color?: SolaireColor | null }
export interface ProcessAgentOption { id: number; label: string; has_avatar?: boolean }
export interface ProcessProfileOptions {
  profiles: { id: number; label: string }[]
  current_profile_id: number | null
  default_fallback_profile_id: number | null
}
export type MultiInstance = ({ cardinality: number } | { count_variable: string }
  | { cardinality_expression: BpmnAssociationExpression } | { array_variable: string; item_variable: string })
  & { is_sequential?: boolean; completion_after?: number; completion_condition?: BpmnAssociationExpression;
    notification?: ({ behavior: 'One' | 'None' } & ({ event: BpmnSignalReference; signal: BpmnSignalDefinition }
      | { event?: never; signal?: never }))
      | BpmnComplexCompletion;
    output?: { array_variable: string; item_variable: string } }
export interface BpmnMessageReference { namespace: string; id: string }
export interface BpmnMessageDefinition { reference: BpmnMessageReference; name: string | null }
export interface BpmnSignalReference { namespace: string; id: string }
type BpmnLinkReference = string | { namespace: string; id: string }
interface BpmnLinkEvent { name: string; id?: string; namespace?: string; sources?: BpmnLinkReference[]; target?: BpmnLinkReference; shared?: boolean }
interface BpmnEventItem {
  item_ref: string
  structure: 'string' | 'boolean' | 'integer' | 'double' | 'object'
  schema_type?: { name: string; namespace: string; locations: string[] }
  collection?: boolean
}
interface BpmnAssociationExpression {
  expression: string
  expression_ref?: string
  namespaces?: Record<string, string>
}
interface BpmnEventData extends BpmnEventItem {
  variable?: string
  property_ref?: string
  property_name?: string
  property_item?: BpmnEventItem
  port_ref: string
  port_name?: string
  association_ref?: string
  transformation?: {
    expression?: string
    properties: { ref: string; name: string; variable: string; item: BpmnEventItem }[]
    port_name?: string
    association_ref?: string
    expression_ref?: string
    namespaces?: Record<string, string>
    assignments?: { source: BpmnAssociationExpression; target: BpmnAssociationExpression; assignment_ref?: string }[]
    implicit_output?: boolean
  }
}
export interface BpmnSignalDefinition { reference: BpmnSignalReference; name: string | null; item?: BpmnEventItem | null }
export type BpmnStartTrigger = {
  definition_id?: string
  definition_ref?: BpmnSignalReference
  data?: BpmnEventData
} & ({ message: BpmnMessageDefinition; operation_ref?: BpmnMessageReference }
  | { signal: BpmnSignalDefinition }
  | { timer: {
    delay_seconds?: number | null
    time_duration?: string | null
    time_cycle?: string | null
    at?: string | null
    timer_expression?: { mode: 'timeDate' | 'timeDuration' | 'timeCycle'; expression: string } | null
  } })
export interface BpmnEscalationDefinition { reference: BpmnSignalReference; code: string | null; name: string | null; item?: BpmnEventItem }
interface BpmnCompensationEvent { id?: string | null; reference?: BpmnSignalReference | null; activity?: string | null; wait_for_completion?: boolean }
type BpmnThrowResult = Extract<BpmnStartTrigger, { message: BpmnMessageDefinition } | { signal: BpmnSignalDefinition }>
  | { escalation: BpmnEscalationDefinition; definition_id?: string; definition_ref?: BpmnSignalReference; data?: BpmnEventData }
  | { compensation: BpmnCompensationEvent; data?: never }
  | { link: BpmnLinkEvent; data?: never }
export interface BpmnComplexCompletion { behavior: 'Complex'; rules: BpmnCompletionRule[] }
export type BpmnCompletionRule = {
  id?: string
  condition: BpmnAssociationExpression
  event_id?: string
  event_name?: string
  definition_id?: string
  definition_ref?: BpmnSignalReference
  data?: BpmnEventData
} & (
  { signal: BpmnSignalDefinition; message?: never; error?: never; escalation?: never } |
  { message: BpmnMessageDefinition; signal?: never; error?: never; escalation?: never } |
  { error: { reference: BpmnSignalReference; code: string; name: string | null }; signal?: never; message?: never; escalation?: never } |
  { escalation: BpmnEscalationDefinition; signal?: never; message?: never; error?: never }
)
export const bpmnTargetNamespace = 'https://galaris.ai/bpmn/v1'
export type Synchronization = { mode: 'all' | 'active' } | { mode: 'minimum'; minimum: number }
  | { mode: 'predecessors'; minimum?: number | null }
export interface BpmnNode {
  id: string; kind: NodeKind; title: string; config: Record<string, unknown>; x: number; y: number; body: BpmnGraph | null
  diagram_width?: number
  inputs?: string[]; outputs?: string[]
  multi_instance?: MultiInstance
  standard_loop?: { condition: string; test_before?: boolean; maximum?: number }
  exclusive_gateway?: { default_flow?: string; marker_visible?: boolean }
  inclusive_gateway?: { default_flow?: string }
  complex_gateway?: { default_flow?: string; activation?: BpmnAssociationExpression }
  synchronization?: Synchronization
  default_flow?: string
  called_element?: { name: string; namespace: string | null }
  call_data?: unknown
  global_task?: { kind: string; performer?: unknown }
  human_performer?: unknown
  message?: BpmnMessageDefinition
  signal?: BpmnSignalDefinition
  completion_signal?: { id?: string; reference?: BpmnSignalReference }
  message_data?: BpmnEventData
  signal_data?: BpmnEventData
  escalation_data?: BpmnEventData
  link_event?: BpmnLinkEvent
  escalation_event?: {
    escalation?: BpmnEscalationDefinition
    id?: string
    reference?: BpmnSignalReference
  }
  compensation_event?: BpmnCompensationEvent
  cancel_event?: { id?: string | null; reference?: BpmnSignalReference | null }
  transaction?: { method?: string | null }
  is_for_compensation?: boolean
  end_event?: 'terminate' | 'error' | 'message' | 'signal' | 'escalation' | 'compensation' | 'cancel'
  event_subprocess?: boolean
  start_event?: 'error' | 'timer' | 'message' | 'signal' | 'escalation' | 'compensation' | 'multiple'
  start_triggers?: BpmnStartTrigger[]
  catch_triggers?: BpmnStartTrigger[]
  throw_results?: BpmnThrowResult[]
  parallel_multiple?: boolean
  start_interrupting?: boolean
  cancel_activity?: boolean
  instantiate?: boolean
  parallel_event_gateway?: boolean
}
export type LoopPauseUnit = 'seconds' | 'minutes' | 'hours' | 'days' | 'weeks' | 'months'
export interface LoopReturn { amount: number; unit: LoopPauseUnit }
export interface DiagramPoint { x: number; y: number }
export interface BpmnFlow { id: string; source: string; target: string; condition: string | null; loop_return?: LoopReturn | null; foreach_branch?: 'each' | 'done'; called_start_event_id?: string; compensation_association?: boolean; waypoints?: DiagramPoint[];
  branch_wait?: { node: BpmnNode; continuation_id: string } }
export interface BpmnGraph {
  schema_version: 'galaris.bpmn/v1' | 'galaris.bpmn/v2'; nodes: BpmnNode[]; flows: BpmnFlow[]
  token_semantics?: 'galaris' | 'bpmn'
  variables?: ProcessVariable[]
  local_properties?: { binding: { ref: string; name: string; variable: string; item: BpmnEventItem }; item_namespace?: string | null }[]
  actors?: ProcessActor[]
  execution_agent_id?: number | null
}
export interface BpmnModelSources { imports?: Record<string, string>; location?: string }
export interface DefinitionDiagnostic {
  node?: string; body_path?: string[]; code: string; severity: string; message: string
  title?: string; variable?: string; endings?: string[]; path?: string[]
}
export interface ProcessCallImpact {
  code: 'process_call_impact'; callers: { code: string; title: string; node: string; reason: string }[]; truncated: boolean; review: string
}
export interface ProcessSimulationRequest {
  node: string; title: string; variables: ProcessVariable[]
}
export interface ProcessSimulationResult {
  status: 'success' | 'error'; output: Record<string, unknown> | null; error: string | null
  steps: ProcessSimulationStep[]; request?: ProcessSimulationRequest
  exact_check?: boolean; error_code?: string
}
export interface ProcessSimulationStep {
  node: string; title: string; values?: Record<string, unknown>
  events?: (SimulationEvent & { title?: string })[]
  route?: { target: string | null; title: string | null; tests: { condition: string; matched: boolean; values: Record<string, unknown> }[] }
}
export interface ProcessVariableChange {
  id: number; origin: 'initial' | 'run' | 'scope'; at: string; previous: unknown; value: unknown
  node_key: string | null; title: string | null; body_path: string[]; iteration: number | null; occurrence_id: string | null
}
export interface ProcessSimulation {
  draft: ProcessSimulationResult
  saved: ProcessSimulationResult | null
  difference: { kind: 'path' | 'values' | 'result'; saved: ProcessSimulationStep | null; draft: ProcessSimulationStep | null } | null
}
export interface NativeDefinition extends BpmnModelSources {
  id: number; code: string; title: string; description: string | null; revision: number; archived: boolean; can_write: boolean
  graph: BpmnGraph | null; xml: string; diagnostics: { node: string; code: string; severity: string; message: string }[]
  target_namespace?: string | null; signal_definitions?: BpmnSignalDefinition[]
  declared_executable?: boolean | null
  owner: OwnerOption | null; can_manage: boolean; lock_version: number
}
export type DefinitionRevisionContext = Pick<NativeDefinition, 'code' | 'revision'>
export type NativeDefinitionSummary = Pick<NativeDefinition, 'id' | 'code' | 'title' | 'archived'>
export interface CallTargetRequest {
  outputs: ProcessVariable[]; selected_code: string | null
}
export interface CallTargets {
  options: Pick<NativeDefinitionSummary, 'code' | 'title'>[]; selected_title: string | null
}
export interface DefinitionPage { items: NativeDefinitionSummary[]; total: number; page: number; page_size: number }
export interface NodeOccurrence {
  id: string; node_key: string; status: string; started_at: string | null; finished_at: string | null
  output: Record<string, unknown> | null; body_path: string[]; iteration: number | null
}
export interface NodeAttempt {
  id: string; number: number; status: string; input: Record<string, unknown> | null; prompt: string | null
  receipt: Record<string, unknown> | null; work_uri: string | null; child_run_id: string | null; error: string | null
}
export interface NodeExecutionDetail extends NodeOccurrence { attempts: NodeAttempt[] }
export interface NodeOccurrencePage { items: NodeOccurrence[]; total: number; page: number; page_size: number }
export interface RunActivity {
  kind: string; occurrence_id: string; node_key: string; title?: string; body_path: string[]; since: string | null
  question?: string; run_id?: string
  user_id?: number | null; assignee?: string | null; delivered?: boolean; sent_at?: string | null; conversation_room_id?: string
  waits?: { node_key: string; due_at?: string | null; name?: string | null; correlation?: string | null; message_ref?: BpmnMessageReference; signal_ref?: BpmnSignalReference }[]
  wake_received?: boolean
  work?: { last_error: string | null; pause_reasons: string[]; waits: { kind: string; question?: string }[] }
}
export interface RunObservation {
  input_preparation?: { status: string; missing: string[]; names?: string[]; question: string; issues: Record<string, string> } | null
  phase: string; last_activity_at: string; activities: RunActivity[]; activities_truncated: boolean
  progress: { occurrences: number; completed: number; failed: number; ready: number; active: number; cancelled: number }
  blocker: { code: string; requires_reconciliation: boolean } | null
  available_actions: ('pause' | 'resume' | 'step' | 'cancel')[]
}
export interface SavedInputs {
  id: string
  revision: number
  data: Record<string, unknown>
}
export interface NativeRun {
  retry_options?: { repeated: string[]; checkpoint: { node: string; revision: number } | null } | null
  label?: string
  id: string; status: string; graph: BpmnGraph | null; definition_revision: number
  operational?: RunObservation
  can_control: boolean; node_statuses: Record<string, string>; debugger_revision: number
  data: Record<string, unknown>; data_revision: number; data_uri: string; attachments_uri: string
  files: { uri: string; filename?: string; description?: string; content_type?: string; size?: number }[]
  paused: boolean; breakpoints: string[]; output: Record<string, unknown> | null
  error: string | null; error_code: string | null; parent_run_id: string | null; nodes: NodeOccurrence[]; total: number; page: number; page_size: number
  event_cursor: number; events: { id: number; type: string; payload: Record<string, unknown> }[]; duration_seconds: number | null
}
export interface Accounting { calls: number; cost: number | null; inference_cost: number | null; tokens: number | null; estimated_calls: number; duration_seconds?: number | null }
export interface NativeMetrics { direct: Accounting; inclusive: Accounting; work_items: Record<string, Accounting>; nodes: Record<string, Accounting>; partial: boolean
  occurrences?: Record<string, { node_key: string; direct: Accounting; inclusive: Accounting; duration_seconds: number | null }> }
export interface NativeRunSummary { id: string; status: string; process_label: string; engine_code: string; result_preview?: string; started_at?: string | null; finished_at?: string | null }
export interface NativeChildren { items: NativeRunSummary[]; total: number; page: number; page_size: number }
export interface ProcessHistory { items: { revision: number; created_at: string; author_agent_id: number | null }[]; total: number; has_more: boolean }

export const emptyGraph = (): BpmnGraph => ({ schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn', variables: [],
  actors: [], execution_agent_id: null,
  nodes: ['start', 'end'].map(id => ({ id, kind: id as 'start' | 'end', title: '', config: { actor: '_launching_agent' }, x: 0, y: 0, body: null })),
  flows: [{ id: 'start_end', source: 'start', target: 'end', condition: null }] })

const base = '/processes/internal'
const ownerOptionsCache = createOwnerOptionsCache<OwnerOption[]>()
export const nativeProcessService = {
  async contributeInputs(id: string, values: Record<string, unknown>, revision: number, start = false, signal?: AbortSignal): Promise<SavedInputs> {
    return (await api.patch<SavedInputs>(`${base}/runs/${id}/inputs`, { values, expected_revision: revision, start }, { signal })).data
  },
  async uploadInput(id: string, name: string, file: File, revision: number, signal?: AbortSignal): Promise<SavedInputs> {
    const form = new FormData(); form.append('upload', file)
    return (await api.post<SavedInputs>(`${base}/runs/${id}/inputs/${encodeURIComponent(name)}/file`, form, { params: { expected_revision: revision }, signal })).data
  },
  async llmProfiles(signal: AbortSignal): Promise<ProcessProfileOptions> {
    return (await api.get<ProcessProfileOptions>(`${base}/llm-profiles`, { signal })).data
  },
  runUrl(id: string): string { return `galaris://processes/runs/${encodeURIComponent(id)}` },
  async agents(): Promise<ProcessAgentOption[]> { return (await api.get(`${base}/agents`)).data },
  async ownerOptions(): Promise<OwnerOption[]> { return ownerOptionsCache.read('all', async signal => (await api.get<OwnerOption[]>(`${base}/owner-options`, { signal })).data) },
  async transferOwner(code: string, owner: OwnerOption, lockVersion: number): Promise<NativeDefinition> {
    return (await api.patch<NativeDefinition>(`${base}/definitions/${encodeURIComponent(code)}/owner`,
      { kind: owner.kind, id: owner.id, expected_lock_version: lockVersion })).data
  },
  async sharingOptions(agentId: number, owner: 'user' | 'agent', ownerId?: number): Promise<DocumentSharing> {
    return (await api.get(`${base}/sharing-options`, { params: { agent_id: agentId, owner, owner_id: ownerId } })).data
  },
  async humans(agentId: number, signal?: AbortSignal): Promise<{ id: number; label: string }[]> {
    return (await api.get(`${base}/humans`, { params: { agent_id: agentId }, signal })).data
  },
  async list(page = 1, pageSize = 50): Promise<DefinitionPage> {
    return (await api.get(`${base}/definitions`, { params: { page, page_size: pageSize } })).data
  },
  async callTargets(data: CallTargetRequest, signal: AbortSignal): Promise<CallTargets> {
    return (await api.post<CallTargets>(`${base}/call-targets`, data, { signal })).data
  },
  async get(code: string): Promise<NativeDefinition> { return (await api.get(`${base}/definitions/${encodeURIComponent(code)}`)).data },
  async create(data: { title: string; description?: string; agent_id: number; owner: 'user' | 'agent'; owner_id?: number; graph?: BpmnGraph; xml?: string }): Promise<NativeDefinition> {
    return (await api.post(`${base}/definitions`, data)).data
  },
  async save(code: string, data: { title: string; description?: string; expected_revision: number; graph?: BpmnGraph; xml?: string; confirm_call_impact?: string }): Promise<NativeDefinition> {
    return (await api.put(`${base}/definitions/${encodeURIComponent(code)}`, data)).data
  },
  async validate(data: { graph?: BpmnGraph; xml?: string; definition?: DefinitionRevisionContext }): Promise<{ graph: BpmnGraph; xml: string; diagnostics: DefinitionDiagnostic[] }> {
    return (await api.post(`${base}/validate`, data)).data
  },
  async simulate(data: { graph: BpmnGraph; definition?: DefinitionRevisionContext; start_event_id?: string;
    input: Record<string, unknown>; responses: Record<string, Record<string, unknown>>; expected?: Record<string, unknown> | null;
    events?: Record<string, SimulationEvent>; expected_error?: string }, signal: AbortSignal): Promise<ProcessSimulation> {
    return (await api.post<ProcessSimulation>(`${base}/simulate`, data, { signal })).data
  },
  async history(code: string, page = 1, pageSize = 50): Promise<ProcessHistory> {
    return (await api.get(`${base}/definitions/${encodeURIComponent(code)}/history`, { params: { page, page_size: pageSize, exclude_current: true } })).data
  },
  async revision(code: string, revision: number): Promise<{ detail: BpmnModelSources & { content: string }; diff: { additions: number; deletions: number } }> {
    return (await api.get(`${base}/definitions/${encodeURIComponent(code)}/history/${revision}`)).data
  },
  async restore(code: string, revision: number, expectedRevision: number, confirmCallImpact?: string): Promise<NativeDefinition> {
    return (await api.post(`${base}/definitions/${encodeURIComponent(code)}/restore`, {
      revision, expected_revision: expectedRevision, confirm_call_impact: confirmCallImpact,
    })).data
  },
  async deleteRevision(code: string, revision: number): Promise<void> {
    await api.delete(`${base}/definitions/${encodeURIComponent(code)}/history/${revision}`)
  },
  async archive(code: string, archived: boolean, confirmCallImpact?: string): Promise<NativeDefinition> {
    return (await api.post(`${base}/definitions/${encodeURIComponent(code)}/archive`, null,
      { params: { archived, confirm_call_impact: confirmCallImpact } })).data
  },
  async sharing(code: string): Promise<DocumentSharing> { return (await api.get(`${base}/definitions/${encodeURIComponent(code)}/sharing`)).data },
  async share(code: string, data: DocumentSharingLevelUpdate): Promise<DocumentSharing> { return (await api.put(`${base}/definitions/${encodeURIComponent(code)}/sharing`, data)).data },
  async run(id: string, page = 1, pageSize = 50, afterEvent = 0, agentId?: number | null): Promise<NativeRun> {
    return (await api.get(`${base}/runs/${id}`, { params: { page, page_size: pageSize, after_event: afterEvent, agent_id: agentId ?? undefined } })).data
  },
  async renameFile(id: string, fileId: string, name: string, agentId?: number | null): Promise<void> {
    await api.patch(`${base}/runs/${id}/files/${fileId}`, { name }, { params: { agent_id: agentId } })
  },
  async file(id: string, fileId: string, agentId?: number | null): Promise<Blob> {
    return (await api.get<Blob>(`${base}/runs/${id}/files/${fileId}`, { responseType: 'blob', params: { agent_id: agentId ?? undefined } })).data
  },
  async variableResource(id: string, name: string, agentId?: number | null, signal?: AbortSignal): Promise<{ uri: string; name: string; media_type: string; size_bytes: number }> {
    const { data } = await api.get<{ uri: string; name: string; media_type: string; size: number | null }>(`${base}/runs/${id}/variables/resource`, { params: { name, agent_id: agentId ?? undefined }, signal })
    return { uri: data.uri, name: data.name, media_type: data.media_type, size_bytes: data.size ?? 0 }
  },
  async variableHistory(id: string, name: string, agentId: number | null | undefined, before: number | null, signal: AbortSignal, pageSize = 50):
    Promise<{ items: ProcessVariableChange[]; before: number | null }> {
    return (await api.get(`${base}/runs/${id}/variables/history`, { params: { name, before: before ?? undefined,
      page_size: pageSize, agent_id: agentId ?? undefined }, signal })).data
  },
  async variableContent(id: string, name: string, preview: boolean, agentId?: number | null, signal?: AbortSignal): Promise<Blob> {
    return (await api.get<Blob>(`${base}/runs/${id}/variables/content`, { params: { name, preview, agent_id: agentId ?? undefined }, responseType: 'blob', signal })).data
  },
  async variableThumbnail(id: string, name: string, agentId?: number | null, signal?: AbortSignal): Promise<Blob> {
    return (await api.get<Blob>(`${base}/runs/${id}/variables/thumbnail`, { params: { name, agent_id: agentId ?? undefined }, responseType: 'blob', signal })).data
  },
  async runs(code?: string, page = 1, pageSize = 50): Promise<NativeChildren> {
    return (await api.get(`${base}/runs`, { params: { code, page, page_size: pageSize } })).data
  },
  async metrics(id: string, agentId?: number | null): Promise<NativeMetrics> { return (await api.get(`${base}/runs/${id}/metrics`, { params: { agent_id: agentId ?? undefined } })).data },
  async node(id: string, nodeId: string, agentId?: number | null): Promise<NodeExecutionDetail> { return (await api.get(`${base}/runs/${id}/nodes/${nodeId}`, { params: { agent_id: agentId ?? undefined } })).data },
  async activityOccurrences(id: string, nodeKey: string, bodyPath: string[], page = 1, pageSize = 50, agentId?: number | null): Promise<NodeOccurrencePage> {
    return (await api.get(`${base}/runs/${id}/activities/${encodeURIComponent(nodeKey)}`, {
      params: { page, page_size: pageSize, agent_id: agentId ?? undefined, ...(bodyPath.length ? { body_path: bodyPath } : {}) },
      paramsSerializer: { indexes: null },
    })).data
  },
  async children(id: string, page = 1, pageSize = 50, agentId?: number | null): Promise<NativeChildren> {
    return (await api.get(`${base}/runs/${id}/children`, { params: { page, page_size: pageSize, agent_id: agentId ?? undefined } })).data
  },
  async control(id: string, action: 'pause' | 'resume' | 'step' | 'breakpoints', nodes: string[] = [], commandKey?: string, expectedRevision?: number): Promise<void> {
    await api.post(`${base}/runs/${id}/control`, { action, nodes, command_key: commandKey ?? crypto.randomUUID(), expected_revision: expectedRevision })
  },
  async cancel(id: string): Promise<void> { await api.post(`${base}/runs/${id}/cancel`) },
  async retry(id: string, mode: 'restart' | 'continue', commandKey: string, revision?: number): Promise<{ run_id: string }> {
    return (await api.post(`${base}/runs/${id}/retry`, { mode, command_key: commandKey, revision })).data
  },
}
