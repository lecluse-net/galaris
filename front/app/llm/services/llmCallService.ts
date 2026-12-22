import { api } from '@/core/api'
import type { LLMCall, LLMCallPage } from '../types'


class LLMCallService {
  async getById(id: string, signal?: AbortSignal): Promise<LLMCall> {
    return (await api.get<LLMCall>(`/llm-calls/${encodeURIComponent(id)}`, { signal })).data
  }

  async getByRuns(workIds: string[], runIds: string[]): Promise<LLMCall[]> {
    const params = new URLSearchParams({ limit: '500' })
    workIds.forEach(id => params.append('work_ids', id))
    runIds.forEach(id => params.append('agent_run_ids', id))
    return (await api.get<LLMCall[]>(`/llm-calls?${params}`)).data
  }

  async getRecent(limit: number = 100): Promise<LLMCall[]> {
    const response = await api.get('/llm-calls', { params: { limit } })
    return response.data
  }

  async getRunning(
    limit: number = 10,
    dateFrom?: string | null,
    dateTo?: string | null,
    signal?: AbortSignal,
    deepRoom?: string | null,
  ): Promise<LLMCall[]> {
    const response = await api.get('/llm-calls/running', {
      params: { limit, date_from: dateFrom || undefined, date_to: dateTo || undefined, deep_room_id: deepRoom || undefined },
      signal,
    })
    return response.data
  }

  async getHistory(
    page: number = 1,
    pageSize: number = 50,
    errorsOnly: boolean = false,
    dateFrom?: string | null,
    dateTo?: string | null,
    deepRoom?: string | null,
    signal?: AbortSignal,
  ): Promise<LLMCallPage> {
    const response = await api.get<LLMCallPage>('/llm-calls/history', {
      params: {
        page,
        page_size: pageSize,
        errors_only: errorsOnly,
        date_from: dateFrom || undefined,
        date_to: dateTo || undefined,
        deep_room_id: deepRoom || undefined,
      },
      signal,
    })
    return response.data
  }

  async getByWork(workId: string, signal?: AbortSignal): Promise<LLMCall[]> {
    const response = await api.get<LLMCall[]>('/llm-calls', { signal, params: { work_id: workId, limit: 500 } })
    return response.data
  }

  async cleanup(): Promise<void> {
    await api.delete('/llm-calls/cleanup')
  }

  async delete(callId: string): Promise<void> {
    await api.delete(`/llm-calls/${encodeURIComponent(callId)}`)
  }

  async stop(callId: string): Promise<void> {
    await api.post(`/llm-calls/${encodeURIComponent(callId)}/stop`)
  }
}

export const llmCallService = new LLMCallService()
