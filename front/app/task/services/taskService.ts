import { api, usesNativeWork } from '@/core/api'
import type { TaskActivitySnapshot, TaskCallRecoveryState, TaskStartupTiming } from '../activity'
import type { Task, TaskChildSummary, TaskCreate, TaskUpdate, TaskWithAssignments, TaskFull, TaskPage } from '../types'
import type { Agent } from '@/app/agent/contracts'

const collection = usesNativeWork ? '/work' : '/tasks'

type WorkResponse<T> = T & { source_work_id?: string; resolved_by_work_id?: string | null }
function fromWork<T extends Task>(row: WorkResponse<T>): T {
  if (!usesNativeWork) return row
  const { source_work_id, resolved_by_work_id, ...work } = row
  return { ...work, source_task_id: source_work_id, resolved_by_task_id: resolved_by_work_id } as T
}

type WorkActivity = Omit<TaskActivitySnapshot, 'task_id' | 'parent_task_id' | 'source_task_id' | 'live' | 'startup_timing'> & {
  work_id: string
  parent_work_id?: string | null
  source_work_id?: string | null
  live?: TaskActivitySnapshot['live']
  startup_timing?: (Omit<TaskStartupTiming, 'task_id'> & { work_id: string }) | null
}
export interface CostSummary {
  calls: number; estimated_calls: number; unknown_calls: number; running_calls: number
  failed_calls: number; subscription_calls: number; recorded_cost: number
  total_cost: number | null; inference_cost: number | null
  quality: 'exact' | 'estimated' | 'partial' | 'unknown'
}

export interface TaskCostReport {
  tasks_without_calls: number; restricted: boolean; summary: CostSummary
  by_purpose: Record<string, CostSummary>
}

export interface TaskBudget {
  enabled: boolean
  scope: 'goal' | 'task_tree'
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

export class TaskService {
  async getCosts(id: string): Promise<TaskCostReport> {
    const { data } = await api.get<TaskCostReport & { work_items_without_calls?: number }>(`${collection}/${id}/costs`)
    return usesNativeWork && data.work_items_without_calls !== undefined
      ? { ...data, tasks_without_calls: data.work_items_without_calls } : data
  }
  async recoverCall(id: string, runId: string, requestId: string, expectedControlVersion: number): Promise<TaskCallRecoveryState> {
    return (await api.post<TaskCallRecoveryState>(`${collection}/${id}/recover-call`, {
      run_id: runId, request_id: requestId, expected_control_version: expectedControlVersion,
    })).data
  }
  async getActivity(taskIds: string[]): Promise<TaskActivitySnapshot[]> {
    if (!usesNativeWork) {
      return (await api.post<TaskActivitySnapshot[]>(`${collection}/activity`, { task_ids: taskIds })).data
    }
    const { data } = await api.post<WorkActivity[]>(`${collection}/activity`, { work_ids: taskIds })
    return data.map(({ work_id, parent_work_id, source_work_id, live, startup_timing, ...activity }) => {
      let startup: TaskStartupTiming | null | undefined
      if (startup_timing) {
        const { work_id: task_id, ...timing } = startup_timing
        startup = { ...timing, task_id }
      } else {
        startup = startup_timing
      }
      return {
        ...activity, task_id: work_id, parent_task_id: parent_work_id, source_task_id: source_work_id, live: live ?? null,
        ...(startup !== undefined && { startup_timing: startup }),
      }
    })
  }
  async getBudget(id: string): Promise<TaskBudget> {
    const { data } = await api.get<Omit<TaskBudget, 'scope'> & { scope: TaskBudget['scope'] | 'work_tree' }>(`${collection}/${id}/budget`)
    return { ...data, scope: data.scope === 'work_tree' ? 'task_tree' : data.scope }
  }

