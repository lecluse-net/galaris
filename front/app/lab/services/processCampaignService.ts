import { api } from '@/core/api'
export interface CampaignCase { id: string; status: string; position: number; run_id: string | null; evidence: Record<string, unknown> }
export interface ProcessCampaign { id: string; title: string; code: string; status: string; dataset_uri: string; total: number; page: number; page_size: number; items: CampaignCase[]; mode: 'simulation' | 'live'; definition_revision: number | null }
export interface SimulationEvent {
  kind: 'service_refused' | 'rest_denied' | 'human_timeout' | 'missing_output'
  boundary_id?: string | null
}
interface EditorSimulationContext {
  start_event_id: string | null
  events?: Record<string, SimulationEvent>
  expected_error?: string
}
export interface SyntheticCase {
  input: Record<string, unknown>; expected?: Record<string, unknown> | null; responses?: Record<string, Record<string, unknown>>
  simulation_context?: EditorSimulationContext
}
export interface EditorSimulationCase extends SyntheticCase {
  responses: Record<string, Record<string, unknown>>
  simulation_context: EditorSimulationContext
}
export interface LinkedProcessTest { id: string; title: string }
const base = '/evaluation/process-campaigns'
export const processCampaignService = {
  async dataset(data: { agent_id: number; title: string; invocation_key: string; cases: SyntheticCase[]; process_code?: string }, signal?: AbortSignal): Promise<{ dataset_id: string; dataset_uri: string }> { return (await api.post(`${base}/datasets`, data, { signal })).data },
  async editorTests(code: string, page: number, signal: AbortSignal, pageSize = 50): Promise<{ total: number; items: LinkedProcessTest[] }> {
    return (await api.get(`${base}/tests`, { params: { code, page, page_size: pageSize }, signal })).data
  },
  async linkEditorTest(code: string, datasetId: string, signal: AbortSignal): Promise<void> {
    await api.post(`${base}/tests`, { code, dataset_id: datasetId }, { signal })
  },
  async editorCases(id: string, signal: AbortSignal): Promise<EditorSimulationCase[]> {
    return (await api.get<EditorSimulationCase[]>(`${base}/datasets/${encodeURIComponent(id)}`, { signal })).data
  },
  async generate(data: { agent_id: number; code: string; title: string; instructions: string; count: number; invocation_key: string }): Promise<{ dataset_id: string; dataset_uri: string }> { return (await api.post(`${base}/datasets/generate`, data)).data },
  async start(data: { agent_id: number; code: string; title: string; dataset_id: string; invocation_key: string; mode: ProcessCampaign['mode'] }): Promise<ProcessCampaign> { return (await api.post(base, data)).data },
  async get(id: string, page = 1, pageSize = 50): Promise<ProcessCampaign> { return (await api.get(`${base}/${id}`, { params: { page, page_size: pageSize } })).data },
  async cancel(id: string): Promise<ProcessCampaign> { return (await api.post(`${base}/${id}/cancel`)).data },
}
