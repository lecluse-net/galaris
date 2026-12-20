import api from '@/core/api'

export type AgentSelectionScope = 'catalogue' | 'management' | 'dialogue' | 'teams'

export interface AgentSelectionTeam { id: number; name: string; order: number }

export interface AgentSelectionOption {
  id: number
  label: string
  has_avatar: boolean
  updated_at?: string | null
  driver?: string | null
  teams?: AgentSelectionTeam[]
}

export async function getAgentSelection(scope: AgentSelectionScope, signal?: AbortSignal): Promise<AgentSelectionOption[]> {
  return (await api.get<AgentSelectionOption[]>('/agents/selection', { params: { scope }, signal })).data
}