  async getAll(skip: number = 0, limit: number = 100, agentId?: number): Promise<Task[]> {
    let url = `${collection}?skip=${skip}&limit=${limit}`
    if (agentId !== undefined) {
      url += `&agent_id=${agentId}`
    }
    const response = await api.get<WorkResponse<Task>[]>(url)
    return response.data.map(fromWork)
  }

  async getActive(limit: number = 10, signal?: AbortSignal): Promise<Task[]> {
    const response = await api.get<WorkResponse<Task>[]>(`${collection}/active`, { params: { limit }, signal })
    return response.data.map(fromWork)
  }

  async getById(id: string): Promise<TaskWithAssignments> {
    const response = await api.get<WorkResponse<TaskWithAssignments>>(`${collection}/${id}`)
    return fromWork(response.data)
  }

  async getByIdWithAgent(id: string): Promise<{ task: TaskWithAssignments; agent?: Agent }> {
    const task = await this.getById(id)

    let agent: Agent | undefined
    if (task.agent_id) {
      try {
        const agentResponse = await api.get(`/agents/${task.agent_id}`)
        agent = agentResponse.data
      } catch (error) {
        console.warn(`Failed to fetch agent ${task.agent_id}:`, error)
      }
    }

    return { task, agent }
  }

  async getFull(id: string): Promise<TaskFull> {
    const response = await api.get<WorkResponse<TaskFull>>(`${collection}/${id}/full`)
    return fromWork(response.data)
  }

  /** Readable child tasks in creation order. */
  async getChildren(id: string): Promise<TaskChildSummary[]> {
    return (await api.get<TaskChildSummary[]>(`${collection}/${id}/children`, { params: { summary: true } })).data
  }

  async create(data: TaskCreate): Promise<Task> {
    const { source_task_id, ...work } = data
    const response = await api.post<WorkResponse<Task>>(collection, usesNativeWork ? { ...work, source_work_id: source_task_id } : data,
      { headers: { 'X-Editorial-Profile-Version': '1' } })
    return fromWork(response.data)
  }

  async update(id: string, data: TaskUpdate): Promise<Task> {
    const response = await api.put<WorkResponse<Task>>(`${collection}/${id}`, data, { headers: { 'X-Editorial-Profile-Version': '1' } })
    return fromWork(response.data)
  }

  async delete(id: string): Promise<void> {
    await api.delete(`${collection}/${id}`)
  }

  /** Delete processed tasks without affecting active tasks. */
  async cleanup(): Promise<void> {
    await api.delete(`${collection}/cleanup`)
  }

  /** Start or continue a task in CREATE or paused state. */
  async run(id: string): Promise<Task> {
    const response = await api.post<WorkResponse<Task>>(`${collection}/${id}/run`)
    return fromWork(response.data)
  }

  async pause(id: string): Promise<Task> {
    const response = await api.post<WorkResponse<Task>>(`${collection}/${id}/pause`)
    return fromWork(response.data)
  }

  async resume(id: string): Promise<Task> {
    const response = await api.post<WorkResponse<Task>>(`${collection}/${id}/resume`)
    return fromWork(response.data)
  }

  async forceTerminate(id: string, expectedRevision: number): Promise<Task> {
    const response = await api.post<WorkResponse<Task>>(`${collection}/${id}/force-terminate`, {
      expected_revision: expectedRevision,
    })
    return fromWork(response.data)
  }

  async retry(id: string, expectedRevision: number): Promise<Task> {
    const response = await api.post<WorkResponse<Task>>(`${collection}/${id}/retry`, {
      expected_revision: expectedRevision,
    })
    return fromWork(response.data)
  }

  async restore(id: string): Promise<Task> {
    const response = await api.post<WorkResponse<Task>>(`${collection}/${id}/restore`)
    return fromWork(response.data)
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
  ): Promise<TaskPage> {
    let url = `${collection}/recent?skip=${skip}&limit=${limit}`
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
    const { data } = await api.get<TaskPage & { items: WorkResponse<Task>[] }>(url)
    return { ...data, items: data.items.map(fromWork) }
  }
}

export const taskService = new TaskService()
