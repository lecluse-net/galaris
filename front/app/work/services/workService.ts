import { api, apiResponseDetail } from '@/core/api'
import { i18n } from '@/core/i18n'
import type { WorkActivitySnapshot, WorkCallRecoveryState } from '../activity'
import type { Work, WorkChildSummary, WorkCreate, WorkUpdate, WorkWithAssignments, WorkFull, WorkPage } from '../types'
import type { Agent } from '@/app/agent/contracts'

export function workModelError(error: unknown): string | null {
  const response = (error as { response?: { status?: number; data?: { code?: string } } } | null)?.response
  return response?.status === 409 && response.data?.code === 'work_model_unconfigured'
    ? apiResponseDetail(error)
    : null
}

function commandLanguage() {
  return { headers: { 'Accept-Language': i18n.global.locale.value } }
}

export interface CostSummary {
  calls: number; estimated_calls: number; unknown_calls: number; running_calls: number
  failed_calls: number; subscription_calls: number; recorded_cost: number
  total_cost: number | null; inference_cost: number | null
  quality: 'exact' | 'estimated' | 'partial' | 'unknown'
}

export interface WorkCostReport {
  work_items_without_calls: number; restricted: boolean; summary: CostSummary
  by_purpose: Record<string, CostSummary>
}

export interface WorkBudget {
  enabled: boolean
  scope: 'goal' | 'work_tree'
  provider_hard_cap: boolean
  recorded_tokens: number
  recorded_cost: number
  active_phases: number
  reserved_tokens: number
  reserved_cost: number
  remaining_tokens: number | null
  remaining_cost: number | null
  remaining_seconds: number | null
}

export class WorkService {
  async getCosts(id: string): Promise<WorkCostReport> {
    return (await api.get<WorkCostReport>(`/work/${id}/costs`)).data
  }
  async recoverCall(id: string, runId: string, requestId: string, expectedControlVersion: number): Promise<WorkCallRecoveryState> {
    return (await api.post<WorkCallRecoveryState>(`/work/${id}/recover-call`, {
      run_id: runId, request_id: requestId, expected_control_version: expectedControlVersion,
    })).data
  }
  async getActivity(workIds: string[]): Promise<WorkActivitySnapshot[]> {
    return (await api.post<WorkActivitySnapshot[]>('/work/activity', { work_ids: workIds })).data
  }
  async getBudget(id: string): Promise<WorkBudget> {
    return (await api.get<WorkBudget>(`/work/${id}/budget`)).data
  }

  async getAll(skip: number = 0, limit: number = 100, agentId?: number): Promise<Work[]> {
    let url = `/work?skip=${skip}&limit=${limit}`
    if (agentId !== undefined) {
      url += `&agent_id=${agentId}`
    }
    const response = await api.get(url)
    return response.data
  }

  async getActive(limit: number = 10, signal?: AbortSignal): Promise<Work[]> {
    const response = await api.get('/work/active', { params: { limit }, signal })
    return response.data
  }

  async activeAgentIds(signal: AbortSignal): Promise<number[]> {
    return (await api.get<number[]>('/work/active-agents', { signal })).data
  }

  async getById(id: string): Promise<WorkWithAssignments> {
    const response = await api.get(`/work/${id}`)
    return response.data
  }

  async getByIdWithAgent(id: string): Promise<{ work: WorkWithAssignments; agent?: Agent }> {
    const workResponse = await api.get(`/work/${id}`)
    const work = workResponse.data

    let agent: Agent | undefined
    if (work.agent_id) {
      try {
        const agentResponse = await api.get(`/agents/${work.agent_id}`)
        agent = agentResponse.data
      } catch (error) {
        console.warn(`Failed to fetch agent ${work.agent_id}:`, error)
      }
    }

    return { work, agent }
  }

  async getFull(id: string): Promise<WorkFull> {
    const response = await api.get(`/work/${id}/full`)
    return response.data
  }

  /** Readable child work items in creation order. */
  async getChildren(id: string): Promise<WorkChildSummary[]> {
    return (await api.get<WorkChildSummary[]>(`/work/${id}/children`, { params: { summary: true } })).data
  }

  async create(data: WorkCreate): Promise<Work> {
    const response = await api.post('/work', data, { headers: { 'X-Editorial-Profile-Version': '1' } })
    return response.data
  }

  async update(id: string, data: WorkUpdate): Promise<Work> {
    const response = await api.put(`/work/${id}`, data, { headers: { 'X-Editorial-Profile-Version': '1' } })
    return response.data
  }

  async delete(id: string): Promise<void> {
    await api.delete(`/work/${id}`)
  }

  /** Delete processed work_items without affecting active work items. */
  async cleanup(): Promise<void> {
      await api.delete('/work/cleanup')
  }

  /** Start or continue a work item in CREATE or paused state. */
  async run(id: string): Promise<Work> {
      const response = await api.post(`/work/${id}/run`, undefined, commandLanguage())
      return response.data
  }

  async pause(id: string): Promise<Work> {
    const response = await api.post(`/work/${id}/pause`)
    return response.data
  }

  async resume(id: string): Promise<Work> {
    const response = await api.post(`/work/${id}/resume`, undefined, commandLanguage())
    return response.data
  }

  async forceTerminate(id: string, expectedRevision: number): Promise<Work> {
    const response = await api.post(`/work/${id}/force-terminate`, {
      expected_revision: expectedRevision,
    })
    return response.data
  }

  async retry(id: string, expectedRevision: number): Promise<Work> {
    const response = await api.post(`/work/${id}/retry`, {
      expected_revision: expectedRevision,
    }, commandLanguage())
    return response.data
  }

  async restore(id: string): Promise<Work> {
    const response = await api.post(`/work/${id}/restore`)
    return response.data
  }

  async getRecent(
    skip: number = 0,
    limit: number = 15,
    agentId?: number,
    search?: string,
    errorsOnly: boolean = false,
    pausedOnly: boolean = false,
    dateFrom?: string | null,
    dateTo?: string | null,
    active?: boolean | null,
    topicId?: string | null,
  ): Promise<WorkPage> {
    let url = `/work/recent?skip=${skip}&limit=${limit}`
    if (agentId !== undefined) {
      url += `&agent_id=${agentId}`
    }
    if (search?.trim()) {
      url += `&q=${encodeURIComponent(search.trim())}`
    }
    if (errorsOnly) {
      url += '&errors_only=true'
    }
    if (pausedOnly) {
      url += '&paused_only=true'
    }
    if (dateFrom) {
      url += `&date_from=${encodeURIComponent(dateFrom)}`
    }
    if (dateTo) {
      url += `&date_to=${encodeURIComponent(dateTo)}`
    }
    if (active !== undefined && active !== null) {
      url += `&active=${active}`
    }
    if (topicId) {
      url += `&topic_id=${encodeURIComponent(topicId)}`
    }
    const response = await api.get(url)
    return response.data
  }
}

export const workService = new WorkService()
