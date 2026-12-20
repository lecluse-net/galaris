import api from '@/core/api'
import { invalidateSessionImages, invalidateSessionReads, readSessionImage } from '@/core/util/facade'
import type { AxiosResponse } from 'axios'

async function readAll<T>(path: string, signal?: AbortSignal): Promise<AxiosResponse<T[]>> {
    const limit = 500
    const response = await api.get<T[]>(path, { params: { skip: 0, limit }, signal })
    if (response.data.length < limit) return response
    const data = [...response.data]
    let size = response.data.length
    while (size === limit) {
        signal?.throwIfAborted()
        const page = await api.get<T[]>(path, { params: { skip: data.length, limit }, signal })
        data.push(...page.data)
        size = page.data.length
    }
    return { ...response, data }
}

// Title interfaces
export interface Title {
    id: number
    label: string
    gender: 'M' | 'F'
}

export interface TitleCreate {
    label: string
    gender: 'M' | 'F'
}

export interface TitleUpdate extends Partial<TitleCreate> { }

// Runtime descriptor used to display agent information. Source: GET /agents/drivers.
export interface ExecutorDriverInfo {
    name: string
    label_key: string
    available: boolean
    manages_runtime: boolean
    transport: string
    default_for_creation: boolean
}

// Agent group interfaces
export interface AgentGroup {
    id: number
    name: string
    order: number
}

export interface AgentModelInfo {
    id: number
    code: string
    label: string
    llm_name: string
}

// Model profile summary exposed by GET /agents (see LlmProfileInfo in the API).
export interface LlmProfileInfo {
    id: number
    label: string
}

export interface AgentManagerInfo {
    id: number
    email: string
    display_name: string | null
    is_current_user: boolean
}

// Agent interfaces
export interface Agent {
    id: number
    user_id?: number
    user?: AgentManagerInfo
    is_owner: boolean
    memory_item_id?: string | null
    title_id: number
    team_ids: number[]
    code: string
    first_name: string
    last_name: string
    personality: string | null
    job_description: string | null
    job_title: string | null
    agent_driver?: string
    work_harness_id?: string | null
    profile_id?: number | null
    fallback_profile_id?: number | null
    voice?: string | null
    profile?: LlmProfileInfo | null
    fallback_profile?: LlmProfileInfo | null
    has_avatar: boolean
    updated_at?: string | null
    title?: Title
}

export interface AgentCreate {
    work_harness_id?: string
    team_ids?: number[]
    user_id?: number | null
    title_id: number
    code: string
    first_name: string
    last_name?: string
    personality?: string | null
    job_description?: string | null
    job_title?: string | null
    agent_driver?: string
    profile_id?: number | null
    fallback_profile_id?: number | null
    voice?: string | null
}

export type AgentUpdate = Partial<Omit<AgentCreate, 'code' | 'work_harness_id'>>

// Title service
export const titleService = {
    getTitles: (signal?: AbortSignal) => readAll<Title>('/agents/titles', signal),
    getTitle(id: number): Promise<AxiosResponse<Title>> {
        return api.get(`/agents/titles/${id}`)
    },
    async createTitle(title: TitleCreate): Promise<AxiosResponse<Title>> {
        const response = await api.post<Title>('/agents/titles', title)
        invalidateSessionReads('agent-titles')
        return response
    },
    async updateTitle(id: number, title: TitleUpdate): Promise<AxiosResponse<Title>> {
        const response = await api.put<Title>(`/agents/titles/${id}`, title)
        invalidateSessionReads('agent-titles')
        invalidateSessionReads('agent-catalogue')
        invalidateSessionReads('agent-selection')
        return response
    },
    async deleteTitle(id: number): Promise<AxiosResponse<void>> {
        const response = await api.delete(`/agents/titles/${id}`)
        invalidateSessionReads('agent-titles')
        invalidateSessionReads('agent-catalogue')
        invalidateSessionReads('agent-selection')
        return response
    }
}

// Agent group service
export const agentGroupService = {
    getGroups: () => readAll<AgentGroup>('/agents/groups'),
}

// Agent service
export const agentService = {
    getAvatarGenerationAvailability(): Promise<AxiosResponse<{ available: boolean }>> {
        return api.get('/agents/avatar-generation')
    },
    async generateAvatar(id: number, instructions = ''): Promise<AxiosResponse<{ status: string; registered: boolean }>> {
        const response = await api.post<{ status: string; registered: boolean }>(`/agents/${id}/avatar/generate`, { instructions })
        await invalidateSessionImages('agent-avatar', String(id))
        invalidateSessionReads('agent-selection')
        invalidateSessionReads('agent-catalogue')
        return response
    },
    getAgents: (signal?: AbortSignal) => readAll<Agent>('/agents', signal),
    getAgent(id: number, signal?: AbortSignal): Promise<AxiosResponse<Agent>> {
        return api.get(`/agents/${id}`, { signal })
    },
    getManagers(signal?: AbortSignal): Promise<AxiosResponse<AgentManagerInfo[]>> {
        return api.get('/agents/managers', { signal })
    },
    async createAgent(agent: AgentCreate): Promise<AxiosResponse<Agent>> {
        const response = await api.post('/agents', agent, { headers: { 'X-Editorial-Profile-Version': '1' } })
        invalidateSessionReads('agent-selection')
        return response
    },
    async updateAgent(id: number, agent: AgentUpdate): Promise<AxiosResponse<Agent>> {
        const response = await api.put(`/agents/${id}`, agent, { headers: { 'X-Editorial-Profile-Version': '1' } })
        if (agent.agent_driver !== undefined) invalidateSessionReads('console-availability')
        await invalidateSessionImages('agent-avatar', String(id))
        invalidateSessionReads('agent-selection')
        return response
    },
    async deleteAgent(id: number): Promise<AxiosResponse<void>> {
        const response = await api.delete(`/agents/${id}`)
        invalidateSessionReads('console-availability')
        await invalidateSessionImages('agent-avatar', String(id))
        invalidateSessionReads('agent-selection')
        return response
    },
    async uploadAvatar(id: number, file: File): Promise<AxiosResponse<void>> {
        const formData = new FormData()
        formData.append('file', file)
        const response = await api.post(`/agents/${id}/avatar`, formData, {
            headers: {
                'Content-Type': 'multipart/form-data'
            }
        })
        await invalidateSessionImages('agent-avatar', String(id))
        invalidateSessionReads('agent-selection')
        invalidateSessionReads('agent-catalogue')
        return response
    },
    getAvatarUrl(id: number): string {
        return `/api/agents/${id}/avatar`
    },
    async getAvatarBlobUrl(id: number, signal?: AbortSignal, updatedAt?: string | null): Promise<string> {
        const params = new URLSearchParams({ updated_at: updatedAt ?? '' })
        const blob = await readSessionImage('agent-avatar', String(id), `/agents/${id}/avatar?${params}`, {
            signal, version: updatedAt || undefined,
        })
        signal?.throwIfAborted()
        return blob ? URL.createObjectURL(blob) : ''
    },
    async deleteAvatar(id: number): Promise<AxiosResponse<void>> {
        const response = await api.delete(`/agents/${id}/avatar`)
        await invalidateSessionImages('agent-avatar', String(id))
        invalidateSessionReads('agent-selection')
        invalidateSessionReads('agent-catalogue')
        return response
    },
    getDrivers(): Promise<AxiosResponse<ExecutorDriverInfo[]>> {
        return api.get('/agents/drivers')
    }
}

export default {
    titleService,
    agentGroupService,
    agentService
}
